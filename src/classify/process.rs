//! The process check: the files and directories that live processes
//! use. An item that holds one of them is kept.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// A (device, inode) pair, as in `stat`.
pub type FileKey = (u64, u64);

/// Collects the (device, inode) of the working directory (`cwd`), the open
/// files (`fd/*`) and the mapped files (`maps`) of each process in
/// `proc_root` (`/proc` on a real system, a fake directory in a test).
///
/// The set also has the (device, inode) of each directory above such a
/// file, so that an item is held when its own (device, inode) is in the set.
/// The directories come from the path that the kernel shows. A process in
/// another mount namespace can show a path that means a different file
/// here: this can only keep more items, never fewer.
///
/// A process that harava cannot read (another user, or it stopped during
/// the check) is ignored. When harava cannot read `proc_root`, or can read
/// the open files of no process other than its own (`hidepid`,
/// `ProtectProc`, a PID namespace), the result tells the problem.
pub fn held_files(proc_root: &Path) -> HeldFiles {
    let listing = match fs::read_dir(proc_root) {
        Ok(listing) => listing,
        Err(error) => {
            return HeldFiles::unknown(format!("cannot read {}: {error}", proc_root.display()));
        }
    };
    let own = std::process::id().to_string();
    let mut held = Held::default();
    let mut readable = false;
    for entry in listing.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .filter(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()))
        else {
            continue;
        };
        readable |= held.process(&entry.path()) && pid != own;
    }
    if !readable {
        return HeldFiles::unknown(format!(
            "{} shows the open files of no other process",
            proc_root.display()
        ));
    }
    HeldFiles::new(held.keys)
}

/// The files and directories that live processes use, from
/// [`held_files`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldFiles {
    keys: HashSet<FileKey>,
    /// Why the set can be incomplete. Then no removal is automatic.
    problem: Option<String>,
}

impl HeldFiles {
    /// A complete set.
    pub fn new(keys: HashSet<FileKey>) -> Self {
        Self {
            keys,
            problem: None,
        }
    }

    /// The processes cannot be read: the set is empty, and `problem` tells
    /// why.
    pub fn unknown(problem: impl Into<String>) -> Self {
        Self {
            keys: HashSet::new(),
            problem: Some(problem.into()),
        }
    }

    pub fn contains(&self, key: &FileKey) -> bool {
        self.keys.contains(key)
    }

    pub fn insert(&mut self, key: FileKey) {
        self.keys.insert(key);
    }

    /// `None` when harava could read the processes.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Adds the files of a later check. A problem of one check stays, so
    /// that a set that was incomplete one time never allows a removal.
    pub fn extend(&mut self, other: HeldFiles) {
        self.keys.extend(other.keys);
        if self.problem.is_none() {
            self.problem = other.problem;
        }
    }
}

#[derive(Default)]
struct Held {
    keys: HashSet<FileKey>,
    /// Directories whose (device, inode) and parents are in `keys`.
    seen_dirs: HashSet<PathBuf>,
}

impl Held {
    /// Returns true when the open files of the process could be read.
    fn process(&mut self, pid_dir: &Path) -> bool {
        self.link(&pid_dir.join("cwd"));
        let fds = fs::read_dir(pid_dir.join("fd"));
        let readable = fds.is_ok();
        for fd in fds.into_iter().flatten().filter_map(Result::ok) {
            self.link(&fd.path());
        }
        if let Ok(maps) = fs::read_to_string(pid_dir.join("maps")) {
            for line in maps.lines() {
                self.mapping(line);
            }
        }
        readable
    }

    /// A `cwd` or `fd` link: the file that it points to, and the directories
    /// above that file.
    fn link(&mut self, link: &Path) {
        if let Ok(meta) = fs::metadata(link) {
            self.keys.insert((meta.dev(), meta.ino()));
        }
        if let Ok(target) = fs::read_link(link) {
            self.parents(&target);
        }
    }

    /// One line of `maps`: `address perms offset major:minor inode path`.
    fn mapping(&mut self, line: &str) {
        let mut fields = line.split_ascii_whitespace().skip(3);
        let (Some(device), Some(inode)) = (fields.next(), fields.next()) else {
            return;
        };
        let inode: u64 = inode.parse().unwrap_or(0);
        if inode == 0 {
            return;
        }
        if let Some((major, minor)) = device.split_once(':') {
            let major = u32::from_str_radix(major, 16);
            let minor = u32::from_str_radix(minor, 16);
            if let (Ok(major), Ok(minor)) = (major, minor) {
                self.keys.insert((rustix::fs::makedev(major, minor), inode));
            }
        }
        let Some(start) = line.find('/') else {
            return;
        };
        let path = Path::new(line[start..].trim_end());
        if let Ok(meta) = fs::metadata(path) {
            self.keys.insert((meta.dev(), meta.ino()));
        }
        self.parents(path);
    }

