//! The usage summary ("Where is the rest?"): the large directories below
//! `$HOME` that harava does not clean, plus the Podman images and volumes.
//!
//! Owner: the usage area. The walk stays on the file system of `$HOME`: it
//! does not go into a mount point or a directory on another device, also not
//! into sshfs or NFS. It does not follow symbolic links. The configured
//! roots are not walked and not counted, because the scan examines them.
//!
//! A row is a directory from depth 1 (directly in `$HOME`) to the depth
//! limit. The rows do not overlap: when a directory has rows below it, its
//! own row has only the bytes that are not in those rows, and it is a row
//! only when these bytes are at the size limit or more. Thus the sum of the
//! rows is the space that the rows show.

use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::fsops::{self, MountTable};
use crate::model::{UsageEntry, UsageKind};
use crate::paths::Paths;

/// The default size limit of a row: 1G.
pub const MIN_BYTES: u64 = 1 << 30;
/// The default depth limit of a row below `$HOME`.
pub const MAX_DEPTH: usize = 3;

#[derive(Debug, Clone)]
pub struct UsageOptions<'a> {
    pub home: PathBuf,
    pub mounts: &'a MountTable,
    /// Directories that are not walked and not counted: the configured
    /// roots, and the storage of a tool whose usage the caller gives as
    /// extra entries (the Podman storage).
    pub excluded: Vec<PathBuf>,
    /// A row has this size or more. The extra entries too.
    pub min_bytes: u64,
    /// The deepest row: 1 for the directories directly in `$HOME`.
    pub max_depth: usize,
}

impl<'a> UsageOptions<'a> {
    /// The defaults ([`MIN_BYTES`], [`MAX_DEPTH`]), with the configured
    /// roots excluded.
    pub fn new(paths: &Paths, config: &Config, mounts: &'a MountTable) -> Self {
        Self {
            home: paths.home().to_path_buf(),
            mounts,
            excluded: config.roots.iter().map(|root| root.path(paths)).collect(),
            min_bytes: MIN_BYTES,
            max_depth: MAX_DEPTH,
        }
    }

    /// Also excludes `path`, for example the Podman storage when the Podman
    /// usage comes as extra entries.
    pub fn exclude(mut self, path: impl Into<PathBuf>) -> Self {
        self.excluded.push(path.into());
        self
    }
}

/// The rows of the usage summary, the largest first: the directory rows
/// and the `extra` entries (Podman images and volumes, measured by the
/// caller) of `min_bytes` or more.
pub fn summarize(
    options: &UsageOptions<'_>,
    extra: Vec<UsageEntry>,
) -> io::Result<Vec<UsageEntry>> {
    let home = fs::canonicalize(&options.home)?;
    let meta = fs::symlink_metadata(&home)?;
    let mut walk = UsageWalk {
        options,
        device: meta.dev(),
        excluded: options
            .excluded
            .iter()
            .map(|path| fs::canonicalize(path).unwrap_or_else(|_| path.clone()))
            .collect(),
        rows: Vec::new(),
    };
    walk.directory(&home, &meta, 0);
    let mut rows = walk.rows;
    rows.extend(
        extra
            .into_iter()
            .filter(|entry| entry.bytes >= options.min_bytes),
    );
    rows.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    Ok(rows)
}

struct UsageWalk<'a> {
    options: &'a UsageOptions<'a>,
    device: u64,
    excluded: Vec<PathBuf>,
    rows: Vec<UsageEntry>,
}

/// The bytes of a directory tree, and the part of them that rows show.
#[derive(Debug, Clone, Copy, Default)]
struct Size {
    total: u64,
    in_rows: u64,
}

