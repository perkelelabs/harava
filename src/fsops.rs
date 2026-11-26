//! File system operations with the safety rules of harava.
//!
//! - Never follow a symbolic link: a link is measured and removed as a link.
//! - Never cross to another file system (device check), and never go into a
//!   mount point on the same file system (mount table check). A bind mount
//!   has the device number of its source, thus the device check alone is not
//!   sufficient.
//! - Remove only below a root.
//!
//! [`walk`] measures an item for the classifier. [`remove_tree`] removes a
//! tree. `std::fs::remove_dir_all` goes into mount points, so harava does not
//! use it.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use jiff::Timestamp;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, StatxAttributes, StatxFlags};

use crate::model::Item;

/// The mount points of the system, from `/proc/self/mountinfo`. Tests make a
/// table with [`MountTable::from_points`] to simulate a bind mount.
#[derive(Debug, Clone, Default)]
pub struct MountTable {
    points: HashSet<PathBuf>,
}

impl MountTable {
    pub fn from_proc() -> io::Result<Self> {
        Ok(Self::parse(&fs::read_to_string("/proc/self/mountinfo")?))
    }

    /// Reads the mount point (the fifth field) of each line of the
    /// `mountinfo` format, and decodes its octal escapes such as `\040`.
    pub fn parse(mountinfo: &str) -> Self {
        let points = mountinfo
            .lines()
            .filter_map(|line| line.split(' ').nth(4))
            .map(|field| PathBuf::from(OsStr::from_bytes(&unescape_octal(field.as_bytes()))))
            .collect();
        Self { points }
    }

    pub fn from_points<I: IntoIterator<Item = PathBuf>>(points: I) -> Self {
        Self {
            points: points.into_iter().collect(),
        }
    }

    pub fn is_mount_point(&self, path: &Path) -> bool {
        self.points.contains(path)
    }

    /// True when a mount point is below `dir` (not `dir` itself).
    pub fn has_points_below(&self, dir: &Path) -> bool {
        self.points.iter().any(|p| p != dir && p.starts_with(dir))
    }
}

fn unescape_octal(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        let digits = field.get(i + 1..i + 4);
        match digits {
            Some(d) if field[i] == b'\\' && d.iter().all(|c| (b'0'..=b'7').contains(c)) => {
                out.push(
                    d.iter()
                        .fold(0u8, |acc, c| acc.wrapping_mul(8) + (c - b'0')),
                );
                i += 4;
            }
            _ => {
                out.push(field[i]);
                i += 1;
            }
        }
    }
    out
}

/// Makes `path` absolute with a canonical parent. `path` itself is not
/// resolved, so a symbolic link stays a link.
pub fn canonical_parent(path: &Path) -> io::Result<PathBuf> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => {
            let parent = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            Ok(fs::canonicalize(parent)?.join(name))
        }
        _ => fs::canonicalize(path),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}

impl EntryKind {
    fn of(meta: &Metadata) -> Self {
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            Self::Symlink
        } else if file_type.is_dir() {
            Self::Dir
        } else if file_type.is_file() {
            Self::File
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: OsString,
    pub kind: EntryKind,
}

/// One directory of a walk, given to the visitor.
#[derive(Debug)]
pub struct DirVisit<'a> {
    pub path: &'a Path,
    /// 0 for the start directory.
    pub depth: usize,
    /// The entries of the directory, also those that the walk does not enter.
    pub entries: &'a [Entry],
}

impl DirVisit<'_> {
    pub fn has(&self, name: &str, kind: EntryKind) -> bool {
        self.entries
            .iter()
            .any(|e| e.kind == kind && e.name == name)
    }
}

/// The answer of a visitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visit {
    /// Visit the subdirectories too.
    Continue,
    /// Measure this directory as a separate item (it is in
    /// [`Walk::marked`]), and do not visit below it.
    Mark,
    /// Measure this directory as a separate item, and visit the
    /// subdirectories too. A marked directory below it is also measured.
    MarkAndContinue,
    /// Do not visit below this directory. The walk still measures it.
    SkipBelow,
}

/// The result of [`walk`].
#[derive(Debug, Clone)]
pub struct Walk {
    /// The start path, measured.
    pub item: Item,
    /// Regular files in the item.
    pub regular_files: u64,
    /// The directories that the visitor marked, each measured as an item.
    pub marked: Vec<Item>,
    /// Mount points and directories on other devices that the walk did not
    /// enter. Their content is not in the sizes and times.
    pub not_entered: Vec<PathBuf>,
}

