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
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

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
