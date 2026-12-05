//! The config file `~/.config/harava/config.json`: the schema, the defaults,
//! load and save, and get and set by a dotted key for `harava config`.
//!
//! See docs/config.md for each key. A missing file gives the defaults, also
//! the mode `dry-run`. A key that harava does not know is an error, so that a
//! misspelled keep rule cannot be ignored without a message.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail, ensure};
use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::fsops::write_atomic;
use crate::model::{self, Class, Decision, ItemId, Mode, Reason, ReasonKind};
use crate::paths::Paths;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub mode: Mode,
    pub roots: Vec<Root>,
    pub age_days: AgeLimits,
    /// An unknown item of this size or more is a "large unknown" suggestion.
    pub unknown_size_limit: ByteSize,
    /// `go clean -cache` runs when the Go build cache is larger than this.
    pub go_cache_limit: ByteSize,
    /// The free space target in percent. It changes only what the user sees
    /// (ADR 0003).
    pub target_free_percent: u8,
    /// Glob patterns of paths to keep always, for example `~/tmp/data-*`.
    pub exceptions: Vec<String>,
    /// Container images to keep always: an image name, for example
    /// `fedora:44`, or an image ID. See docs/containers.md.
    pub keep_images: Vec<String>,
    pub standing_rules: Vec<StandingRule>,
    pub volume_classes: VolumeClasses,
    pub gh_accounts: Vec<GhAccount>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::DryRun,
            roots: vec![Root {
                path: "~/tmp".to_owned(),
                policy: Policy::All,
                build_output_age_days: None,
            }],
            age_days: AgeLimits::default(),
            unknown_size_limit: ByteSize(100 << 20),
            go_cache_limit: ByteSize(15 << 30),
            target_free_percent: 15,
            exceptions: Vec::new(),
            keep_images: Vec::new(),
            standing_rules: Vec::new(),
            volume_classes: VolumeClasses::default(),
            gh_accounts: Vec::new(),
        }
    }
}

/// A directory whose top-level items harava examines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Root {
    /// An absolute path, or a path that starts with `~/`.
    pub path: String,
    pub policy: Policy,
    /// Overrides the build output age of the policy.
    #[serde(default)]
    pub build_output_age_days: Option<u32>,
}

impl Root {
    pub fn path(&self, paths: &Paths) -> PathBuf {
        paths.expand(&self.path)
    }

    pub fn build_output_age_days(&self) -> u32 {
        self.build_output_age_days
            .unwrap_or_else(|| self.policy.build_output_age_days())
    }
}

/// What harava does in a root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Policy {
    /// All rules.
    All,
    /// Worktree rules and build output only.
    Worktrees,
    /// Build output only.
    BuildOutput,
    /// No automatic removal, only suggestions.
    SuggestOnly,
}

impl Policy {
    /// The default build output age: 3 days in an `all` root, else 7 days.
    pub fn build_output_age_days(self) -> u32 {
        match self {
            Policy::All => 3,
            Policy::Worktrees | Policy::BuildOutput | Policy::SuggestOnly => 7,
        }
    }
}

/// Age limits in days. The build output age is set for each root (see
/// [`Root::build_output_age_days`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgeLimits {
    /// Names of temporary-file programs.
    pub temporary: u32,
    /// Hugging Face caches and hauler stores.
    pub model_cache: u32,
    /// Package download caches (Cargo registry, npm, pip, uv, Flatpak repo).
    pub package_cache: u32,
    /// Build output and build caches in a container volume.
    pub volume: u32,
    /// An anonymous volume with zero regular files.
    pub empty_volume: u32,
    /// Dangling container images. The age of an image is the ctime of its
    /// directory in the image storage.
    pub image: u32,
    /// Unused container images with a registry digest. An image that was
    /// built here and has a registry name also has such a digest, thus this
    /// limit is longer than `image`.
    pub pullable_image: u32,
    pub container: u32,
    /// Unknown items, used by a standing "remove" rule.
    pub unknown: u32,
    /// The minimum age of a suggestion.
    pub suggestion: u32,
    /// A worktree with no pull request becomes a suggestion after this.
    pub worktree_without_pr: u32,
}