/// Measures `start` without following symbolic links, without crossing to
/// another device and without going into a mount point. The start directory
/// itself is entered also when it is a mount point: the caller decides about
/// it.
///
/// The visitor sees each directory at a depth of `visit_depth` or less, so
/// that the classifier can look for signature files in the same walk.
pub fn walk(
    start: &Path,
    mounts: &MountTable,
    visit_depth: usize,
    visitor: impl FnMut(&DirVisit<'_>) -> Visit,
) -> io::Result<Walk> {
    let start = canonical_parent(start)?;
    let meta = fs::symlink_metadata(&start)?;
    let mut walker = Walker {
        device: meta.dev(),
        check_mounts: mounts.has_points_below(&start),
        mounts,
        visit_depth,
        visitor,
        seen_links: HashSet::new(),
        not_entered: Vec::new(),
    };
    if !meta.is_dir() {
        let mut summary = Summary::default();
        summary.add(&meta, &mut walker.seen_links);
        return Ok(Walk {
            regular_files: summary.regular_files,
            item: summary.into_item(start, &meta),
            marked: Vec::new(),
            not_entered: Vec::new(),
        });
    }

    let mut marked = Vec::new();
    let mut stack = vec![walker.enter(start, meta, 0, true)];
    loop {
        let frame = stack.last_mut().expect("stack is not empty");
        if let Some((path, meta)) = frame.subdirs.pop() {
            let (depth, visit) = (frame.depth + 1, frame.visit_below);
            let child = walker.enter(path, meta, depth, visit);
            stack.push(child);
            continue;
        }
        let done = stack.pop().expect("stack is not empty");
        match stack.last_mut() {
            Some(parent) => {
                parent.summary.merge(&done.summary);
                if done.mark {
                    marked.push(done.into_item());
                }
            }
            None => {
                return Ok(Walk {
                    regular_files: done.summary.regular_files,
                    item: done.into_item(),
                    marked,
                    not_entered: walker.not_entered,
                });
            }
        }
    }
}

/// Measures `start` with no visitor.
pub fn measure(start: &Path, mounts: &MountTable) -> io::Result<Item> {
    Ok(walk(start, mounts, 0, |_| Visit::SkipBelow)?.item)
}

struct Walker<'a, F> {
    device: u64,
    mounts: &'a MountTable,
    check_mounts: bool,
    visit_depth: usize,
    visitor: F,
    seen_links: HashSet<(u64, u64)>,
    not_entered: Vec<PathBuf>,
}

struct Frame {
    path: PathBuf,
    meta: Metadata,
    depth: usize,
    summary: Summary,
    subdirs: Vec<(PathBuf, Metadata)>,
    visit_below: bool,
    mark: bool,
}

impl Frame {
    fn into_item(self) -> Item {
        self.summary.into_item(self.path, &self.meta)
    }
}

impl<F: FnMut(&DirVisit<'_>) -> Visit> Walker<'_, F> {
    /// Reads one directory: measures its files, and lists the subdirectories
    /// that the walk enters later.
    fn enter(&mut self, path: PathBuf, meta: Metadata, depth: usize, visit: bool) -> Frame {
        let mut frame = Frame {
            summary: Summary::default(),
            subdirs: Vec::new(),
            visit_below: false,
            mark: false,
            path,
            meta,
            depth,
        };
        frame.summary.add(&frame.meta, &mut self.seen_links);
        let visit = visit && depth <= self.visit_depth;
        let mut entries = Vec::new();
        let listing = match fs::read_dir(&frame.path) {
            Ok(listing) => listing,
            Err(_) => {
                frame.summary.unreadable = true;
                return frame;
            }
        };
        for entry in listing {
            let Ok(entry) = entry else {
                frame.summary.unreadable = true;
                continue;
            };
            let child = entry.path();
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => {
                    frame.summary.unreadable = true;
                    continue;
                }
            };
            if visit {
                entries.push(Entry {
                    name: entry.file_name(),
                    kind: EntryKind::of(&meta),
                });
            }
            let boundary = (self.check_mounts && self.mounts.is_mount_point(&child))
                || (meta.is_dir() && meta.dev() != self.device);
            if boundary {
                self.not_entered.push(child);
            } else if meta.is_dir() {
                frame.subdirs.push((child, meta));
            } else {
                frame.summary.add(&meta, &mut self.seen_links);
            }
        }
        if visit {
            let view = DirVisit {
                path: &frame.path,
                depth,
                entries: &entries,
            };
            match (self.visitor)(&view) {
                Visit::Continue => frame.visit_below = true,
                Visit::Mark => frame.mark = depth > 0,
                Visit::MarkAndContinue => {
                    frame.mark = depth > 0;
                    frame.visit_below = true;
                }
                Visit::SkipBelow => {}
            }
        }
        frame
    }
}

#[derive(Debug, Clone, Default)]
struct Summary {
    bytes: u64,
    newest_change: Option<Timestamp>,
    unreadable: bool,
    regular_files: u64,
}

impl Summary {
    fn add(&mut self, meta: &Metadata, seen_links: &mut HashSet<(u64, u64)>) {
        let first_link =
            meta.is_dir() || meta.nlink() <= 1 || seen_links.insert((meta.dev(), meta.ino()));
        if first_link {
            self.bytes += meta.blocks() * 512;
        }
        if meta.is_file() {
            self.regular_files += 1;
        }
        let mtime = Timestamp::new(meta.mtime(), meta.mtime_nsec() as i32).ok();
        let ctime = Timestamp::new(meta.ctime(), meta.ctime_nsec() as i32).ok();
        self.newest_change = self.newest_change.max(mtime).max(ctime);
    }

    fn merge(&mut self, other: &Summary) {
        self.bytes += other.bytes;
        self.newest_change = self.newest_change.max(other.newest_change);
        self.unreadable |= other.unreadable;
        self.regular_files += other.regular_files;
    }

    fn into_item(self, path: PathBuf, meta: &Metadata) -> Item {
        Item {
            path,
            bytes: self.bytes,
            newest_change: self.newest_change,
            unreadable: self.unreadable,
            device: meta.dev(),
            inode: meta.ino(),
        }
    }
}

