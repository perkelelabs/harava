//! Locations of the config file and the state files.
//!
//! The values come from `HOME`, `XDG_CONFIG_HOME` and `XDG_STATE_HOME`, or
//! from `HARAVA_CONFIG_DIR` and `HARAVA_STATE_DIR`, which a trial run uses
//! to keep the real config and state files as they are. Tests make a
//! `Paths` for a temporary home directory with [`Paths::for_home`].

use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    home: PathBuf,
    config_dir: PathBuf,
    state_dir: PathBuf,
}

impl Paths {
    /// Reads `HOME`, `XDG_CONFIG_HOME`, `XDG_STATE_HOME`,
    /// `HARAVA_CONFIG_DIR` and `HARAVA_STATE_DIR` of the process.
    pub fn from_env() -> anyhow::Result<Self> {
        let home = std::env::var_os("HOME").context("HOME is not set")?;
        let var = |name| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self::new(
            PathBuf::from(home),
            var("XDG_CONFIG_HOME"),
            var("XDG_STATE_HOME"),
        )?
        .with_dirs(var("HARAVA_CONFIG_DIR"), var("HARAVA_STATE_DIR"))
    }

    /// Uses these directories for the config file and for the state files,
    /// in place of the XDG locations (`HARAVA_CONFIG_DIR` and
    /// `HARAVA_STATE_DIR`). Only the files of harava move: the commands that
    /// harava starts get the environment of harava as it is. A relative
    /// path is refused, because a trial run must never fall back to the
    /// real files.
    pub fn with_dirs(
        mut self,
        config_dir: Option<PathBuf>,
        state_dir: Option<PathBuf>,
    ) -> anyhow::Result<Self> {
        for (name, dir, slot) in [
            ("HARAVA_CONFIG_DIR", config_dir, &mut self.config_dir),
            ("HARAVA_STATE_DIR", state_dir, &mut self.state_dir),
        ] {
            if let Some(dir) = dir {
                ensure!(
                    dir.is_absolute(),
                    "{name} is not an absolute path: {}",
                    dir.display()
                );
                *slot = dir;
            }
        }
        Ok(self)
    }

    /// An XDG value that is empty or relative is ignored, as the XDG Base
    /// Directory specification tells.
    pub fn new(
        home: PathBuf,
        xdg_config_home: Option<PathBuf>,
        xdg_state_home: Option<PathBuf>,
    ) -> anyhow::Result<Self> {
        if !home.is_absolute() {
            bail!("HOME is not an absolute path: {}", home.display());
        }
        let base = |xdg: Option<PathBuf>, default: &str| {
            xdg.filter(|dir| dir.is_absolute())
                .unwrap_or_else(|| home.join(default))
        };
        Ok(Self {
            config_dir: base(xdg_config_home, ".config").join("harava"),
            state_dir: base(xdg_state_home, ".local/state").join("harava"),
            home,
        })
    }

    /// The default locations below `home`.
    pub fn for_home(home: &Path) -> Self {
        Self::new(home.to_path_buf(), None, None).expect("home is absolute")
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// `config.json`: the config of the user.
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }

    /// `suggestions.json`: the suggestions of the last scan.
    pub fn suggestions_file(&self) -> PathBuf {
        self.state_dir.join("suggestions.json")
    }

    /// `history.jsonl`: one line for each removal.
    pub fn history_file(&self) -> PathBuf {
        self.state_dir.join("history.jsonl")
    }

    /// `pending.json`: the plan of the last dry run.
    pub fn pending_file(&self) -> PathBuf {
        self.state_dir.join("pending.json")
    }

    /// `keep.json`: keep decisions from the menu, with their end dates.
    pub fn keep_file(&self) -> PathBuf {
        self.state_dir.join("keep.json")
    }

    /// `usage.json`: the usage summary of the last scan.
    pub fn usage_file(&self) -> PathBuf {
        self.state_dir.join("usage.json")
    }

    /// `pause`: the end time of a pause.
    pub fn pause_file(&self) -> PathBuf {
        self.state_dir.join("pause")
    }

    /// `lock`: stops two runs at the same time.
    pub fn lock_file(&self) -> PathBuf {
        self.state_dir.join("lock")
    }

    /// Replaces a leading `~` with the home directory.
    pub fn expand(&self, path: &str) -> PathBuf {
        match path.strip_prefix('~') {
            Some("") => self.home.clone(),
            Some(rest) if rest.starts_with('/') => self.home.join(&rest[1..]),
            _ => PathBuf::from(path),
        }
    }

    /// The path with `~` for the home directory, for the output.
    pub fn display(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_locations_are_below_home() {
        let paths = Paths::for_home(Path::new("/home/user"));
        assert_eq!(
            paths.config_file(),
            Path::new("/home/user/.config/harava/config.json")
        );
        assert_eq!(
            paths.lock_file(),
            Path::new("/home/user/.local/state/harava/lock")
        );
    }

    #[test]
    fn absolute_xdg_values_are_used_and_relative_values_ignored() {
        let paths = Paths::new(
            PathBuf::from("/home/user"),
            Some(PathBuf::from("/xdg/config")),
            Some(PathBuf::from("relative/state")),
        )
        .unwrap();
        assert_eq!(paths.config_dir(), Path::new("/xdg/config/harava"));
        assert_eq!(
            paths.state_dir(),
            Path::new("/home/user/.local/state/harava")
        );
    }

    #[test]
    fn the_harava_directories_replace_the_xdg_locations() {
        let paths = Paths::new(
            PathBuf::from("/home/user"),
            Some(PathBuf::from("/xdg/config")),
            None,
        )
        .unwrap()
        .with_dirs(Some(PathBuf::from("/trial/config")), None)
        .unwrap();
        assert_eq!(paths.config_file(), Path::new("/trial/config/config.json"));
        assert_eq!(
            paths.state_dir(),
            Path::new("/home/user/.local/state/harava")
        );
        let paths = paths
            .with_dirs(None, Some(PathBuf::from("/trial/state")))
            .unwrap();
        assert_eq!(paths.lock_file(), Path::new("/trial/state/lock"));
        assert_eq!(paths.home(), Path::new("/home/user"));
        let error = Paths::for_home(Path::new("/home/user"))
            .with_dirs(None, Some(PathBuf::from("trial/state")))
            .unwrap_err();
        assert!(error.to_string().contains("HARAVA_STATE_DIR"), "{error}");
    }

    #[test]
    fn relative_home_is_refused() {
        assert!(Paths::new(PathBuf::from("home"), None, None).is_err());
    }

    #[test]
    fn tilde_expands_only_at_the_start() {
        let paths = Paths::for_home(Path::new("/home/user"));
        assert_eq!(paths.expand("~"), Path::new("/home/user"));
        assert_eq!(paths.expand("~/tmp"), Path::new("/home/user/tmp"));
        assert_eq!(paths.expand("~other/tmp"), Path::new("~other/tmp"));
        assert_eq!(paths.expand("/srv/~/x"), Path::new("/srv/~/x"));
        assert_eq!(paths.display(Path::new("/home/user/tmp/a")), "~/tmp/a");
        assert_eq!(paths.display(Path::new("/home/user")), "~");
        assert_eq!(paths.display(Path::new("/srv/a")), "/srv/a");
    }
}
