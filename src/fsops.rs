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
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use jiff::Timestamp;
use rustix::fs::{Access, AtFlags, FileType, Mode, OFlags, StatxAttributes, StatxFlags};
use serde::{Deserialize, Serialize};

use crate::model::Item;
use crate::stop::StopFlag;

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
    fn of(kind: FileType) -> Self {
        match kind {
            FileType::Symlink => Self::Symlink,
            FileType::Directory => Self::Dir,
            FileType::RegularFile => Self::File,
            _ => Self::Other,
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
    /// The device and the inode of the directory, for its ID.
    pub device: u64,
    pub inode: u64,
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
/// The walk opens each directory relative to its parent with `O_NOFOLLOW`
/// and checks its device and inode (see [`Cursor`]). A directory that a
/// symbolic link or another directory replaced after the listing is not
/// entered: that part is unreadable.
///
/// The visitor sees each directory at a depth of `visit_depth` or less, so
/// that the classifier can look for signature files in the same walk.
pub fn walk(
    start: &Path,
    mounts: &MountTable,
    visit_depth: usize,
    visitor: impl FnMut(&DirVisit<'_>) -> Visit,
) -> io::Result<Walk> {
    walk_until(start, mounts, &StopFlag::never(), visit_depth, visitor)
}

/// Like [`walk`], but stops with [`io::ErrorKind::Interrupted`] when `stop`
/// is requested.
pub fn walk_until(
    start: &Path,
    mounts: &MountTable,
    stop: &StopFlag,
    visit_depth: usize,
    visitor: impl FnMut(&DirVisit<'_>) -> Visit,
) -> io::Result<Walk> {
    if stop.is_requested() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
    }
    let start = canonical_parent(start)?;
    let node = Node::of_path(&start)?;
    let mut walker = Walker {
        device: node.device,
        check_mounts: mounts.has_points_below(&start),
        mounts,
        visit_depth,
        visitor,
        seen_links: HashSet::new(),
        not_entered: Vec::new(),
        path: start,
    };
    let opened = match node.kind {
        FileType::Directory => Cursor::open(&walker.path, &node).ok(),
        _ => None,
    };
    let Some(mut cursor) = opened else {
        // A file, or a directory that the walk cannot open.
        let mut summary = Summary::default();
        summary.add(&node, &mut walker.seen_links);
        summary.unreadable = node.kind == FileType::Directory;
        return Ok(Walk {
            regular_files: summary.regular_files,
            item: summary.into_item(walker.path, &node),
            marked: Vec::new(),
            not_entered: Vec::new(),
        });
    };
    let mut marked = Vec::new();
    let mut stack = vec![walker.read(&cursor, node, 0, true)];
    loop {
        if stop.is_requested() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        let frame = stack.last_mut().expect("stack is not empty");
        if let Some((name, node)) = frame.subdirs.pop() {
            let (depth, visit) = (frame.depth + 1, frame.visit_below);
            if cursor.down(&name, &node).is_err() {
                // The walk cannot open the directory, or it changed after
                // the listing.
                frame.summary.add(&node, &mut walker.seen_links);
                frame.summary.unreadable = true;
                continue;
            }
            walker.path.push(&name);
            let child = walker.read(&cursor, node, depth, visit);
            stack.push(child);
            continue;
        }
        let done = stack.pop().expect("stack is not empty");
        let Some(parent) = stack.last_mut() else {
            return Ok(Walk {
                regular_files: done.summary.regular_files,
                item: done.into_item(walker.path),
                marked,
                not_entered: walker.not_entered,
            });
        };
        parent.summary.merge(&done.summary);
        if done.mark {
            marked.push(done.into_item(walker.path.clone()));
        }
        walker.path.pop();
        if cursor.up().is_err() {
            // The walk cannot go on from here: the rest is unreadable.
            for frame in &mut stack {
                frame.subdirs.clear();
                frame.summary.unreadable = true;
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
    /// The path of the directory of the cursor.
    path: PathBuf,
}

struct Frame {
    node: Node,
    depth: usize,
    summary: Summary,
    subdirs: Vec<(OsString, Node)>,
    visit_below: bool,
    mark: bool,
}

impl Frame {
    fn into_item(self, path: PathBuf) -> Item {
        self.summary.into_item(path, &self.node)
    }
}

impl<F: FnMut(&DirVisit<'_>) -> Visit> Walker<'_, F> {
    /// Reads the directory of the cursor: measures its files, and lists the
    /// subdirectories that the walk enters later.
    fn read(&mut self, cursor: &Cursor, node: Node, depth: usize, visit: bool) -> Frame {
        let mut frame = Frame {
            summary: Summary::default(),
            subdirs: Vec::new(),
            visit_below: false,
            mark: false,
            node,
            depth,
        };
        frame.summary.add(&frame.node, &mut self.seen_links);
        let visit = visit && depth <= self.visit_depth;
        let Ok(names) = list_dir(cursor.fd()) else {
            frame.summary.unreadable = true;
            return frame;
        };
        let mut entries = Vec::new();
        for name in names {
            let child = match Node::at(cursor.fd(), &name) {
                Ok(child) => child,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => {
                    frame.summary.unreadable = true;
                    continue;
                }
            };
            if visit {
                entries.push(Entry {
                    name: name.clone(),
                    kind: EntryKind::of(child.kind),
                });
            }
            let is_dir = child.kind == FileType::Directory;
            let boundary = child.mount_root
                || (is_dir && child.device != self.device)
                || (self.check_mounts && self.mounts.is_mount_point(&self.path.join(&name)));
            if boundary {
                self.not_entered.push(self.path.join(&name));
            } else if is_dir {
                frame.subdirs.push((name, child));
            } else {
                frame.summary.add(&child, &mut self.seen_links);
            }
        }
        if visit {
            let view = DirVisit {
                path: &self.path,
                device: frame.node.device,
                inode: frame.node.inode,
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
    fn add(&mut self, node: &Node, seen_links: &mut HashSet<(u64, u64)>) {
        let first_link = node.kind == FileType::Directory
            || node.links <= 1
            || seen_links.insert((node.device, node.inode));
        if first_link {
            self.bytes += node.bytes;
        }
        if node.kind == FileType::RegularFile {
            self.regular_files += 1;
        }
        self.newest_change = self.newest_change.max(node.mtime).max(node.ctime);
    }

    fn merge(&mut self, other: &Summary) {
        self.bytes += other.bytes;
        self.newest_change = self.newest_change.max(other.newest_change);
        self.unreadable |= other.unreadable;
        self.regular_files += other.regular_files;
    }

    fn into_item(self, path: PathBuf, node: &Node) -> Item {
        Item {
            path,
            bytes: self.bytes,
            newest_change: self.newest_change,
            unreadable: self.unreadable,
            device: node.device,
            inode: node.inode,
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
    /// Checked between entries and subdirectories to stop early.
    pub stop: &'a StopFlag,
}

/// An entry that could not be removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub path: PathBuf,
    pub error: String,
    /// The system refused the access (`EACCES` or `EPERM`), for example
    /// for a file that a subuid owns.
    pub permission_denied: bool,
}

/// The result of [`remove_tree`]. `harava internal-remove` writes it as
/// JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// True when the stop flag ended the removal before the tree finished.
    #[serde(default)]
    pub stopped: bool,
}

impl Removal {
    pub fn is_complete(&self) -> bool {
        !self.stopped && self.not_entered.is_empty() && self.failed.is_empty()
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
/// refused. When `path` is a symbolic link, only the link is removed.
///
/// The removal opens each directory relative to its parent with
/// `O_NOFOLLOW` and checks its device and inode (see [`Cursor`]), so that a
/// directory that is changed to a link during the removal is not followed.
/// It does not go into a mount point or a directory on another device: it
/// keeps them and the directories above them. A directory with no write
/// permission for the owner gets it, so that read-only trees (for example a
/// Go module cache in a temporary directory) can be removed. A directory
/// that stays gets its old mode back.
///
/// In a dry run, a directory that another user owns and that harava cannot
/// write is a failure with `permission_denied`: the real run cannot empty
/// it, but `podman unshare` can when a subuid owns it.
pub fn remove_tree(path: &Path, options: &RemoveOptions<'_>) -> Result<Removal, RemoveError> {
    remove_tree_as(path, options, rustix::process::geteuid().as_raw())
}

/// [`remove_tree`] for the user `euid`. A test gives another user, to
/// simulate a directory that a subuid owns.
fn remove_tree_as(
    path: &Path,
    options: &RemoveOptions<'_>,
    euid: u32,
) -> Result<Removal, RemoveError> {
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

    // Go from the root down to the parent of the target, and check that none
    // of the directories is a mount point.
    let root_node = Node::of_path(&root).map_err(io_error(&root))?;
    let mut cursor = Cursor::open(&root, &root_node).map_err(io_error(&root))?;
    let mut names: Vec<&OsStr> = relative.iter().collect();
    let name = names.pop().expect("relative path is not empty");
    let mut current = root.clone();
    for component in names {
        current.push(component);
        let node = Node::at(cursor.fd(), component).map_err(io_error(&current))?;
        check_dir_boundary(&node, &current, &root_node, options.mounts)?;
        cursor.down(component, &node).map_err(io_error(&current))?;
    }

    let node = Node::at(cursor.fd(), name).map_err(io_error(&target))?;
    if node.kind == FileType::Directory {
        check_dir_boundary(&node, &target, &root_node, options.mounts)?;
    } else if node.mount_root || options.mounts.is_mount_point(&target) {
        return Err(RemoveError::MountPoint(target));
    }

    let mut remover = Remover {
        device: root_node.device,
        mounts: options.mounts,
        check_mounts: options.mounts.has_points_below(&target),
        stop: options.stop,
        euid,
        seen_links: HashSet::new(),
        path: current,
        removal: Removal {
            path: target.clone(),
            dry_run: options.dry_run,
            bytes: 0,
            not_entered: Vec::new(),
            failed: Vec::new(),
            stopped: false,
        },
    };
    if options.stop.is_requested() {
        remover.removal.stopped = true;
        return Ok(remover.removal);
    }
    if node.kind == FileType::Directory {
        remover.remove_dir(&mut cursor, name, node);
    } else if let Err(error) = remover.unlink(cursor.fd(), name, &node) {
        remover.fail(target, error);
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
    device: u64,
    mounts: &'a MountTable,
    check_mounts: bool,
    stop: &'a StopFlag,
    /// The user of the removal, for the check of a dry run.
    euid: u32,
    seen_links: HashSet<u64>,
    /// The path of the directory of the cursor.
    path: PathBuf,
    removal: Removal,
}

/// A directory that the remover empties. The cursor is in it.
struct Level {
    /// The name in the parent directory.
    name: OsString,
    node: Node,
    /// The entries that the remover did not examine yet.
    names: Vec<OsString>,
    /// No entry stayed so far.
    empty: bool,
    /// The remover added the owner permissions. When the directory stays,
    /// it gets its old mode back.
    mode_changed: bool,
}

/// What [`Remover::examine`] did with an entry.
enum Next {
    /// The entry is removed (true) or stays (false).
    Done(bool),
    /// The entry is a directory to empty and remove.
    Enter(OsString, Node),
}

impl Remover<'_> {
    /// Removes the directory `name` in the directory of the cursor, and all
    /// that is in it. Returns true when it is removed (in a dry run: when it
    /// would be removed). The work is a loop with a stack, not a recursion,
    /// so that a deep tree cannot overflow the call stack. The cursor ends
    /// in the directory where it started. When it cannot go back up, the
    /// removal stops and the rest stays.
    fn remove_dir(&mut self, cursor: &mut Cursor, name: &OsStr, node: Node) -> bool {
        let Some(top) = self.enter(cursor, name.to_os_string(), node) else {
            return false;
        };
        let mut stack = vec![top];
        loop {
            if self.stop.is_requested() {
                self.removal.stopped = true;
                while let Some(mut level) = stack.pop() {
                    level.empty = false;
                    if self.leave(cursor, level).is_none() {
                        return false;
                    }
                }
                return false;
            }
            let level = stack.last_mut().expect("the stack is not empty");
            if let Some(name) = level.names.pop() {
                let removed = match self.examine(cursor, name) {
                    Next::Done(removed) => removed,
                    Next::Enter(name, node) => match self.enter(cursor, name, node) {
                        Some(child) => {
                            stack.push(child);
                            continue;
                        }
                        None => false,
                    },
                };
                stack.last_mut().expect("the stack is not empty").empty &= removed;
                continue;
            }
            let level = stack.pop().expect("the stack is not empty");
            let Some(removed) = self.leave(cursor, level) else {
                return false;
            };
            match stack.last_mut() {
                Some(parent) => parent.empty &= removed,
                None => return removed,
            }
        }
    }

    /// Examines one entry of the directory of the cursor: removes a file or
    /// a link, keeps a mount point, and gives a subdirectory to enter.
    fn examine(&mut self, cursor: &Cursor, name: OsString) -> Next {
        let child = match Node::at(cursor.fd(), &name) {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Next::Done(true),
            Err(error) => return Next::Done(self.fail(self.path.join(&name), error)),
        };
        let is_dir = child.kind == FileType::Directory;
        let boundary = child.mount_root
            || (is_dir && child.device != self.device)
            || (self.check_mounts && self.mounts.is_mount_point(&self.path.join(&name)));
        if boundary {
            self.removal.not_entered.push(self.path.join(&name));
            return Next::Done(false);
        }
        if is_dir {
            return Next::Enter(name, child);
        }
        match self.unlink(cursor.fd(), &name, &child) {
            Ok(()) => Next::Done(true),
            Err(error) => Next::Done(self.fail(self.path.join(&name), error)),
        }
    }

    /// Goes into the subdirectory `name` and lists it. `None` when the
    /// cursor cannot go into it: then the cursor stays where it is.
    fn enter(&mut self, cursor: &mut Cursor, name: OsString, node: Node) -> Option<Level> {
        self.path.push(&name);
        if let Err(error) = cursor.down(&name, &node) {
            self.fail(self.path.clone(), error);
            self.path.pop();
            return None;
        }
        let mut level = Level {
            name,
            node,
            names: Vec::new(),
            empty: true,
            mode_changed: false,
        };
        if let Err(error) = self.prepare(cursor.fd(), &mut level) {
            level.empty = self.fail(self.path.clone(), error);
        }
        Some(level)
    }

    /// Gives the owner the permissions to empty the directory, when they
    /// are missing, and lists it. A dry run changes nothing: it only checks
    /// that the real run can empty the directory.
    fn prepare(&mut self, dir: BorrowedFd<'_>, level: &mut Level) -> io::Result<()> {
        let permissions = level.node.permissions;
        if self.removal.dry_run {
            if !self.can_empty(dir, &level.node) {
                let error = io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "another user owns the directory and harava cannot write it: \
                     the removal may need podman unshare",
                );
                level.empty = self.fail(self.path.clone(), error);
            }
        } else if permissions & 0o700 != 0o700 {
            rustix::fs::fchmod(dir, Mode::from_bits_truncate(permissions | 0o700))?;
            level.mode_changed = true;
        }
        level.names = list_dir(dir)?;
        Ok(())
    }

    /// True when the real run can remove the entries of the directory: the
    /// user owns it, thus can add the permissions, or can write it now.
    fn can_empty(&self, dir: BorrowedFd<'_>, node: &Node) -> bool {
        let access = Access::WRITE_OK | Access::EXEC_OK;
        node.owner == self.euid || rustix::fs::accessat(dir, c".", access, AtFlags::EACCESS).is_ok()
    }

    /// Goes back to the parent, and removes the directory when it is empty.
    /// A directory that stays gets its old mode back. `None` when the cursor
    /// cannot go back up.
    fn leave(&mut self, cursor: &mut Cursor, level: Level) -> Option<bool> {
        let dir = match cursor.up() {
            Ok(dir) => dir,
            Err(error) => {
                self.fail(self.path.clone(), error);
                return None;
            }
        };
        let removed = level.empty
            && match self.unlink(cursor.fd(), &level.name, &level.node) {
                Ok(()) => true,
                Err(error) => self.fail(self.path.clone(), error),
            };
        if !removed && level.mode_changed {
            let mode = Mode::from_bits_truncate(level.node.permissions);
            if let Err(error) = rustix::fs::fchmod(&dir, mode) {
                self.fail(self.path.clone(), error.into());
            }
        }
        self.path.pop();
        Some(removed)
    }

    /// Removes one entry: a file, a link or an empty directory.
    fn unlink(&mut self, parent: BorrowedFd<'_>, name: &OsStr, node: &Node) -> io::Result<()> {
        if !self.removal.dry_run {
            let flags = if node.kind == FileType::Directory {
                AtFlags::REMOVEDIR
            } else {
                AtFlags::empty()
            };
            rustix::fs::unlinkat(parent, name, flags)?;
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
        Ok(())
    }

    /// Records a failure. Returns false, the value for "not removed".
    fn fail(&mut self, path: PathBuf, error: io::Error) -> bool {
        self.removal.failed.push(Failure {
            path,
            error: error.to_string(),
            permission_denied: error.kind() == io::ErrorKind::PermissionDenied,
        });
        false
    }
}

/// An open directory in a tree, and the way back to where it started. It
/// goes into a subdirectory relative to the current directory with
/// `O_NOFOLLOW`, and goes back with `..`. Each step checks the device and
/// the inode, so that a directory that a symbolic link or a rename replaced
/// is never used. Only one directory is open at a time, thus a deep tree
/// does not use one file descriptor for each level.
struct Cursor {
    dir: OwnedFd,
    /// The device and the inode of each directory from the start to the
    /// current one.
    trail: Vec<(u64, u64)>,
}

impl Cursor {
    /// Opens `path`, which must be the directory `node`.
    fn open(path: &Path, node: &Node) -> io::Result<Self> {
        let dir = open_dir(path)?;
        check_identity(dir.as_fd(), node.id())?;
        Ok(Self {
            dir,
            trail: vec![node.id()],
        })
    }

    fn fd(&self) -> BorrowedFd<'_> {
        self.dir.as_fd()
    }

    /// Goes into the subdirectory `name`, which must be the directory `node`.
    fn down(&mut self, name: &OsStr, node: &Node) -> io::Result<()> {
        let dir = open_dir_at(self.fd(), name)?;
        check_identity(dir.as_fd(), node.id())?;
        self.dir = dir;
        self.trail.push(node.id());
        Ok(())
    }

    /// Goes back to the parent directory. Returns the directory that it
    /// leaves, still open.
    fn up(&mut self) -> io::Result<OwnedFd> {
        let Some(&parent) = self.trail.iter().rev().nth(1) else {
            return Err(io::Error::other("the walk is at its start"));
        };
        let dir = open_dir_at(self.fd(), OsStr::new(".."))?;
        check_identity(dir.as_fd(), parent)?;
        self.trail.pop();
        Ok(std::mem::replace(&mut self.dir, dir))
    }
}

fn check_identity(dir: BorrowedFd<'_>, expected: (u64, u64)) -> io::Result<()> {
    if Node::of_fd(dir)?.id() == expected {
        Ok(())
    } else {
        Err(io::Error::other("the directory changed during the walk"))
    }
}

/// The metadata of an entry, from `statx`, which also tells whether a
/// directory is a mount root.
#[derive(Debug, Clone)]
struct Node {
    kind: FileType,
    permissions: u32,
    owner: u32,
    device: u64,
    inode: u64,
    links: u32,
    bytes: u64,
    mtime: Option<Timestamp>,
    ctime: Option<Timestamp>,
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

    /// The node of `path` itself: a symbolic link is not followed.
    fn of_path(path: &Path) -> io::Result<Self> {
        Self::at(rustix::fs::CWD, path.as_os_str())
    }

    fn id(&self) -> (u64, u64) {
        (self.device, self.inode)
    }

    fn from_statx(stat: rustix::fs::Statx) -> Self {
        let mode = u32::from(stat.stx_mode);
        let mount_root = stat
            .stx_attributes_mask
            .contains(StatxAttributes::MOUNT_ROOT)
            && stat.stx_attributes.contains(StatxAttributes::MOUNT_ROOT);
        let time = |t: rustix::fs::StatxTimestamp| Timestamp::new(t.tv_sec, t.tv_nsec as i32).ok();
        Self {
            kind: FileType::from_raw_mode(mode),
            permissions: mode & 0o7777,
            owner: stat.stx_uid,
            device: rustix::fs::makedev(stat.stx_dev_major, stat.stx_dev_minor),
            inode: stat.stx_ino,
            links: stat.stx_nlink,
            bytes: stat.stx_blocks * 512,
            mtime: time(stat.stx_mtime),
            ctime: time(stat.stx_ctime),
            mount_root,
        }
    }
}

fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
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
    use std::fs::Metadata;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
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
                stop: &StopFlag::never(),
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
                stop: &StopFlag::never(),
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
    fn a_kept_directory_gets_its_old_mode_back() {
        let t = tree();
        t.file("root/item/ro/mnt/data.txt", b"on another mount");
        t.file("root/item/ro/out.o", b"object");
        let read_only = t.path("root/item/ro");
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o555)).unwrap();
        let mounts = MountTable::from_points([t.path("root/item/ro/mnt")]);
        let removal = remove(&t.path("root/item"), &t.root(), &mounts).unwrap();
        let mode = fs::metadata(&read_only).unwrap().permissions().mode();
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(removal.not_entered, vec![t.path("root/item/ro/mnt")]);
        assert!(!t.path("root/item/ro/out.o").exists());
        assert_eq!(mode & 0o7777, 0o555, "the kept directory keeps its mode");
    }

    #[test]
    fn stopping_mid_tree_leaves_remaining_files_and_restores_read_only_mode() {
        let t = tree();
        t.file("root/item/ro/a.txt", b"aaaa");
        t.file("root/item/ro/b.txt", b"bbbb");
        t.file("root/item/ro/c.txt", b"cccc");
        let read_only = t.path("root/item/ro");
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o555)).unwrap();
        // Check 1: before entering `item`; check 2: in `item` before entering
        // `ro`; check 3: in `ro` before first file; check 4: stops before
        // second file.
        let stop = StopFlag::after_checks(3);
        let removal = remove_tree(
            &t.path("root/item"),
            &RemoveOptions {
                root: &t.root(),
                mounts: &no_mounts(),
                dry_run: false,
                stop: &stop,
            },
        )
        .unwrap();
        let mode = fs::metadata(&read_only).unwrap().permissions().mode();
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(removal.stopped, "{removal:?}");
        assert!(!removal.is_complete());
        assert!(removal.failed.is_empty(), "{removal:?}");
        assert!(removal.bytes > 0, "one file was unlinked before stop");
        let remaining: usize = ["a.txt", "b.txt", "c.txt"]
            .iter()
            .filter(|name| read_only.join(name).exists())
            .count();
        assert_eq!(remaining, 2, "two files must stay after stopping mid-tree");
        assert_eq!(
            mode & 0o7777,
            0o555,
            "the unwound directory gets its mode back"
        );
    }

    #[test]
    fn stop_requested_before_remove_tree_removes_nothing() {
        let t = tree();
        let file = t.file("root/item/keep.txt", b"content");
        let stop = StopFlag::new();
        stop.request();
        let removal = remove_tree(
            &t.path("root/item"),
            &RemoveOptions {
                root: &t.root(),
                mounts: &no_mounts(),
                dry_run: false,
                stop: &stop,
            },
        )
        .unwrap();
        assert!(removal.stopped);
        assert!(!removal.is_complete());
        assert_eq!(removal.bytes, 0);
        assert!(file.exists());
    }

    /// Makes `depth` nested directories below `top`, relative to the open
    /// parent, because the full path is longer than `PATH_MAX`.
    fn deep_tree(top: &Path, depth: usize) {
        fs::create_dir(top).unwrap();
        let mut dir = open_dir(top).unwrap();
        for _ in 0..depth {
            rustix::fs::mkdirat(&dir, "d", Mode::from_bits_truncate(0o755)).unwrap();
            dir = open_dir_at(dir.as_fd(), OsStr::new("d")).unwrap();
        }
        let flags = OFlags::CREATE | OFlags::WRONLY | OFlags::CLOEXEC;
        rustix::fs::openat(&dir, "leaf.txt", flags, Mode::from_bits_truncate(0o644)).unwrap();
    }

    #[test]
    fn a_very_deep_tree_is_measured_and_removed_with_a_small_stack() {
        let t = tree();
        let top = t.path("root/deep");
        deep_tree(&top, 20_000);
        let root = t.root();
        let (item, removal) = std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || {
                let item = measure(&top, &no_mounts()).unwrap();
                (item, remove(&top, &root, &no_mounts()).unwrap())
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(!item.unreadable, "{item:?}");
        assert!(removal.is_complete(), "{:?}", removal.failed.first());
        assert_eq!(removal.bytes, item.bytes);
        assert!(!t.path("root/deep").exists());
    }

    #[test]
    fn dry_run_tells_when_only_podman_unshare_can_empty_a_directory() {
        let t = tree();
        t.file("root/item/layer/file", b"x");
        let layer = t.path("root/item/layer");
        fs::set_permissions(&layer, fs::Permissions::from_mode(0o555)).unwrap();
        let options = RemoveOptions {
            root: &t.root(),
            mounts: &no_mounts(),
            dry_run: true,
            stop: &StopFlag::never(),
        };
        // Another user owns the directory, as a subuid of Podman does.
        let other_user = rustix::process::geteuid().as_raw() + 1;
        let removal = remove_tree_as(&t.path("root/item"), &options, other_user).unwrap();
        fs::set_permissions(&layer, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(removal.failed.len(), 1, "{removal:?}");
        assert_eq!(removal.failed[0].path, layer);
        assert!(removal.failed[0].permission_denied);
        assert!(
            removal.failed[0].error.contains("podman unshare"),
            "{removal:?}"
        );
        // The owner can change the mode, thus the real run can remove it.
        let removal = remove_tree(&t.path("root/item"), &options).unwrap();
        assert!(removal.is_complete(), "{removal:?}");
    }

    #[test]
    fn walk_does_not_follow_a_symlink_that_replaced_a_directory() {
        let t = tree();
        t.file("outside/big.bin", &[1u8; 100_000]);
        t.file("root/item/sub/small.txt", b"x");
        let mut visited = Vec::new();
        let walk = walk(&t.path("root/item"), &no_mounts(), 1, |dir| {
            visited.push(dir.entries.to_vec());
            if dir.depth == 0 {
                // After the listing, another program puts a link in the place
                // of the directory.
                fs::rename(t.path("root/item/sub"), t.path("moved")).unwrap();
                symlink(t.path("outside"), t.path("root/item/sub")).unwrap();
            }
            Visit::Continue
        })
        .unwrap();
        assert!(walk.item.bytes < 100_000, "{:?}", walk.item);
        assert!(walk.item.unreadable, "{:?}", walk.item);
        let names: Vec<&OsString> = visited.iter().flatten().map(|e| &e.name).collect();
        assert!(!names.contains(&&OsString::from("big.bin")), "{names:?}");
    }

    #[test]
    fn a_start_directory_that_cannot_be_opened_has_an_unknown_age() {
        let t = tree();
        t.file("root/locked/secret.txt", b"x");
        let locked = t.path("root/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable_anyway = fs::read_dir(&locked).is_ok();
        let item = measure(&locked, &no_mounts()).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if readable_anyway {
            return; // root can read the directory: nothing to test
        }
        assert!(item.unreadable, "{item:?}");
        assert!(item.bytes > 0);
    }

    #[test]
    fn walk_gives_the_device_and_inode_of_std() {
        let t = tree();
        let file = t.file("root/item/a.txt", b"x");
        for path in [t.path("root/item"), file] {
            let item = measure(&path, &no_mounts()).unwrap();
            let meta = fs::symlink_metadata(&path).unwrap();
            assert_eq!((item.device, item.inode), (meta.dev(), meta.ino()));
        }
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