/// The options of [`remove_tree`].
#[derive(Debug, Clone, Copy)]
pub struct RemoveOptions<'a> {
    /// The configured root. The path to remove must be below it.
    pub root: &'a Path,
    pub mounts: &'a MountTable,
    /// Do all checks and count the bytes, but remove nothing.
    pub dry_run: bool,
}

/// An entry that could not be removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub path: PathBuf,
    pub error: String,
    /// The system refused the access (`EACCES` or `EPERM`), for example
    /// for a file that a subuid owns.
    pub permission_denied: bool,
}

/// The result of [`remove_tree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    /// The canonical path that was removed.
    pub path: PathBuf,
    pub dry_run: bool,
    /// Bytes freed, or in a dry run the bytes that the removal would free.
    pub bytes: u64,
    /// Mount points and directories on other devices that were kept. The
    /// directories above them were kept too.
    pub not_entered: Vec<PathBuf>,
    pub failed: Vec<Failure>,
}

impl Removal {
    pub fn is_complete(&self) -> bool {
        self.not_entered.is_empty() && self.failed.is_empty()
    }
}

/// Why [`remove_tree`] refused to start.
#[derive(Debug, thiserror::Error)]
pub enum RemoveError {
    #[error("{0} is not an absolute path")]
    NotAbsolute(PathBuf),
    #[error("{0} has a '..' component")]
    ParentComponent(PathBuf),
    #[error("{path} is not below the root {root}")]
    NotBelowRoot { path: PathBuf, root: PathBuf },
    #[error("{0} is a mount point")]
    MountPoint(PathBuf),
    #[error("{0} is on another file system than its root")]
    OtherDevice(PathBuf),
    #[error("{path} resolves to {resolved}: a symbolic link changed after the plan")]
    Resolved { path: PathBuf, resolved: PathBuf },
    #[error("cannot examine {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
}

/// Removes `path` and all that is in it, when `path` is below `options.root`.
///
/// The path must be absolute and have no `..` component. Its parent is made
/// canonical, and then the path must be below the canonical root. The root
/// and the path must be canonical already, as the plan gives them (the root
/// from `config::resolve_root`): when one of them resolves to another
/// place, a symbolic link changed after the plan, and the removal is
/// refused. When `path`
/// is a symbolic link, only the link is removed. The removal opens each
/// directory relative to its parent with `O_NOFOLLOW`, so that a directory
/// that is changed to a link during the removal is not followed. It does not
/// go into a mount point or a directory on another device: it keeps them and
/// the directories above them. A directory with no write permission for the
/// owner gets it, so that read-only trees (for example a Go module cache in a
/// temporary directory) can be removed.
pub fn remove_tree(path: &Path, options: &RemoveOptions<'_>) -> Result<Removal, RemoveError> {
    let io_error = |path: &Path| {
        let path = path.to_path_buf();
        move |source| RemoveError::Io { path, source }
    };
    if !path.is_absolute() {
        return Err(RemoveError::NotAbsolute(path.to_path_buf()));
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(RemoveError::ParentComponent(path.to_path_buf()));
    }
    let root = fs::canonicalize(options.root).map_err(io_error(options.root))?;
    if root != options.root {
        return Err(RemoveError::Resolved {
            path: options.root.to_path_buf(),
            resolved: root,
        });
    }
    let target = canonical_parent(path).map_err(io_error(path))?;
    let relative = match target.strip_prefix(&root) {
        Ok(relative) if !relative.as_os_str().is_empty() => relative.to_path_buf(),
        _ => {
            return Err(RemoveError::NotBelowRoot { path: target, root });
        }
    };
    if target != path {
        return Err(RemoveError::Resolved {
            path: path.to_path_buf(),
            resolved: target,
        });
    }

    // Open each directory from the root down to the parent of the target with
    // O_NOFOLLOW, and check that none of them is a mount point.
    let root_node = Node::of_path(&root).map_err(io_error(&root))?;
    let mut dir = open_dir(&root).map_err(io_error(&root))?;
    let mut names: Vec<&OsStr> = relative.iter().collect();
    let name = names.pop().expect("relative path is not empty");
    let mut current = root.clone();
    for component in names {
        current.push(component);
        let node = Node::at(dir.as_fd(), component).map_err(io_error(&current))?;
        check_dir_boundary(&node, &current, &root_node, options.mounts)?;
        dir = open_dir_at(dir.as_fd(), component).map_err(io_error(&current))?;
    }

    let node = Node::at(dir.as_fd(), name).map_err(io_error(&target))?;
    if node.kind == FileType::Directory {
        check_dir_boundary(&node, &target, &root_node, options.mounts)?;
    } else if node.mount_root || options.mounts.is_mount_point(&target) {
        return Err(RemoveError::MountPoint(target));
    }

    let mut remover = Remover {
        device: root_node.device,
        mounts: options.mounts,
        check_mounts: options.mounts.has_points_below(&target),
        seen_links: HashSet::new(),
        removal: Removal {
            path: target.clone(),
            dry_run: options.dry_run,
            bytes: 0,
            not_entered: Vec::new(),
            failed: Vec::new(),
        },
    };
    if node.kind == FileType::Directory {
        let opened = open_dir_at(dir.as_fd(), name).map_err(io_error(&target))?;
        if remover.empty_dir(opened.as_fd(), &target, &node) {
            remover.unlink(dir.as_fd(), name, &target, &node);
        }
    } else {
        remover.unlink(dir.as_fd(), name, &target, &node);
    }
    Ok(remover.removal)
}