impl Default for AgeLimits {
    fn default() -> Self {
        Self {
            temporary: 1,
            model_cache: 7,
            package_cache: 14,
            volume: 7,
            empty_volume: 1,
            image: 7,
            pullable_image: 14,
            container: 7,
            unknown: 14,
            suggestion: 7,
            worktree_without_pr: 30,
        }
    }
}

impl AgeLimits {
    fn all(&self) -> [(&'static str, u32); 11] {
        [
            ("temporary", self.temporary),
            ("model_cache", self.model_cache),
            ("package_cache", self.package_cache),
            ("volume", self.volume),
            ("empty_volume", self.empty_volume),
            ("image", self.image),
            ("pullable_image", self.pullable_image),
            ("container", self.container),
            ("unknown", self.unknown),
            ("suggestion", self.suggestion),
            ("worktree_without_pr", self.worktree_without_pr),
        ]
    }
}

/// `suggest` or `auto` for each class of container volume. All start at
/// `suggest`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VolumeClasses {
    pub build_output: VolumeMode,
    pub go_cache: VolumeMode,
    pub zig_cache: VolumeMode,
    pub package_cache: VolumeMode,
    pub empty_anonymous: VolumeMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeMode {
    #[default]
    Suggest,
    Auto,
}

/// A decision that a person applied to all similar suggestions: same parent
/// directory, class and reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StandingRule {
    /// The ID of the group that the rule was made from.
    pub id: ItemId,
    pub decision: Decision,
    pub directory: PathBuf,
    pub class: Class,
    pub reason: Reason,
    pub created: Timestamp,
}

impl StandingRule {
    pub fn new(
        decision: Decision,
        directory: PathBuf,
        class: Class,
        reason: Reason,
        created: Timestamp,
    ) -> Self {
        Self {
            id: ItemId::for_group(&directory, class, reason),
            decision,
            directory,
            class,
            reason,
            created,
        }
    }
}

/// The `gh` account for the remotes that match a pattern.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GhAccount {
    /// A glob for the remote without the scheme, for example
    /// `github.com/example-org/*`.
    pub remote: String,
    pub account: String,
}

/// A size in bytes. In the config it is a string with a binary unit, for
/// example `"100M"` or `"15G"`. A number of bytes is also accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteSize(pub u64);

const UNITS: [(char, u32); 4] = [('T', 40), ('G', 30), ('M', 20), ('K', 10)];

impl fmt::Display for ByteSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (unit, shift) in UNITS {
            if self.0 != 0 && self.0.is_multiple_of(1 << shift) {
                return write!(f, "{}{unit}", self.0 >> shift);
            }
        }
        write!(f, "{}", self.0)
    }
}

impl std::str::FromStr for ByteSize {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let error = || format!("{text:?} is not a size, for example 100M or 15G");
        let (digits, shift) = match text.chars().last().map(|c| c.to_ascii_uppercase()) {
            Some(last) if last.is_ascii_alphabetic() => {
                let shift = UNITS
                    .iter()
                    .find(|(unit, _)| *unit == last)
                    .map(|(_, shift)| *shift)
                    .ok_or_else(error)?;
                (&text[..text.len() - 1], shift)
            }
            _ => (text, 0),
        };
        let number: u64 = digits.parse().map_err(|_| error())?;
        number
            .checked_mul(1 << shift)
            .map(ByteSize)
            .ok_or_else(error)
    }
}

impl Serialize for ByteSize {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ByteSize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bytes(u64),
            Text(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Bytes(bytes) => Ok(ByteSize(bytes)),
            Raw::Text(text) => text.parse().map_err(serde::de::Error::custom),
        }
    }
}

impl Config {
    /// Reads the config file. A missing file gives the defaults.
    pub fn load(paths: &Paths) -> anyhow::Result<Self> {
        let path = paths.config_file();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let config: Self = serde_json::from_str(&text)
            .with_context(|| format!("{} is not a valid config", path.display()))?;
        config
            .validate(paths)
            .with_context(|| format!("{} is not a valid config", path.display()))?;
        Ok(config)
    }

