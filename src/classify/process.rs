//! The process check (B8): the files and directories that live processes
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
/// the check) is ignored.
pub fn held_files(proc_root: &Path) -> HashSet<FileKey> {
    let mut held = Held::default();
    let Ok(listing) = fs::read_dir(proc_root) else {
        return held.keys;
    };
    for entry in listing.filter_map(Result::ok) {
        let name = entry.file_name();
        let is_pid = name
            .to_str()
            .is_some_and(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()));
        if is_pid {
            held.process(&entry.path());
        }
    }
    held.keys
}

#[derive(Default)]
struct Held {
    keys: HashSet<FileKey>,
    /// Directories whose (device, inode) and parents are in `keys`.
    seen_dirs: HashSet<PathBuf>,
}

impl Held {
    fn process(&mut self, pid_dir: &Path) {
        self.link(&pid_dir.join("cwd"));
        if let Ok(fds) = fs::read_dir(pid_dir.join("fd")) {
            for fd in fds.filter_map(Result::ok) {
                self.link(&fd.path());
            }
        }
        if let Ok(maps) = fs::read_to_string(pid_dir.join("maps")) {
            for line in maps.lines() {
                self.mapping(line);
            }
        }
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
        fs::create_dir_all(proc_root.join("100")).unwrap();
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
    fn a_missing_proc_root_holds_nothing() {
        let dir = TempDir::new().unwrap();
        assert!(held_files(&dir.path().join("no-proc")).is_empty());
    }
}