fn check_dir_boundary(
    node: &Node,
    path: &Path,
    root: &Node,
    mounts: &MountTable,
) -> Result<(), RemoveError> {
    if node.device != root.device {
        return Err(RemoveError::OtherDevice(path.to_path_buf()));
    }
    if node.mount_root || mounts.is_mount_point(path) {
        return Err(RemoveError::MountPoint(path.to_path_buf()));
    }
    Ok(())
}

struct Remover<'a> {
    device: (u32, u32),
    mounts: &'a MountTable,
    check_mounts: bool,
    seen_links: HashSet<u64>,
    removal: Removal,
}

impl Remover<'_> {
    /// Removes the content of the open directory `dir`. Returns true when the
    /// directory is empty after this (in a dry run: would be empty).
    fn empty_dir(&mut self, dir: BorrowedFd<'_>, path: &Path, node: &Node) -> bool {
        match Node::of_fd(dir) {
            Ok(opened) if opened.device == node.device && opened.inode == node.inode => {}
            Ok(_) => {
                let error = io::Error::other("the directory changed during the removal");
                return self.fail(path, error);
            }
            Err(error) => return self.fail(path, error),
        }
        if !self.removal.dry_run && node.permissions & 0o700 != 0o700 {
            let mode = Mode::from_bits_truncate(node.permissions | 0o700);
            if let Err(error) = rustix::fs::fchmod(dir, mode) {
                return self.fail(path, error.into());
            }
        }
        let names = match list_dir(dir) {
            Ok(names) => names,
            Err(error) => return self.fail(path, error),
        };
        let mut empty = true;
        for name in names {
            let child_path = path.join(&name);
            let child = match Node::at(dir, &name) {
                Ok(child) => child,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    self.fail(&child_path, error);
                    empty = false;
                    continue;
                }
            };
            let removed = if child.kind == FileType::Directory {
                self.remove_subdir(dir, &name, &child_path, &child)
            } else if child.mount_root
                || (self.check_mounts && self.mounts.is_mount_point(&child_path))
            {
                self.removal.not_entered.push(child_path);
                false
            } else {
                self.unlink(dir, &name, &child_path, &child)
            };
            empty &= removed;
        }
        empty
    }

    fn remove_subdir(
        &mut self,
        parent: BorrowedFd<'_>,
        name: &OsStr,
        path: &Path,
        node: &Node,
    ) -> bool {
        let boundary = node.device != self.device
            || node.mount_root
            || (self.check_mounts && self.mounts.is_mount_point(path));
        if boundary {
            self.removal.not_entered.push(path.to_path_buf());
            return false;
        }
        let dir = match open_dir_at(parent, name) {
            Ok(dir) => dir,
            Err(error) => return self.fail(path, error),
        };
        self.empty_dir(dir.as_fd(), path, node) && self.unlink(parent, name, path, node)
    }

    /// Removes one entry: a file, a link or an empty directory.
    fn unlink(&mut self, parent: BorrowedFd<'_>, name: &OsStr, path: &Path, node: &Node) -> bool {
        if !self.removal.dry_run {
            let flags = if node.kind == FileType::Directory {
                AtFlags::REMOVEDIR
            } else {
                AtFlags::empty()
            };
            if let Err(error) = rustix::fs::unlinkat(parent, name, flags) {
                return self.fail(path, error.into());
            }
        }
        // The link count goes down with each removed link, so also an entry
        // with one link can be the last link of a file that was counted.
        let counted = node.kind != FileType::Directory && self.seen_links.contains(&node.inode);
        if node.links > 1 {
            self.seen_links.insert(node.inode);
        }
        if !counted {
            self.removal.bytes += node.bytes;
        }
        true
    }

    /// Records a failure. Returns false, the value for "not removed".
    fn fail(&mut self, path: &Path, error: io::Error) -> bool {
        self.removal.failed.push(Failure {
            path: path.to_path_buf(),
            error: error.to_string(),
            permission_denied: error.kind() == io::ErrorKind::PermissionDenied,
        });
        false
    }
}

/// The metadata that the remover uses, from `statx`, which also tells
/// whether a directory is a mount root.
struct Node {
    kind: FileType,
    permissions: u32,
    device: (u32, u32),
    inode: u64,
    links: u32,
    bytes: u64,
    mount_root: bool,
}