    pub fn save(&self, paths: &Paths) -> anyhow::Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        let path = paths.config_file();
        write_atomic(&path, text.as_bytes())
            .with_context(|| format!("cannot write {}", path.display()))
    }

    /// The value of a dotted key such as `age_days.temporary` or
    /// `roots.0.policy`. An empty key gives the whole config.
    pub fn get(&self, key: &str) -> anyhow::Result<Value> {
        let value = serde_json::to_value(self)?;
        lookup(&value, key)
            .cloned()
            .with_context(|| format!("no config key {key:?}"))
    }

    /// A copy of the config with one key changed. The value is read as JSON
    /// when it is valid JSON, else as a string, so that `set mode apply`
    /// and `set roots '[...]'` both work. The result must be a valid config.
    pub fn with_value(&self, key: &str, raw: &str, paths: &Paths) -> anyhow::Result<Self> {
        let mut value = serde_json::to_value(self)?;
        let slot = lookup_mut(&mut value, key).with_context(|| format!("no config key {key:?}"))?;
        *slot = serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()));
        let config: Self = serde_json::from_value(value)
            .with_context(|| format!("{raw:?} is not a valid value for {key}"))?;
        config.validate(paths)?;
        Ok(config)
    }

    pub fn validate(&self, paths: &Paths) -> anyhow::Result<()> {
        ensure!(
            (1..=90).contains(&self.target_free_percent),
            "target_free_percent must be from 1 to 90"
        );
        for (name, days) in self.age_days.all() {
            ensure!(days >= 1, "age_days.{name} must be 1 or more");
        }
        ensure!(
            self.go_cache_limit.0 > 0,
            "go_cache_limit must be more than 0"
        );
        for root in &self.roots {
            validate_root(root, paths)?;
        }
        for pattern in &self.exceptions {
            // A relative pattern never matches, because harava compares
            // absolute paths.
            ensure!(
                pattern.starts_with('/') || pattern.starts_with("~/"),
                "exception {pattern:?} must be absolute or start with ~/"
            );
            globset::Glob::new(pattern)
                .with_context(|| format!("exception {pattern:?} is not a valid glob"))?;
        }
        for value in &self.keep_images {
            ensure!(
                !value.is_empty() && !value.contains(char::is_whitespace),
                "keep_images value {value:?} must be an image name or an image ID, \
                 with no whitespace"
            );
        }
        for account in &self.gh_accounts {
            globset::Glob::new(&account.remote)
                .with_context(|| format!("gh remote {:?} is not a valid glob", account.remote))?;
            ensure!(!account.account.is_empty(), "a gh account name is empty");
        }
        for rule in &self.standing_rules {
            ensure!(
                rule.directory.is_absolute(),
                "standing rule {}: the directory must be absolute",
                rule.id
            );
            ensure!(
                rule.reason.kind() == ReasonKind::Suggestion,
                "standing rule {}: {:?} is not a suggestion reason",
                rule.id,
                rule.reason
            );
            ensure!(
                model::standing_rule_allowed(rule.class),
                "standing rule {}: the class {:?} has no standing rule, because a person \
                 decides about each git repository and each worktree",
                rule.id,
                rule.class
            );
        }
        Ok(())
    }
}

/// Tool storage that only its own tool removes. A root cannot be one of
/// these, be in one, or contain one.
const TOOL_STORAGE: [&str; 3] = [
    "~/.local/share/containers",
    "~/.cache/go-build",
    "~/go/pkg/mod",
];

fn validate_root(root: &Root, paths: &Paths) -> anyhow::Result<()> {
    let path = expanded_root(root, paths)?;
    check_root(&root.path, &path, &resolve_existing(&path), paths)?;
    if let Some(days) = root.build_output_age_days {
        ensure!(
            days >= 1,
            "root {:?}: build_output_age_days must be 1 or more",
            root.path
        );
    }
    Ok(())
}