    fn parents(&mut self, path: &Path) {
        if !path.is_absolute() {
            return;
        }
        for dir in path.ancestors().skip(1) {
            if !self.seen_dirs.insert(dir.to_path_buf()) {
                break;
            }
            if let Ok(meta) = fs::symlink_metadata(dir) {
                self.keys.insert((meta.dev(), meta.ino()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    fn key(path: &Path) -> FileKey {
        let meta = fs::symlink_metadata(path).unwrap();
        (meta.dev(), meta.ino())
    }

    #[test]
    fn cwd_open_files_and_mappings_hold_their_directories() {
        let dir = TempDir::new().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let root = base.join("root");
        for item in ["busy/sub", "open", "mapped/lib", "idle"] {
            fs::create_dir_all(root.join(item)).unwrap();
        }
        fs::write(root.join("open/data.bin"), b"x").unwrap();
        fs::write(root.join("mapped/lib/model.gguf"), b"x").unwrap();
        let proc_root = base.join("proc");
        fs::create_dir_all(proc_root.join("100/fd")).unwrap();
        fs::create_dir_all(proc_root.join("200/fd")).unwrap();
        fs::create_dir_all(proc_root.join("300")).unwrap();
        fs::create_dir_all(proc_root.join("self")).unwrap();
        symlink(root.join("busy/sub"), proc_root.join("100/cwd")).unwrap();
        symlink(root.join("open/data.bin"), proc_root.join("200/fd/3")).unwrap();
        symlink("socket:[12345]", proc_root.join("200/fd/4")).unwrap();
        let mapped = root.join("mapped/lib/model.gguf");
        let meta = fs::metadata(&mapped).unwrap();
        let maps = format!(
            "7f00-7f10 r--s 00000000 {:x}:{:02x} {} {}\n7f10-7f20 rw-p 00000000 00:00 0 [heap]\n",
            rustix::fs::major(meta.dev()),
            rustix::fs::minor(meta.dev()),
            meta.ino(),
            mapped.display()
        );
        fs::write(proc_root.join("300/maps"), maps).unwrap();
        symlink(root.join("idle"), proc_root.join("self/cwd")).unwrap();

        let held = held_files(&proc_root);
        assert_eq!(held.problem(), None);
        for path in [
            "busy",
            "busy/sub",
            "open",
            "open/data.bin",
            "mapped",
            "mapped/lib/model.gguf",
        ] {
            assert!(held.contains(&key(&root.join(path))), "{path} is held");
        }
        assert!(!held.contains(&key(&root.join("idle"))));
    }

    #[test]
    fn a_problem_of_one_check_stays_when_checks_are_added() {
        let mut held = HeldFiles::new(HashSet::from([(1, 2)]));
        held.extend(HeldFiles::unknown("cannot read /proc"));
        held.extend(HeldFiles::new(HashSet::from([(3, 4)])));
        assert!(held.contains(&(1, 2)) && held.contains(&(3, 4)));
        assert_eq!(held.problem(), Some("cannot read /proc"));
    }

    #[test]
    fn a_proc_root_that_cannot_be_read_makes_the_check_unknown() {
        let dir = TempDir::new().unwrap();
        let missing = held_files(&dir.path().join("no-proc"));
        assert!(missing.problem().unwrap().contains("no-proc"));
        assert!(!missing.contains(&key(dir.path())));
    }

    #[test]
    fn a_proc_root_with_no_readable_process_makes_the_check_unknown() {
        let dir = TempDir::new().unwrap();
        let proc_root = dir.path().join("proc");
        // As with `hidepid` or `ProtectProc`: the directories of the
        // processes are not there, or their open files cannot be read.
        fs::create_dir_all(proc_root.join("100")).unwrap();
        fs::create_dir_all(proc_root.join("self/fd")).unwrap();
        fs::create_dir_all(proc_root.join(std::process::id().to_string()).join("fd")).unwrap();
        assert!(held_files(&proc_root).problem().is_some());
        fs::create_dir_all(proc_root.join("99999999/fd")).unwrap();
        assert_eq!(held_files(&proc_root).problem(), None);
    }
}