impl Node {
    fn at(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<Self> {
        let flags = AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT;
        Ok(Self::from_statx(rustix::fs::statx(
            dir,
            name,
            flags,
            StatxFlags::BASIC_STATS,
        )?))
    }

    fn of_fd(fd: BorrowedFd<'_>) -> io::Result<Self> {
        let flags = AtFlags::EMPTY_PATH | AtFlags::SYMLINK_NOFOLLOW;
        Ok(Self::from_statx(rustix::fs::statx(
            fd,
            c"",
            flags,
            StatxFlags::BASIC_STATS,
        )?))
    }

    fn of_path(path: &Path) -> io::Result<Self> {
        Self::of_fd(open_dir(path)?.as_fd())
    }

    fn from_statx(stat: rustix::fs::Statx) -> Self {
        let mode = u32::from(stat.stx_mode);
        let mount_root = stat
            .stx_attributes_mask
            .contains(StatxAttributes::MOUNT_ROOT)
            && stat.stx_attributes.contains(StatxAttributes::MOUNT_ROOT);
        Self {
            kind: FileType::from_raw_mode(mode),
            permissions: mode & 0o7777,
            device: (stat.stx_dev_major, stat.stx_dev_minor),
            inode: stat.stx_ino,
            links: stat.stx_nlink,
            bytes: stat.stx_blocks * 512,
            mount_root,
        }
    }
}

fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(rustix::fs::open(path, flags, Mode::empty())?)
}

fn open_dir_at(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(rustix::fs::openat(dir, name, flags, Mode::empty())?)
}

/// The names in a directory, without `.` and `..`. The listing is read to
/// the end before the caller goes deeper, so that a deep tree does not keep
/// many directory streams open.
fn list_dir(dir: BorrowedFd<'_>) -> io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in rustix::fs::Dir::read_from(dir)? {
        let name = entry?.file_name().to_bytes().to_vec();
        if name != b"." && name != b".." {
            names.push(OsString::from(OsStr::from_bytes(&name)));
        }
    }
    Ok(names)
}