impl UsageWalk<'_> {
    fn directory(&mut self, dir: &Path, meta: &Metadata, depth: usize) -> Size {
        let excluded_below = self.excluded.iter().any(|path| path.starts_with(dir));
        if depth >= self.options.max_depth && !excluded_below {
            // No rows below this depth: measure the tree as one item. A part
            // that cannot be read is not counted.
            let total = fsops::measure(dir, self.options.mounts).map_or(0, |item| item.bytes);
            return self.row(dir, depth, Size { total, in_rows: 0 });
        }
        let mut size = Size {
            total: meta.blocks() * 512,
            in_rows: 0,
        };
        let Ok(listing) = fs::read_dir(dir) else {
            return self.row(dir, depth, size);
        };
        for entry in listing.flatten() {
            // The metadata of the entry itself: a symbolic link is not followed.
            let Ok(child_meta) = entry.metadata() else {
                continue;
            };
            let child = entry.path();
            if !child_meta.is_dir() {
                size.total += child_meta.blocks() * 512;
                continue;
            }
            let other_file_system =
                child_meta.dev() != self.device || self.options.mounts.is_mount_point(&child);
            if other_file_system || self.excluded.contains(&child) {
                continue;
            }
            let child_size = self.directory(&child, &child_meta, depth + 1);
            size.total += child_size.total;
            size.in_rows += child_size.in_rows;
        }
        self.row(dir, depth, size)
    }

    /// Adds a row for `dir` when the bytes that no row below shows are at the
    /// size limit or more.
    fn row(&mut self, dir: &Path, depth: usize, size: Size) -> Size {
        let rest = size.total.saturating_sub(size.in_rows);
        let in_range = (1..=self.options.max_depth).contains(&depth);
        if !in_range || rest < self.options.min_bytes {
            return size;
        }
        self.rows.push(UsageEntry {
            kind: UsageKind::Directory,
            path: Some(dir.to_path_buf()),
            bytes: rest,
        });
        Size {
            total: size.total,
            in_rows: size.total,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    const KIB: u64 = 1024;

    struct Home {
        _dir: TempDir,
        path: PathBuf,
    }

    impl Home {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let path = fs::canonicalize(dir.path()).unwrap();
            Self { _dir: dir, path }
        }

        /// A file with `kib` KiB of data that cannot be compressed away.
        fn file(&self, relative: &str, kib: u64) -> PathBuf {
            let path = self.path.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let data: Vec<u8> = (0..kib * KIB).map(|i| (i * 7 % 251) as u8).collect();
            fs::write(&path, data).unwrap();
            path
        }

        fn options<'a>(&self, mounts: &'a MountTable) -> UsageOptions<'a> {
            UsageOptions {
                home: self.path.clone(),
                mounts,
                excluded: Vec::new(),
                min_bytes: 400 * KIB,
                max_depth: 2,
            }
        }
    }

    fn summary(options: &UsageOptions<'_>) -> Vec<(String, u64)> {
        summarize(options, Vec::new())
            .unwrap()
            .into_iter()
            .map(|row| {
                let path = row.path.unwrap();
                let relative = path.strip_prefix(&options.home).unwrap();
                (relative.display().to_string(), row.bytes)
            })
            .collect()
    }

    fn names(rows: &[(String, u64)]) -> Vec<&str> {
        rows.iter().map(|(name, _)| name.as_str()).collect()
    }

    #[test]
    fn rows_are_large_directories_to_the_depth_limit() {
        let home = Home::new();
        home.file("big/a/b/deep.bin", 600);
        home.file("small/file.bin", 100);
        home.file("loose.bin", 900);
        let mounts = MountTable::default();
        let rows = summary(&home.options(&mounts));
        assert_eq!(names(&rows), ["big/a"], "depth 2 is the deepest row");
        assert!(rows[0].1 >= 600 * KIB, "{rows:?}");

        let mut deeper = home.options(&mounts);
        deeper.max_depth = 3;
        assert_eq!(names(&summary(&deeper)), ["big/a/b"]);

        let mut higher = home.options(&mounts);
        higher.min_bytes = 700 * KIB;
        assert_eq!(summary(&higher), []);
    }

    #[test]
    fn a_directory_row_has_only_the_bytes_that_no_row_below_shows() {
        let home = Home::new();
        home.file("cache/models/one.bin", 800);
        home.file("cache/a/x.bin", 300);
        home.file("cache/b/y.bin", 300);
        home.file("cache/c.bin", 50);
        let mounts = MountTable::default();
        let rows = summary(&home.options(&mounts));
        assert_eq!(names(&rows), ["cache/models", "cache"]);
        let (models, rest) = (rows[0].1, rows[1].1);
        assert!((800 * KIB..900 * KIB).contains(&models), "{rows:?}");
        assert!((650 * KIB..750 * KIB).contains(&rest), "{rows:?}");
    }

    #[test]
    fn mount_points_and_symbolic_links_are_not_entered() {
        let home = Home::new();
        home.file("data/mnt/remote.bin", 900);
        home.file("data/local.bin", 100);
        let outside = Home::new();
        outside.file("big/other.bin", 900);
        symlink(outside.path.join("big"), home.path.join("data/link")).unwrap();
        let mounts = MountTable::from_points([home.path.join("data/mnt")]);
        assert_eq!(summary(&home.options(&mounts)), []);

        let no_mounts = MountTable::default();
        let rows = summary(&home.options(&no_mounts));
        assert_eq!(names(&rows), ["data/mnt"]);
    }

    #[test]
    fn a_mount_point_below_the_depth_limit_is_not_counted() {
        let home = Home::new();
        home.file("data/a/b/c/remote.bin", 900);
        home.file("data/a/local.bin", 100);
        let mounts = MountTable::from_points([home.path.join("data/a/b/c")]);
        assert_eq!(summary(&home.options(&mounts)), []);
    }

    #[test]
    fn roots_and_excluded_directories_are_not_counted() {
        let home = Home::new();
        home.file("tmp/build.bin", 900);
        home.file("src/worktrees/deep/a/b/out.bin", 900);
        home.file("src/worktrees.bin", 100);
        home.file(".local/share/containers/storage/layer.bin", 900);
        let paths = Paths::for_home(&home.path);
        let mut config = Config::default();
        config.roots.push(crate::config::Root {
            path: "~/src/worktrees".into(),
            policy: crate::config::Policy::Worktrees,
            build_output_age_days: None,
        });
        let mounts = MountTable::default();
        let mut options = UsageOptions::new(&paths, &config, &mounts)
            .exclude(home.path.join(".local/share/containers"));
        assert_eq!((options.min_bytes, options.max_depth), (1 << 30, 3));
        options.min_bytes = 400 * KIB;
        options.max_depth = 1;
        assert_eq!(summary(&options), []);
    }

    #[test]
    fn extra_entries_are_sorted_in_and_small_ones_left_out() {
        let home = Home::new();
        home.file("cache/one.bin", 800);
        let mounts = MountTable::default();
        let podman = |kind, bytes| UsageEntry {
            kind,
            path: None,
            bytes,
        };
        let rows = summarize(
            &home.options(&mounts),
            vec![
                podman(UsageKind::PodmanImages, 100 * KIB),
                podman(UsageKind::PodmanVolumes, 5_000 * KIB),
            ],
        )
        .unwrap();
        let kinds: Vec<UsageKind> = rows.iter().map(|row| row.kind).collect();
        assert_eq!(kinds, [UsageKind::PodmanVolumes, UsageKind::Directory]);
    }
}