/// The canonical path of a root, after the checks of the config again.
/// Call it at each run, before the root is used: a symbolic link in the
/// path can change after `config set`, and make the root resolve to a
/// wide directory. `Ok(None)` when the root does not exist. An error tells
/// why the root is refused: skip the root and show the error as a note.
pub fn resolve_root(root: &Root, paths: &Paths) -> anyhow::Result<Option<PathBuf>> {
    let path = expanded_root(root, paths)?;
    let canonical = match fs::canonicalize(&path) {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot resolve the root {:?}", root.path));
        }
    };
    check_root(&root.path, &path, &canonical, paths)?;
    Ok(Some(canonical))
}

/// The root with `~` expanded. It must be absolute and have no `..`
/// component.
fn expanded_root(root: &Root, paths: &Paths) -> anyhow::Result<PathBuf> {
    let path = root.path(paths);
    ensure!(
        path.is_absolute(),
        "root {:?} must be absolute or start with ~/",
        root.path
    );
    ensure!(
        !path.components().any(|c| c == Component::ParentDir),
        "root {:?} has a '..' component",
        root.path
    );
    Ok(path)
}

/// Refuses a root that is `/`, the home directory, a directory above it, a
/// directory in the tool storage, or a directory that contains tool
/// storage. The checks compare the paths as written and the paths with the
/// symbolic links resolved, so that a link cannot hide a wide root.
fn check_root(raw: &str, path: &Path, resolved: &Path, paths: &Paths) -> anyhow::Result<()> {
    let home = paths.home();
    for root in [path, resolved] {
        if [home.to_path_buf(), resolve_existing(home)]
            .iter()
            .any(|home| home.starts_with(root))
        {
            bail!("root {raw:?} is too wide: use a directory below home");
        }
        check_tool_storage(root, raw, paths)?;
    }
    Ok(())
}

/// Refuses a root path that is tool storage, is in it or contains it.
/// Each storage path is compared as the config writes it and with its
/// symbolic links resolved, so that a symbolic link to the home directory
/// does not hide it. `shown` is the root in the message.
pub fn check_tool_storage(path: &Path, shown: &str, paths: &Paths) -> anyhow::Result<()> {
    for storage in TOOL_STORAGE {
        let expanded = paths.expand(storage);
        for form in [resolve_existing(&expanded), expanded] {
            if path.starts_with(&form) {
                bail!("root {shown:?} is in {storage}, which only its own tool cleans");
            }
            if form.starts_with(path) {
                bail!("root {shown:?} contains {storage}, which only its own tool cleans");
            }
        }
    }
    Ok(())
}