/// Reads at most `limit` bytes from the start of a regular file. A symbolic
/// link, a FIFO or a device is refused, so that a signature check never
/// follows a link and never blocks.
pub fn read_head(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = fs::File::from(rustix::fs::open(path, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    let mut head = Vec::new();
    file.take(limit as u64).read_to_end(&mut head)?;
    Ok(head)
}

/// Writes a file through a temporary file in the same directory and a
/// rename, so that a reader sees the old or the new content, never a part.
/// Makes the parent directory when it does not exist.
pub fn write_atomic(path: &Path, content: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path has no parent"))?;
    fs::create_dir_all(parent)?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp-{}", std::process::id()));
    let temporary = parent.join(name);
    let result = (|| {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(content)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// The size and the free space of a file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskSpace {
    pub total_bytes: u64,
    /// The space that a user without root can use.
    pub free_bytes: u64,
}

pub fn disk_space(path: &Path) -> io::Result<DiskSpace> {
    let stat = rustix::fs::statvfs(path)?;
    Ok(DiskSpace {
        total_bytes: stat.f_blocks * stat.f_frsize,
        free_bytes: stat.f_bavail * stat.f_frsize,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::{Duration, SystemTime};

    use tempfile::TempDir;

    struct Tree {
        _dir: TempDir,
        base: PathBuf,
    }

    /// A temporary directory with `root/` (the cleaning root) and `outside/`.
    fn tree() -> Tree {
        let dir = TempDir::new().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir(base.join("root")).unwrap();
        fs::create_dir(base.join("outside")).unwrap();
        Tree { _dir: dir, base }
    }

    impl Tree {
        fn path(&self, relative: &str) -> PathBuf {
            self.base.join(relative)
        }

        fn file(&self, relative: &str, content: &[u8]) -> PathBuf {
            let path = self.path(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        }

        fn root(&self) -> PathBuf {
            self.path("root")
        }
    }

    fn remove(path: &Path, root: &Path, mounts: &MountTable) -> Result<Removal, RemoveError> {
        remove_tree(
            path,
            &RemoveOptions {
                root,
                mounts,
                dry_run: false,
            },
        )
    }

    fn no_mounts() -> MountTable {
        MountTable::default()
    }

    fn change_time(meta: &Metadata) -> Timestamp {
        let ctime = Timestamp::new(meta.ctime(), meta.ctime_nsec() as i32).unwrap();
        let mtime = Timestamp::new(meta.mtime(), meta.mtime_nsec() as i32).unwrap();
        ctime.max(mtime)
    }

    fn set_old_mtime(path: &Path) {
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        fs::File::open(path).unwrap().set_modified(old).unwrap();
    }

    #[test]
    fn removes_a_tree_below_the_root() {
        let t = tree();
        t.file("root/item/a/b/c.txt", b"content");
        t.file("root/item/d.txt", b"content");
        let removal = remove(&t.path("root/item"), &t.root(), &no_mounts()).unwrap();
        assert!(removal.is_complete(), "{removal:?}");
        assert!(removal.bytes > 0);
        assert!(!t.path("root/item").exists());
        assert!(t.root().exists());
    }

    #[test]
    fn symlink_to_outside_is_removed_and_its_target_survives() {
        let t = tree();
        let target = t.file("outside/important.txt", b"keep me");
        fs::create_dir(t.path("root/item")).unwrap();
        symlink(t.path("outside"), t.path("root/item/link-to-dir")).unwrap();
        symlink(&target, t.path("root/item/link-to-file")).unwrap();
        let removal = remove(&t.path("root/item"), &t.root(), &no_mounts()).unwrap();
        assert!(removal.is_complete(), "{removal:?}");
        assert!(!t.path("root/item").exists());
        assert_eq!(fs::read(&target).unwrap(), b"keep me");
    }

    #[test]
    fn a_symlink_as_the_target_removes_only_the_link() {
        let t = tree();
        let target = t.file("outside/dir/important.txt", b"keep me");
        symlink(t.path("outside/dir"), t.path("root/link")).unwrap();
        let removal = remove(&t.path("root/link"), &t.root(), &no_mounts()).unwrap();
        assert!(removal.is_complete());
        assert!(fs::symlink_metadata(t.path("root/link")).is_err());
        assert!(target.exists());
    }

    #[test]
    fn path_outside_the_root_is_refused() {
        let t = tree();
        let outside = t.file("outside/file.txt", b"x");
        let error = remove(&outside, &t.root(), &no_mounts()).unwrap_err();
        assert!(matches!(error, RemoveError::NotBelowRoot { .. }), "{error}");
        assert!(outside.exists());
    }

    #[test]
    fn the_root_itself_is_refused() {
        let t = tree();
        t.file("root/file.txt", b"x");
        let error = remove(&t.root(), &t.root(), &no_mounts()).unwrap_err();
        assert!(matches!(error, RemoveError::NotBelowRoot { .. }), "{error}");
        assert!(t.path("root/file.txt").exists());
    }

    #[test]
    fn a_sibling_with_the_root_as_name_prefix_is_refused() {
        let t = tree();
        let sibling = t.file("root2/file.txt", b"x");
        let error = remove(&sibling, &t.root(), &no_mounts()).unwrap_err();
        assert!(matches!(error, RemoveError::NotBelowRoot { .. }), "{error}");
        assert!(sibling.exists());
    }

    #[test]
    fn parent_component_is_refused() {
        let t = tree();
        let outside = t.file("outside/file.txt", b"x");
        fs::create_dir(t.path("root/sub")).unwrap();
        let tricky = t.root().join("sub/../../outside/file.txt");
        let error = remove(&tricky, &t.root(), &no_mounts()).unwrap_err();
        assert!(matches!(error, RemoveError::ParentComponent(_)), "{error}");
        assert!(outside.exists());
    }

    #[test]
    fn relative_path_is_refused() {
        let t = tree();
        let error = remove(Path::new("root/item"), &t.root(), &no_mounts()).unwrap_err();
        assert!(matches!(error, RemoveError::NotAbsolute(_)), "{error}");
    }

    #[test]
    fn a_path_through_a_symlinked_directory_is_refused() {
        let t = tree();
        let outside = t.file("outside/victim/file.txt", b"x");
        symlink(t.path("outside"), t.path("root/link")).unwrap();
        let error = remove(&t.path("root/link/victim"), &t.root(), &no_mounts()).unwrap_err();
        assert!(matches!(error, RemoveError::NotBelowRoot { .. }), "{error}");
        assert!(outside.exists());
    }

    #[test]
    fn a_root_that_became_a_symlink_after_the_plan_is_refused() {
        let t = tree();
        let other = t.file("outside/item/file.txt", b"keep me");
        fs::remove_dir(t.root()).unwrap();
        symlink(t.path("outside"), t.root()).unwrap();
        let error = remove(&t.path("root/item"), &t.root(), &no_mounts()).unwrap_err();
        assert!(matches!(error, RemoveError::Resolved { .. }), "{error}");
        assert!(other.exists());
    }

    #[test]
    fn a_path_with_a_parent_that_became_a_symlink_is_refused() {
        let t = tree();
        let other = t.file("root/b/item/file.txt", b"keep me");
        symlink(t.path("root/b"), t.path("root/a")).unwrap();
        let error = remove(&t.path("root/a/item"), &t.root(), &no_mounts()).unwrap_err();
        assert!(matches!(error, RemoveError::Resolved { .. }), "{error}");
        assert!(other.exists());
    }

    #[test]
    fn a_mount_point_in_the_tree_is_not_entered_and_not_removed() {
        let t = tree();
        let mounted = t.file("root/item/mnt/data.txt", b"on another mount");
        t.file("root/item/build/out.o", b"object");
        let mounts = MountTable::from_points([t.path("root/item/mnt")]);
        let removal = remove(&t.path("root/item"), &t.root(), &mounts).unwrap();
        assert_eq!(removal.not_entered, vec![t.path("root/item/mnt")]);
        assert!(removal.failed.is_empty(), "{removal:?}");
        assert!(!removal.is_complete());
        assert!(mounted.exists());
        assert!(!t.path("root/item/build").exists());
    }

    #[test]
    fn a_mount_point_as_the_target_is_refused() {
        let t = tree();
        let mounted = t.file("root/mnt/data.txt", b"x");
        let mounts = MountTable::from_points([t.path("root/mnt")]);
        let error = remove(&t.path("root/mnt"), &t.root(), &mounts).unwrap_err();
        assert!(matches!(error, RemoveError::MountPoint(_)), "{error}");
        assert!(mounted.exists());
    }

    #[test]
    fn a_target_below_a_mount_point_is_refused() {
        let t = tree();
        let mounted = t.file("root/mnt/item/data.txt", b"x");
        let mounts = MountTable::from_points([t.path("root/mnt")]);
        let error = remove(&t.path("root/mnt/item"), &t.root(), &mounts).unwrap_err();
        assert!(matches!(error, RemoveError::MountPoint(_)), "{error}");
        assert!(mounted.exists());
    }

    #[test]
    fn dry_run_removes_nothing_and_counts_the_bytes() {
        let t = tree();
        t.file("root/item/a/b.bin", &[7u8; 20_000]);
        t.file("root/item/c.bin", &[7u8; 5_000]);
        let read_only = t.path("root/item/a");
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o555)).unwrap();
        let measured = measure(&t.path("root/item"), &no_mounts()).unwrap();
        let removal = remove_tree(
            &t.path("root/item"),
            &RemoveOptions {
                root: &t.root(),
                mounts: &no_mounts(),
                dry_run: true,
            },
        )
        .unwrap();
        assert!(removal.dry_run);
        assert!(removal.is_complete(), "{removal:?}");
        assert_eq!(removal.bytes, measured.bytes);
        assert!(t.path("root/item/a/b.bin").exists());
        assert!(t.path("root/item/c.bin").exists());
        let mode = fs::metadata(&read_only).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o555, "dry run must not change permissions");
    }

    #[test]
    fn read_only_directories_are_removed() {
        let t = tree();
        t.file("root/item/pkg/mod/file.go", b"package x");
        for dir in ["root/item/pkg/mod", "root/item/pkg"] {
            fs::set_permissions(t.path(dir), fs::Permissions::from_mode(0o555)).unwrap();
        }
        let removal = remove(&t.path("root/item"), &t.root(), &no_mounts()).unwrap();
        assert!(removal.is_complete(), "{removal:?}");
        assert!(!t.path("root/item").exists());
    }

    #[test]
    fn a_hard_link_is_counted_one_time() {
        let t = tree();
        let file = t.file("root/item/a.bin", &[1u8; 40_000]);
        fs::hard_link(&file, t.path("root/item/b.bin")).unwrap();
        let file_bytes = fs::metadata(&file).unwrap().blocks() * 512;
        let dir_bytes = fs::metadata(t.path("root/item")).unwrap().blocks() * 512;
        let measured = measure(&t.path("root/item"), &no_mounts()).unwrap();
        assert_eq!(measured.bytes, file_bytes + dir_bytes);
        let removal = remove(&t.path("root/item"), &t.root(), &no_mounts()).unwrap();
        assert_eq!(removal.bytes, measured.bytes);
    }

    #[test]
    fn walk_does_not_follow_symlinks() {
        let t = tree();
        t.file("outside/big.bin", &[1u8; 100_000]);
        t.file("root/item/small.txt", b"x");
        symlink(t.path("outside"), t.path("root/item/link")).unwrap();
        let walk = walk(&t.path("root/item"), &no_mounts(), 0, |_| Visit::Continue).unwrap();
        assert!(walk.item.bytes < 100_000, "{:?}", walk.item);
        assert_eq!(walk.regular_files, 1);
    }

    #[test]
    fn walk_does_not_enter_a_mount_point() {
        let t = tree();
        t.file("root/item/mnt/big.bin", &[1u8; 100_000]);
        t.file("root/item/small.txt", b"x");
        let mounts = MountTable::from_points([t.path("root/item/mnt")]);
        let walk = walk(&t.path("root/item"), &mounts, 0, |_| Visit::Continue).unwrap();
        assert_eq!(walk.not_entered, vec![t.path("root/item/mnt")]);
        assert!(walk.item.bytes < 100_000, "{:?}", walk.item);
        assert_eq!(walk.regular_files, 1);
    }

    #[test]
    fn newest_change_comes_from_the_newest_file_in_a_deep_tree() {
        let t = tree();
        let deep = t.file("root/item/a/b/c/d/e/deep.txt", b"old");
        t.file("root/item/shallow.txt", b"old");
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&deep, b"new content").unwrap();
        let newest = change_time(&fs::metadata(&deep).unwrap());
        let shallow = change_time(&fs::metadata(t.path("root/item/shallow.txt")).unwrap());
        assert!(newest > shallow);
        let item = measure(&t.path("root/item"), &no_mounts()).unwrap();
        assert_eq!(item.newest_change, Some(newest));
    }

    #[test]
    fn ctime_wins_over_an_old_mtime() {
        let t = tree();
        let file = t.file("root/item/unpacked.txt", b"from an archive");
        set_old_mtime(&file);
        set_old_mtime(&t.path("root/item"));
        let file_meta = fs::metadata(&file).unwrap();
        assert_eq!(file_meta.mtime(), 1_000_000_000);
        let item = measure(&t.path("root/item"), &no_mounts()).unwrap();
        let ctime = Timestamp::new(file_meta.ctime(), file_meta.ctime_nsec() as i32).unwrap();
        let newest = item.newest_change.unwrap();
        assert!(newest >= ctime);
        assert!(newest.as_second() > 1_000_000_000 + 86_400);
    }

    #[test]
    fn an_empty_directory_uses_its_own_times() {
        let t = tree();
        fs::create_dir(t.path("root/empty")).unwrap();
        let meta = fs::metadata(t.path("root/empty")).unwrap();
        let item = measure(&t.path("root/empty"), &no_mounts()).unwrap();
        assert_eq!(item.newest_change, Some(change_time(&meta)));
        assert!(!item.unreadable);
    }

    #[test]
    fn a_directory_that_cannot_be_opened_is_a_permission_failure() {
        let t = tree();
        t.file("root/item/locked/secret.txt", b"x");
        t.file("root/item/other.txt", b"y");
        let locked = t.path("root/item/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&locked).is_ok() {
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            return; // root can read the directory: nothing to test
        }
        let removal = remove(&t.path("root/item"), &t.root(), &no_mounts()).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(removal.failed.len(), 1, "{removal:?}");
        assert_eq!(removal.failed[0].path, locked);
        assert!(removal.failed[0].permission_denied);
        assert!(t.path("root/item/locked/secret.txt").exists());
        assert!(!t.path("root/item/other.txt").exists());
    }

    #[test]
    fn an_unreadable_directory_makes_the_age_unknown() {
        let t = tree();
        t.file("root/item/locked/secret.txt", b"x");
        let locked = t.path("root/item/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable_anyway = fs::read_dir(&locked).is_ok();
        let item = measure(&t.path("root/item"), &no_mounts()).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if readable_anyway {
            return; // root can read the directory: nothing to test
        }
        assert!(item.unreadable);
        assert_eq!(item.age_days(Timestamp::now()), None);
    }

    #[test]
    fn visitor_marks_a_signature_directory_and_stops_below_it() {
        let t = tree();
        t.file("root/proj/src/main.rs", b"fn main() {}");
        t.file("root/proj/target/CACHEDIR.TAG", b"Signature: x");
        t.file("root/proj/target/debug/app", &[1u8; 30_000]);
        t.file("root/proj/target/debug/inner/CACHEDIR.TAG", b"Signature: x");
        let mut visited = Vec::new();
        let walk = walk(&t.path("root/proj"), &no_mounts(), 3, |dir| {
            visited.push(dir.path.to_path_buf());
            if dir.has("CACHEDIR.TAG", EntryKind::File) {
                Visit::Mark
            } else {
                Visit::Continue
            }
        })
        .unwrap();
        assert_eq!(walk.marked.len(), 1);
        let target = &walk.marked[0];
        assert_eq!(target.path, t.path("root/proj/target"));
        assert!(target.bytes >= 30_000 && target.bytes < walk.item.bytes);
        assert!(!visited.contains(&t.path("root/proj/target/debug")));
        assert!(visited.contains(&t.path("root/proj/src")));
    }

    #[test]
    fn mark_and_continue_measures_a_directory_and_marks_below_it() {
        let t = tree();
        t.file("root/repo/wt/src/main.rs", b"fn main() {}");
        t.file("root/repo/wt/target/CACHEDIR.TAG", b"Signature: x");
        t.file("root/repo/wt/target/debug/app", &[1u8; 30_000]);
        let walk = walk(&t.path("root/repo"), &no_mounts(), 3, |dir| {
            if dir.path.ends_with("wt") {
                Visit::MarkAndContinue
            } else if dir.has("CACHEDIR.TAG", EntryKind::File) {
                Visit::Mark
            } else {
                Visit::Continue
            }
        })
        .unwrap();
        let paths: Vec<&Path> = walk.marked.iter().map(|m| m.path.as_path()).collect();
        assert_eq!(
            paths,
            vec![t.path("root/repo/wt/target"), t.path("root/repo/wt")]
        );
        let (target, worktree) = (&walk.marked[0], &walk.marked[1]);
        assert!(target.bytes >= 30_000 && target.bytes < worktree.bytes);
        assert!(worktree.bytes < walk.item.bytes);
    }

    #[test]
    fn visitor_is_not_called_below_the_depth_limit() {
        let t = tree();
        t.file("root/item/a/b/c/file.txt", b"x");
        let mut depths = Vec::new();
        walk(&t.path("root/item"), &no_mounts(), 1, |dir| {
            depths.push(dir.depth);
            Visit::Continue
        })
        .unwrap();
        assert_eq!(depths, vec![0, 1]);
    }

    #[test]
    fn mountinfo_is_parsed_with_escapes() {
        let text = "\
22 1 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw
97 22 8:2 /home/u/src /home/u/tmp/with\\040space rw,relatime shared:1 - ext4 /dev/sda2 rw
";
        let mounts = MountTable::parse(text);
        assert!(mounts.is_mount_point(Path::new("/")));
        assert!(mounts.is_mount_point(Path::new("/home/u/tmp/with space")));
        assert!(mounts.has_points_below(Path::new("/home/u/tmp")));
        assert!(!mounts.has_points_below(Path::new("/home/u/tmp/with space")));
    }

    #[test]
    fn read_head_refuses_symlinks_and_reads_a_prefix() {
        let t = tree();
        let tag = t.file(
            "root/CACHEDIR.TAG",
            b"Signature: 8a477f597d28d172789f06886806bc55\nmore",
        );
        symlink(&tag, t.path("root/link.TAG")).unwrap();
        assert_eq!(read_head(&tag, 10).unwrap(), b"Signature:");
        assert!(read_head(&t.path("root/link.TAG"), 10).is_err());
        assert!(read_head(&t.root(), 10).is_err());
    }

    #[test]
    fn write_atomic_makes_the_directory_and_replaces_the_file() {
        let t = tree();
        let path = t.path("root/state/harava/file.json");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn disk_space_reports_a_size() {
        let t = tree();
        let space = disk_space(&t.root()).unwrap();
        assert!(space.total_bytes > 0);
        assert!(space.free_bytes <= space.total_bytes);
    }
}