/// The path with the symbolic links of its existing part resolved. The
/// part that does not exist yet stays as written. The path must have no
/// `..` component.
fn resolve_existing(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(canonical) = fs::canonicalize(existing) {
            return missing
                .iter()
                .rev()
                .fold(canonical, |resolved, name| resolved.join(name));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn lookup<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    if key.is_empty() {
        return Some(value);
    }
    key.split('.').try_fold(value, |value, part| match value {
        Value::Object(map) => map.get(part),
        Value::Array(items) => items.get(part.parse::<usize>().ok()?),
        _ => None,
    })
}

fn lookup_mut<'a>(value: &'a mut Value, key: &str) -> Option<&'a mut Value> {
    if key.is_empty() {
        return None;
    }
    key.split('.').try_fold(value, |value, part| match value {
        Value::Object(map) => map.get_mut(part),
        Value::Array(items) => items.get_mut(part.parse::<usize>().ok()?),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    fn home() -> (TempDir, Paths) {
        let dir = TempDir::new().unwrap();
        let paths = Paths::for_home(dir.path());
        (dir, paths)
    }

    #[test]
    fn a_missing_file_gives_the_defaults_in_dry_run() {
        let (_dir, paths) = home();
        let config = Config::load(&paths).unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(config.mode, Mode::DryRun);
        assert_eq!(config.roots.len(), 1);
        assert_eq!(config.roots[0].path, "~/tmp");
        assert_eq!(config.roots[0].policy, Policy::All);
        assert_eq!(config.roots[0].build_output_age_days(), 3);
        assert_eq!(config.unknown_size_limit, ByteSize(100 << 20));
        assert_eq!(config.go_cache_limit, ByteSize(15 << 30));
    }

    #[test]
    fn a_file_with_some_keys_keeps_the_other_defaults() {
        let (_dir, paths) = home();
        fs::create_dir_all(paths.config_dir()).unwrap();
        fs::write(
            paths.config_file(),
            r#"{"mode": "apply", "age_days": {"temporary": 2}, "go_cache_limit": "20G"}"#,
        )
        .unwrap();
        let config = Config::load(&paths).unwrap();
        assert_eq!(config.mode, Mode::Apply);
        assert_eq!(config.age_days.temporary, 2);
        assert_eq!(config.age_days.unknown, 14);
        assert_eq!(config.go_cache_limit, ByteSize(20 << 30));
        assert_eq!(config.roots, Config::default().roots);
    }

    #[test]
    fn an_unknown_key_is_an_error() {
        let (_dir, paths) = home();
        fs::create_dir_all(paths.config_dir()).unwrap();
        fs::write(paths.config_file(), r#"{"exceptoins": ["~/tmp/keep"]}"#).unwrap();
        let error = Config::load(&paths).unwrap_err();
        assert!(format!("{error:#}").contains("exceptoins"), "{error:#}");
    }

    #[test]
    fn save_and_load_give_the_same_config() {
        let (_dir, paths) = home();
        let mut config = Config::default();
        config.standing_rules.push(StandingRule::new(
            Decision::Keep,
            paths.home().join("tmp"),
            Class::Unknown,
            Reason::SmallUnknown,
            "2026-11-26T08:00:00Z".parse().unwrap(),
        ));
        config.save(&paths).unwrap();
        assert_eq!(Config::load(&paths).unwrap(), config);
    }

    #[test]
    fn a_standing_rule_for_git_repositories_or_worktrees_is_refused() {
        let (_dir, paths) = home();
        for (class, reason) in [
            (Class::GitRepository, Reason::NoRemote),
            (Class::Worktree, Reason::NoPullRequest),
        ] {
            let mut config = Config::default();
            config.standing_rules.push(StandingRule::new(
                Decision::Remove,
                paths.home().join("tmp"),
                class,
                reason,
                "2026-11-26T08:00:00Z".parse().unwrap(),
            ));
            let error = config.validate(&paths).unwrap_err();
            assert!(
                error.to_string().contains("has no standing rule"),
                "{error}"
            );
        }
    }

    #[test]
    fn get_reads_a_dotted_key() {
        let config = Config::default();
        assert_eq!(config.get("mode").unwrap(), "dry-run");
        assert_eq!(config.get("age_days.temporary").unwrap(), 1);
        assert_eq!(config.get("roots.0.policy").unwrap(), "all");
        assert_eq!(config.get("go_cache_limit").unwrap(), "15G");
        assert!(config.get("roots.5.policy").is_err());
        assert!(config.get("no_such_key").is_err());
    }

    #[test]
    fn set_changes_one_key_and_checks_the_result() {
        let (_dir, paths) = home();
        let config = Config::default();
        let changed = config.with_value("mode", "apply", &paths).unwrap();
        assert_eq!(changed.mode, Mode::Apply);
        let changed = changed
            .with_value("roots.0.build_output_age_days", "5", &paths)
            .unwrap();
        assert_eq!(changed.roots[0].build_output_age_days(), 5);
        let changed = changed
            .with_value("exceptions", r#"["~/tmp/data-*"]"#, &paths)
            .unwrap();
        assert_eq!(changed.exceptions, vec!["~/tmp/data-*"]);
        assert!(config.with_value("mode", "sometimes", &paths).is_err());
        assert!(
            config
                .with_value("target_free_percent", "0", &paths)
                .is_err()
        );
        assert!(
            config
                .with_value("age_days.temporary", "0", &paths)
                .is_err()
        );
        // With a limit of 0, harava cleans the Go build cache at each run.
        assert!(config.with_value("go_cache_limit", "0G", &paths).is_err());
        assert!(config.with_value("no_such_key", "1", &paths).is_err());
        assert!(
            config
                .with_value("exceptions", r#"["[a"]"#, &paths)
                .is_err()
        );
    }

    #[test]
    fn wide_roots_and_tool_storage_are_refused() {
        let (_dir, paths) = home();
        let config = Config::default();
        for path in [
            "~",
            "/",
            "tmp",
            "~/.local/share/containers/storage",
            "~/.cache/go-build",
            "~/.cache",
            "~/.local",
            "~/go",
        ] {
            let roots = format!(r#"[{{"path": "{path}", "policy": "suggest-only"}}]"#);
            assert!(
                config.with_value("roots", &roots, &paths).is_err(),
                "{path} must be refused"
            );
        }
        let roots = r#"[{"path": "~/build", "policy": "build-output"}]"#;
        let changed = config.with_value("roots", roots, &paths).unwrap();
        assert_eq!(changed.roots[0].build_output_age_days(), 7);
        let error = config
            .with_value(
                "roots",
                r#"[{"path": "~/.cache", "policy": "all"}]"#,
                &paths,
            )
            .unwrap_err();
        assert!(error.to_string().contains("contains ~/.cache/go-build"));
    }

    #[test]
    fn tool_storage_is_found_through_a_symbolic_link() {
        let dir = TempDir::new().unwrap();
        let real = dir.path().join("real-home");
        fs::create_dir_all(real.join(".cache/go-build")).unwrap();
        std::os::unix::fs::symlink(&real, dir.path().join("home")).unwrap();
        let paths = Paths::for_home(&dir.path().join("home"));
        let error = check_tool_storage(&real.join(".cache"), "x", &paths).unwrap_err();
        assert!(error.to_string().contains("contains"), "{error}");
        check_tool_storage(&real.join("tmp"), "x", &paths).unwrap();
    }

    fn with_root(config: &Config, path: &str, paths: &Paths) -> anyhow::Result<Config> {
        let roots = serde_json::json!([{"path": path, "policy": "all"}]).to_string();
        config.with_value("roots", &roots, paths)
    }

    #[test]
    fn roots_with_parent_components_or_links_to_wide_places_are_refused() {
        let (_dir, paths) = home();
        let home = paths.home().to_path_buf();
        fs::create_dir_all(home.join("tmp/sub")).unwrap();
        fs::create_dir_all(home.join("data/build")).unwrap();
        symlink(&home, home.join("homelink")).unwrap();
        symlink("/", home.join("rootlink")).unwrap();
        symlink(home.join("tmp"), home.join("tmp/sub/up")).unwrap();
        symlink(home.join("data/build"), home.join("buildlink")).unwrap();
        let config = Config::default();
        let parent = home.parent().unwrap().display().to_string();
        let refused = [
            "~/..",
            "~/tmp/..",
            "~/tmp/../..",
            "~/tmp/sub/../../data",
            "~/homelink",
            "~/homelink/",
            "~/rootlink",
            parent.as_str(),
        ];
        for path in refused {
            let error = with_root(&config, path, &paths).expect_err(path);
            assert!(error.to_string().contains("root"), "{path}: {error:#}");
        }
        let error = config
            .with_value("roots.0.path", "~/../..", &paths)
            .unwrap_err();
        assert!(error.to_string().contains("'..'"), "{error:#}");
        for path in [
            "~/tmp",
            "~/buildlink",
            "~/tmp/sub/up",
            "~/not-made-yet/below",
        ] {
            with_root(&config, path, &paths).expect(path);
        }
    }

    #[test]
    fn roots_that_contain_tool_storage_are_refused() {
        let (_dir, paths) = home();
        let home = paths.home().to_path_buf();
        // The Podman storage is a link to another directory.
        fs::create_dir_all(home.join("disk/containers")).unwrap();
        fs::create_dir_all(home.join(".local/share")).unwrap();
        symlink(
            home.join("disk/containers"),
            home.join(".local/share/containers"),
        )
        .unwrap();
        fs::create_dir_all(home.join(".cache/go-build")).unwrap();
        fs::create_dir_all(home.join("go/pkg/mod")).unwrap();
        symlink(home.join(".cache"), home.join("cachelink")).unwrap();
        let config = Config::default();
        for path in [
            "~/.local",
            "~/.local/share",
            "~/.cache",
            "~/cachelink",
            "~/go",
            "~/go/pkg",
            "~/disk",
            "~/disk/containers/storage",
        ] {
            let error = with_root(&config, path, &paths).expect_err(path);
            assert!(
                error.to_string().contains("only its own tool"),
                "{path}: {error:#}"
            );
        }
        for path in ["~/.cache/other", "~/go/src", "~/.local/share/other"] {
            with_root(&config, path, &paths).expect(path);
        }
    }

    #[test]
    fn a_root_is_checked_again_when_it_is_resolved_at_run_time() {
        let (_dir, paths) = home();
        let home = fs::canonicalize(paths.home()).unwrap();
        let root = Root {
            path: "~/tmp".to_owned(),
            policy: Policy::All,
            build_output_age_days: None,
        };
        assert_eq!(resolve_root(&root, &paths).unwrap(), None);
        fs::create_dir(home.join("tmp")).unwrap();
        assert_eq!(resolve_root(&root, &paths).unwrap(), Some(home.join("tmp")));
        // After the config check, the root becomes a link to the home
        // directory.
        fs::remove_dir(home.join("tmp")).unwrap();
        symlink(&home, home.join("tmp")).unwrap();
        let error = resolve_root(&root, &paths).unwrap_err();
        assert!(error.to_string().contains("too wide"), "{error:#}");
    }

    #[test]
    fn exceptions_must_be_absolute_or_start_with_home() {
        let (_dir, paths) = home();
        let config = Config::default();
        for pattern in ["tmp/data-*", "**/data", "~data", "./keep"] {
            let value = serde_json::json!([pattern]).to_string();
            let error = config
                .with_value("exceptions", &value, &paths)
                .expect_err(pattern);
            assert!(error.to_string().contains("exception"), "{error:#}");
        }
        let value = r#"["~/tmp/data-*", "/srv/keep/**"]"#;
        config.with_value("exceptions", value, &paths).unwrap();
    }

    #[test]
    fn kept_images_are_set_like_exceptions_and_need_a_value_with_no_whitespace() {
        let (_dir, paths) = home();
        let config = Config::default();
        assert!(config.keep_images.is_empty());
        let value = r#"["fedora:44", "sha256:0123456789ab"]"#;
        let changed = config.with_value("keep_images", value, &paths).unwrap();
        assert_eq!(changed.keep_images, ["fedora:44", "sha256:0123456789ab"]);
        assert_eq!(
            changed.get("keep_images").unwrap(),
            serde_json::json!(["fedora:44", "sha256:0123456789ab"])
        );
        for bad in ["", " fedora:44", "fedora: 44", "fedora:44\n", "fedora\t44"] {
            let value = format!(r#"["{bad}"]"#);
            let error = config
                .with_value("keep_images", &value, &paths)
                .expect_err(bad);
            assert!(error.to_string().contains("keep_images"), "{error:#}");
        }
    }

    #[test]
    fn byte_size_reads_units_and_writes_the_largest_exact_unit() {
        assert_eq!("100M".parse::<ByteSize>().unwrap(), ByteSize(100 << 20));
        assert_eq!("15g".parse::<ByteSize>().unwrap(), ByteSize(15 << 30));
        assert_eq!("512".parse::<ByteSize>().unwrap(), ByteSize(512));
        assert!("15X".parse::<ByteSize>().is_err());
        assert!("G".parse::<ByteSize>().is_err());
        assert!("99999999999T".parse::<ByteSize>().is_err());
        assert_eq!(ByteSize(1536 << 20).to_string(), "1536M");
        assert_eq!(ByteSize(0).to_string(), "0");
        assert_eq!(ByteSize(1000).to_string(), "1000");
        let parsed: ByteSize = serde_json::from_str("1048576").unwrap();
        assert_eq!(parsed.to_string(), "1M");
    }
}
