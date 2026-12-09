//! The signature table: content that proves that a directory is build
//! output, a build cache, a package download cache or a model download
//! cache (ADR 0002). The classifier uses it for the directories
//! below a root. The podman module uses it for volumes.
//!
//! A name alone is never a signature. A signature proves only the directory
//! that has it, never its parent. A directory that is a git repository, or
//! that has a git repository directly in it, never has a signature, so that
//! a tag in a source directory cannot remove the source. The classifier
//! also looks for repositories at lower levels (docs/rules.md).

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::git;
use crate::config::{AgeLimits, VolumeClasses, VolumeMode};
use crate::fsops::{DirVisit, Entry, EntryKind, read_head};
use crate::model::{Class, Proof, Reason};

/// The header of a valid `CACHEDIR.TAG` file.
pub const CACHEDIR_TAG_HEADER: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

const GO_CACHE_README: &str = "cached build artifacts from the Go build command";
const HAULER_API_VERSION: &str = "apiVersion: content.hauler.cattle.io";

/// The names that a Python venv can have. Another name makes the venv an
/// in-place venv, which is a suggestion.
const VENV_LAYOUT: &[&str] = &[
    "pyvenv.cfg",
    "bin",
    "Scripts",
    "lib",
    "Lib",
    "lib64",
    "include",
    "Include",
    "share",
    "etc",
    ".gitignore",
    ".lock",
    "CACHEDIR.TAG",
    "selfcheck.json",
];
const ZIG_LAYOUT: &[&str] = &["o", "h", "z", "tmp"];
const CARGO_REGISTRY_LAYOUT: &[&str] = &["index", "cache", "src", "CACHEDIR.TAG", ".package-cache"];
const CARGO_GIT_LAYOUT: &[&str] = &["db", "checkouts", "CACHEDIR.TAG"];
const PIP_LAYOUT: &[&str] = &["http", "http-v2", "wheels", "selfcheck", "selfcheck.json"];
const UV_BUCKETS: &[&str] = &[
    "archive",
    "builds",
    "built-wheels",
    "environments",
    "flat-index",
    "git",
    "interpreter",
    "python",
    "sdists",
    "simple",
    "wheels",
];
/// A Flatpak installation. `overrides` is not in the list, because it has
/// settings of the user.
const FLATPAK_LAYOUT: &[&str] = &[
    "repo",
    "app",
    "runtime",
    "exports",
    "appstream",
    "db",
    ".changed",
    ".removed",
];

/// The age limit that applies to a signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgeClass {
    /// Build output and build caches: the build output age of the root, or
    /// `age_days.volume` for a volume.
    BuildOutput,
    /// Package download caches: `age_days.package_cache`.
    PackageCache,
    /// Model download caches: `age_days.model_cache`.
    ModelCache,
}

/// A proof that a directory can be removed when it is old enough.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub class: Class,
    pub reason: Reason,
    pub age: AgeClass,
    /// What was found, for the `evidence` of the plan entry.
    pub evidence: String,
}

impl Signature {
    fn new(reason: Reason, age: AgeClass, evidence: String) -> Self {
        let class = match age {
            AgeClass::BuildOutput | AgeClass::PackageCache => Class::BuildOutput,
            AgeClass::ModelCache => Class::ModelCache,
        };
        Self {
            class,
            reason,
            age,
            evidence,
        }
    }

    pub fn proof(&self) -> Proof {
        Proof::new(self.reason, self.evidence.clone()).expect("a signature reason is a proof")
    }

    /// The age limit in days. `build_output_days` is the build output age of
    /// the root, or `ages.volume` for a volume.
    pub fn age_limit_days(&self, ages: &AgeLimits, build_output_days: u32) -> u32 {
        match self.age {
            AgeClass::BuildOutput => build_output_days,
            AgeClass::PackageCache => ages.package_cache,
            AgeClass::ModelCache => ages.model_cache,
        }
    }

    /// The setting of the volume class of this signature. A model cache has
    /// no volume class: it is always a suggestion in a volume.
    pub fn volume_mode(&self, classes: &VolumeClasses) -> VolumeMode {
        match self.reason {
            Reason::GoBuildCache => classes.go_cache,
            Reason::ZigCache => classes.zig_cache,
            Reason::PackageCache => classes.package_cache,
            _ if self.age == AgeClass::BuildOutput => classes.build_output,
            _ => VolumeMode::Suggest,
        }
    }
}

/// The result of the signature table for one directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirMatch {
    /// The content is proven: automatic removal when old enough.
    Signature(Signature),
    /// The directory looks like build output but has no proof: a suggestion
    /// with this class and reason (an in-place venv, CMake output).
    Hint { class: Class, reason: Reason },
}

/// Applies the signature table to a directory that the walk visited. It
/// reads only small file heads with `fsops::read_head`, which refuses
/// symbolic links.
pub fn match_dir(dir: &DirVisit<'_>) -> Option<DirMatch> {
    if git::is_repository(dir) {
        return None;
    }
    let found = node_modules(dir)
        .or_else(|| python_venv(dir))
        .or_else(|| cargo_target(dir).map(DirMatch::Signature))
        .or_else(|| go_build_cache(dir).map(DirMatch::Signature))
        .or_else(|| zig_cache(dir).map(DirMatch::Signature))
        .or_else(|| package_cache(dir).map(DirMatch::Signature))
        .or_else(|| hugging_face_cache(dir).map(DirMatch::Signature))
        .or_else(|| hauler_store(dir).map(DirMatch::Signature))
        .or_else(|| cachedir_tag(dir).map(DirMatch::Signature));
    if matches!(found, Some(DirMatch::Signature(_))) && has_repository_child(dir) {
        return None;
    }
    found.or_else(|| {
        has_file(dir, "CMakeCache.txt").then_some(DirMatch::Hint {
            class: Class::BuildOutput,
            reason: Reason::NoSignature,
        })
    })
}

/// Applies the signature table to the directory at `path`, for example the
/// data directory of a volume. A path that is not a directory, also a
/// symbolic link to a directory, has no match.
pub fn match_path(path: &Path) -> io::Result<Option<DirMatch>> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Ok(None);
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let kind = if file_type.is_symlink() {
            EntryKind::Symlink
        } else if file_type.is_dir() {
            EntryKind::Dir
        } else if file_type.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        entries.push(Entry {
            name: entry.file_name(),
            kind,
        });
    }
    Ok(match_dir(&DirVisit {
        path,
        device: meta.dev(),
        inode: meta.ino(),
        depth: 0,
        entries: &entries,
    }))
}

/// True when a subdirectory is a git repository. The check reads only the
/// metadata of a few names in each subdirectory.
fn has_repository_child(dir: &DirVisit<'_>) -> bool {
    dir.entries
        .iter()
        .filter(|e| e.kind == EntryKind::Dir)
        .any(|e| git::is_repository_path(&dir.path.join(&e.name)))
}

fn has_file(dir: &DirVisit<'_>, name: &str) -> bool {
    dir.has(name, EntryKind::File)
}

fn has_dir(dir: &DirVisit<'_>, name: &str) -> bool {
    dir.has(name, EntryKind::Dir)
}

/// True when each entry has a name from `allowed`.
fn only(dir: &DirVisit<'_>, allowed: &[&str]) -> bool {
    dir.entries
        .iter()
        .all(|e| allowed.iter().any(|name| e.name == *name))
}

fn dir_name<'a>(dir: &DirVisit<'a>) -> &'a str {
    dir.path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
}

fn head_text(path: &Path, limit: usize) -> Option<String> {
    let head = read_head(path, limit).ok()?;
    Some(String::from_utf8_lossy(&head).into_owned())
}

fn shown(path: &Path) -> String {
    path.display().to_string()
}

fn node_modules(dir: &DirVisit<'_>) -> Option<DirMatch> {
    if dir_name(dir) != "node_modules" {
        return None;
    }
    let marker = [".package-lock.json", ".modules.yaml", ".yarn-integrity"]
        .into_iter()
        .find(|name| has_file(dir, name))?;
    Some(DirMatch::Signature(Signature::new(
        Reason::NodeModules,
        AgeClass::BuildOutput,
        shown(&dir.path.join(marker)),
    )))
}

fn python_venv(dir: &DirVisit<'_>) -> Option<DirMatch> {
    let layout = has_file(dir, "pyvenv.cfg")
        && (has_dir(dir, "bin") || has_dir(dir, "Scripts"))
        && (has_dir(dir, "lib") || has_dir(dir, "Lib"));
    if !layout {
        return None;
    }
    let config = dir.path.join("pyvenv.cfg");
    let text = head_text(&config, 4096)?;
    let has_home = text
        .lines()
        .any(|line| line.trim_start().starts_with("home") && line.contains('='));
    if !has_home {
        return None;
    }
    if !only(dir, VENV_LAYOUT) {
        return Some(DirMatch::Hint {
            class: Class::BuildOutput,
            reason: Reason::InPlaceVenv,
        });
    }
    Some(DirMatch::Signature(Signature::new(
        Reason::PythonVenv,
        AgeClass::BuildOutput,
        shown(&config),
    )))
}

fn cargo_target(dir: &DirVisit<'_>) -> Option<Signature> {
    let source = has_file(dir, "Cargo.toml") || has_dir(dir, "src");
    if source || !has_file(dir, ".rustc_info.json") {
        return None;
    }
    let profile = ["debug", "release"]
        .into_iter()
        .find(|name| has_dir(dir, name))?;
    Some(Signature::new(
        Reason::CargoTarget,
        AgeClass::BuildOutput,
        format!(
            "{} and {profile}/",
            shown(&dir.path.join(".rustc_info.json"))
        ),
    ))
}

fn go_build_cache(dir: &DirVisit<'_>) -> Option<Signature> {
    if !has_file(dir, "README") {
        return None;
    }
    let readme = dir.path.join("README");
    head_text(&readme, 4096)?
        .contains(GO_CACHE_README)
        .then(|| Signature::new(Reason::GoBuildCache, AgeClass::BuildOutput, shown(&readme)))
}

fn zig_cache(dir: &DirVisit<'_>) -> Option<Signature> {
    let layout = dir.entries.iter().all(|e| e.kind == EntryKind::Dir)
        && only(dir, ZIG_LAYOUT)
        && has_dir(dir, "o")
        && (has_dir(dir, "h") || has_dir(dir, "z"));
    (layout && has_zig_outputs(&dir.path.join("o"))).then(|| {
        Signature::new(
            Reason::ZigCache,
            AgeClass::BuildOutput,
            format!("{} has only o/, h/, z/ and tmp/", shown(dir.path)),
        )
    })
}

/// True when `o/` has outputs, and each entry is a directory with the
/// 32-character hash name that Zig gives (hex, or URL-safe base64 in older
/// versions).
fn has_zig_outputs(outputs: &Path) -> bool {
    children_all(outputs, |name| {
        name.len() == 32
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

fn package_cache(dir: &DirVisit<'_>) -> Option<Signature> {
    let evidence = cargo_registry(dir)
        .or_else(|| cargo_git(dir))
        .or_else(|| npm_cacache(dir))
        .or_else(|| pip_cache(dir))
        .or_else(|| uv_cache(dir))
        .or_else(|| flatpak(dir))?;
    Some(Signature::new(
        Reason::PackageCache,
        AgeClass::PackageCache,
        evidence,
    ))
}

/// A Cargo registry (`$CARGO_HOME/registry`): `index/` with registry
/// directories such as `index.crates.io-6f17d22bba15001f`.
fn cargo_registry(dir: &DirVisit<'_>) -> Option<String> {
    let layout = only(dir, CARGO_REGISTRY_LAYOUT)
        && has_dir(dir, "index")
        && (has_dir(dir, "cache") || has_dir(dir, "src"));
    let index = dir.path.join("index");
    (layout && children_have_hash_names(&index))
        .then(|| format!("Cargo registry index {}", shown(&index)))
}

/// Cargo git sources (`$CARGO_HOME/git`): `db/` with directories such as
/// `serde-4f6c7e1b2c3d4e5f`.
fn cargo_git(dir: &DirVisit<'_>) -> Option<String> {
    let db = dir.path.join("db");
    (only(dir, CARGO_GIT_LAYOUT) && has_dir(dir, "db") && children_have_hash_names(&db))
        .then(|| format!("Cargo git database {}", shown(&db)))
}

/// True when the directory has subdirectories, and each entry is a
/// directory with a name that ends in `-` and 16 hex characters.
fn children_have_hash_names(path: &Path) -> bool {
    children_all(path, has_hash_suffix)
}

/// True when the directory has subdirectories, and each entry is a
/// directory whose name gives `true`.
fn children_all(path: &Path, name_ok: impl Fn(&str) -> bool) -> bool {
    let Ok(listing) = fs::read_dir(path) else {
        return false;
    };
    let mut count = 0;
    for entry in listing {
        let Ok(entry) = entry else {
            return false;
        };
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        let name = entry.file_name();
        if !is_dir || !name.to_str().is_some_and(&name_ok) {
            return false;
        }
        count += 1;
    }
    count > 0
}

fn has_hash_suffix(name: &str) -> bool {
    name.rsplit_once('-').is_some_and(|(stem, hash)| {
        !stem.is_empty()
            && hash.len() == 16
            && hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn npm_cacache(dir: &DirVisit<'_>) -> Option<String> {
    (dir_name(dir) == "_cacache" && has_dir(dir, "index-v5") && has_dir(dir, "content-v2"))
        .then(|| format!("npm cache {}", shown(dir.path)))
}

fn pip_cache(dir: &DirVisit<'_>) -> Option<String> {
    let http = if has_dir(dir, "http-v2") {
        "http-v2"
    } else if has_dir(dir, "http") && (has_dir(dir, "wheels") || has_dir(dir, "selfcheck")) {
        "http"
    } else {
        return None;
    };
    // The HTTP cache of pip puts each response below directories named by
    // the first hex characters of its hash, for example `http-v2/a/b/c/d/e`.
    let hashed = children_all(&dir.path.join(http), |name| {
        name.len() == 1 && name.bytes().all(|b| b.is_ascii_hexdigit())
    });
    (only(dir, PIP_LAYOUT) && hashed).then(|| format!("pip cache {}", shown(dir.path)))
}

fn uv_cache(dir: &DirVisit<'_>) -> Option<String> {
    let bucket = dir
        .entries
        .iter()
        .any(|e| e.kind == EntryKind::Dir && e.name.to_str().is_some_and(is_uv_bucket));
    (bucket && cachedir_tag(dir).is_some()).then(|| format!("uv cache {}", shown(dir.path)))
}

fn is_uv_bucket(name: &str) -> bool {
    name.rsplit_once("-v").is_some_and(|(stem, version)| {
        UV_BUCKETS.contains(&stem)
            && !version.is_empty()
            && version.bytes().all(|b| b.is_ascii_digit())
    })
}

/// A Flatpak installation: `repo/` is an OSTree repository, with `objects/`
/// and a `config` that has `repo_version=`. A bare git repository also has
/// `objects/` and `config`, but its `config` has no `repo_version`, and it
/// has `HEAD`.
fn flatpak(dir: &DirVisit<'_>) -> Option<String> {
    if !(has_dir(dir, "repo") && only(dir, FLATPAK_LAYOUT)) {
        return None;
    }
    let repo = dir.path.join("repo");
    let objects = fs::symlink_metadata(repo.join("objects")).is_ok_and(|m| m.is_dir());
    let head = fs::symlink_metadata(repo.join("HEAD")).is_ok();
    let ostree = head_text(&repo.join("config"), 4096).is_some_and(|text| {
        text.lines()
            .any(|line| line.trim_start().starts_with("repo_version="))
    });
    (objects && ostree && !head)
        .then(|| format!("Flatpak repository {}", shown(&repo.join("objects"))))
}

fn hugging_face_cache(dir: &DirVisit<'_>) -> Option<Signature> {
    let name = dir_name(dir);
    (name.len() > "models--".len() && name.starts_with("models--") && has_dir(dir, "snapshots"))
        .then(|| {
            Signature::new(
                Reason::HuggingFaceCache,
                AgeClass::ModelCache,
                shown(&dir.path.join("snapshots")),
            )
        })
}

/// A hauler store (an OCI layout) next to a hauler manifest that can fill it
/// again. The store is proven, never the directory of the manifest.
fn hauler_store(dir: &DirVisit<'_>) -> Option<Signature> {
    let layout =
        has_file(dir, "oci-layout") && has_file(dir, "index.json") && has_dir(dir, "blobs");
    if !layout {
        return None;
    }
    let manifest = hauler_manifest_next_to(dir.path)?;
    Some(Signature::new(
        Reason::HaulerStore,
        AgeClass::ModelCache,
        format!("{} with manifest {}", shown(dir.path), shown(&manifest)),
    ))
}

fn hauler_manifest_next_to(store: &Path) -> Option<PathBuf> {
    let parent = store.parent()?;
    fs::read_dir(parent)
        .ok()?
        .filter_map(Result::ok)
        .take(1000)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext == "yaml" || ext == "yml")
        })
        .find(|path| {
            head_text(path, 64 * 1024).is_some_and(|text| text.contains(HAULER_API_VERSION))
        })
}

fn cachedir_tag(dir: &DirVisit<'_>) -> Option<Signature> {
    if !has_file(dir, "CACHEDIR.TAG") {
        return None;
    }
    let tag = dir.path.join("CACHEDIR.TAG");
    let head = read_head(&tag, CACHEDIR_TAG_HEADER.len()).ok()?;
    (head == CACHEDIR_TAG_HEADER)
        .then(|| Signature::new(Reason::CachedirTag, AgeClass::BuildOutput, shown(&tag)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n# a cache tag\n";

    struct Tree(TempDir);

    impl Tree {
        fn new() -> Self {
            Self(TempDir::new().unwrap())
        }

        fn path(&self, relative: &str) -> PathBuf {
            self.0.path().join(relative)
        }

        fn file(&self, relative: &str, content: &[u8]) -> &Self {
            let path = self.path(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
            self
        }

        fn dir(&self, relative: &str) -> &Self {
            fs::create_dir_all(self.path(relative)).unwrap();
            self
        }

        fn matched(&self, relative: &str) -> Option<DirMatch> {
            match_path(&self.path(relative)).unwrap()
        }

        fn reason(&self, relative: &str) -> Option<Reason> {
            match self.matched(relative)? {
                DirMatch::Signature(signature) => Some(signature.reason),
                DirMatch::Hint { .. } => None,
            }
        }
    }

    #[test]
    fn cachedir_tag_needs_the_exact_header() {
        let t = Tree::new();
        t.file("good/CACHEDIR.TAG", TAG);
        t.file("bad/CACHEDIR.TAG", b"Signature: 0000\n");
        t.file("short/CACHEDIR.TAG", b"Signature: 8a477f59");
        assert_eq!(t.reason("good"), Some(Reason::CachedirTag));
        assert_eq!(t.reason("bad"), None);
        assert_eq!(t.reason("short"), None);
    }

    #[test]
    fn a_cachedir_tag_that_is_a_link_is_not_read() {
        let t = Tree::new();
        t.file("real/CACHEDIR.TAG", TAG);
        t.dir("linked");
        symlink(t.path("real/CACHEDIR.TAG"), t.path("linked/CACHEDIR.TAG")).unwrap();
        assert_eq!(t.reason("linked"), None);
    }

    #[test]
    fn a_directory_with_git_never_has_a_signature() {
        let t = Tree::new();
        t.file("project/CACHEDIR.TAG", TAG).dir("project/.git");
        assert_eq!(t.matched("project"), None);
    }

    /// A bare git repository: what `git init --bare` makes.
    fn bare_repository(t: &Tree, relative: &str) {
        t.file(&format!("{relative}/HEAD"), b"ref: refs/heads/main\n")
            .file(&format!("{relative}/config"), b"[core]\n\tbare = true\n")
            .dir(&format!("{relative}/objects/pack"))
            .dir(&format!("{relative}/refs/heads"));
    }

    #[test]
    fn a_signature_is_refused_on_or_next_to_a_git_repository() {
        let t = Tree::new();
        t.file("bare/CACHEDIR.TAG", TAG);
        bare_repository(&t, "bare");
        t.file("cache/CACHEDIR.TAG", TAG).dir("cache/clone/.git");
        t.file("cache-bare/CACHEDIR.TAG", TAG);
        bare_repository(&t, "cache-bare/mirror.git");
        t.file("node_modules/.package-lock.json", b"{}")
            .file("node_modules/patched-dep/.git", b"gitdir: /elsewhere\n");
        for path in ["bare", "cache", "cache-bare", "node_modules"] {
            assert_eq!(t.matched(path), None, "{path}");
        }
        t.file("deeper/CACHEDIR.TAG", TAG).dir("deeper/a/b/.git");
        assert_eq!(
            t.reason("deeper"),
            Some(Reason::CachedirTag),
            "the classifier walk finds a repository deeper down"
        );
    }

    #[test]
    fn cargo_output_needs_rustc_info_and_a_profile() {
        let t = Tree::new();
        t.file("target/.rustc_info.json", b"{}").dir("target/debug");
        t.file("half/.rustc_info.json", b"{}").dir("half/doc");
        assert_eq!(t.reason("target"), Some(Reason::CargoTarget));
        assert_eq!(t.reason("half"), None);
    }

    #[test]
    fn cargo_output_is_never_a_source_directory() {
        let t = Tree::new();
        t.file("manifest/.rustc_info.json", b"{}")
            .dir("manifest/debug")
            .file("manifest/Cargo.toml", b"[package]\n");
        t.file("sources/.rustc_info.json", b"{}")
            .dir("sources/release")
            .file("sources/src/main.rs", b"fn main() {}");
        assert_eq!(t.reason("manifest"), None);
        assert_eq!(t.reason("sources"), None);
    }

    #[test]
    fn node_modules_needs_its_name_and_a_marker() {
        let t = Tree::new();
        t.file("node_modules/.package-lock.json", b"{}");
        t.file("pnpm/node_modules/.modules.yaml", b"x");
        t.dir("bare/node_modules/left-pad");
        t.file("other/.package-lock.json", b"{}");
        assert_eq!(t.reason("node_modules"), Some(Reason::NodeModules));
        assert_eq!(t.reason("pnpm/node_modules"), Some(Reason::NodeModules));
        assert_eq!(t.reason("bare/node_modules"), None);
        assert_eq!(t.reason("other"), None);
    }

    #[test]
    fn a_venv_is_proven_and_an_in_place_venv_is_a_hint() {
        let t = Tree::new();
        t.file("venv/pyvenv.cfg", b"home = /usr/bin\n")
            .dir("venv/bin")
            .dir("venv/lib/python3.12");
        t.file("app/pyvenv.cfg", b"home = /usr/bin\n")
            .dir("app/bin")
            .dir("app/lib")
            .file("app/main.py", b"print()");
        t.file("fake/pyvenv.cfg", b"not a venv\n")
            .dir("fake/bin")
            .dir("fake/lib");
        assert_eq!(t.reason("venv"), Some(Reason::PythonVenv));
        assert_eq!(
            t.matched("app"),
            Some(DirMatch::Hint {
                class: Class::BuildOutput,
                reason: Reason::InPlaceVenv
            })
        );
        assert_eq!(t.matched("fake"), None);
    }

    #[test]
    fn the_go_build_cache_is_found_by_its_readme() {
        let t = Tree::new();
        t.file(
            "go-build/README",
            b"This directory holds cached build artifacts from the Go build command.\n",
        )
        .dir("go-build/00");
        t.file("docs/README", b"Read me first.\n");
        assert_eq!(t.reason("go-build"), Some(Reason::GoBuildCache));
        assert_eq!(t.reason("docs"), None);
    }

    #[test]
    fn a_zig_cache_has_only_its_directories() {
        let t = Tree::new();
        t.dir("zig-cache/o/0a1b2c3d4e5f60718293a4b5c6d7e8f9")
            .dir("zig-cache/h")
            .dir("zig-cache/z");
        t.dir("old-zig/o/Mx0cDNMuTs8ujOmCIILTAuWeemQGa_JR")
            .dir("old-zig/h");
        t.dir("mixed/o/0a1b2c3d4e5f60718293a4b5c6d7e8f9")
            .dir("mixed/h")
            .file("mixed/notes.txt", b"x");
        t.dir("only-tmp/tmp");
        assert_eq!(t.reason("zig-cache"), Some(Reason::ZigCache));
        assert_eq!(t.reason("old-zig"), Some(Reason::ZigCache));
        assert_eq!(t.reason("mixed"), None);
        assert_eq!(t.reason("only-tmp"), None);
    }

    #[test]
    fn a_zig_cache_needs_hash_names_in_o() {
        let t = Tree::new();
        t.dir("empty/o").dir("empty/h");
        t.dir("project/o/output").dir("project/h").dir("project/z");
        t.file("files/o/0a1b2c3d4e5f60718293a4b5c6d7e8f9", b"x")
            .dir("files/h");
        assert_eq!(t.reason("empty"), None);
        assert_eq!(t.reason("project"), None);
        assert_eq!(t.reason("files"), None);
    }

    #[test]
    fn a_pip_cache_needs_the_hash_directories_of_its_http_cache() {
        let t = Tree::new();
        t.dir("pip/http-v2/a/b").dir("pip/wheels");
        t.dir("old-pip/http/0/f").dir("old-pip/selfcheck");
        t.dir("empty/http-v2").dir("empty/wheels");
        t.dir("site/http-v2/pages").dir("site/wheels");
        t.file("files/http-v2/a", b"x");
        assert_eq!(t.reason("pip"), Some(Reason::PackageCache));
        assert_eq!(t.reason("old-pip"), Some(Reason::PackageCache));
        for path in ["empty", "site", "files"] {
            assert_eq!(t.reason(path), None, "{path}");
        }
    }

    #[test]
    fn cargo_caches_need_registry_directory_names() {
        let t = Tree::new();
        t.dir("registry/index/index.crates.io-6f17d22bba15001f")
            .dir("registry/cache");
        t.dir("git/db/serde-4f6c7e1b2c3d4e5f").dir("git/checkouts");
        t.dir("database/db/tables");
        t.dir("other-index/index/main").dir("other-index/cache");
        assert_eq!(t.reason("registry"), Some(Reason::PackageCache));
        assert_eq!(t.reason("git"), Some(Reason::PackageCache));
        assert_eq!(t.reason("database"), None);
        assert_eq!(t.reason("other-index"), None);
    }

    const OSTREE_CONFIG: &[u8] = b"[core]\nrepo_version=1\nmode=bare-user-only\n";

    #[test]
    fn npm_pip_uv_and_flatpak_caches_are_package_caches() {
        let t = Tree::new();
        t.dir("_cacache/index-v5").dir("_cacache/content-v2");
        t.dir("pip/http-v2/a").dir("pip/wheels");
        t.file("uv/CACHEDIR.TAG", TAG)
            .dir("uv/wheels-v5")
            .dir("uv/archive-v0");
        t.dir("flatpak/repo/objects")
            .file("flatpak/repo/config", OSTREE_CONFIG)
            .dir("flatpak/app");
        t.dir("flatpak-own/repo/objects")
            .file("flatpak-own/repo/config", OSTREE_CONFIG)
            .dir("flatpak-own/overrides");
        t.dir("web/http");
        for path in ["_cacache", "pip", "uv", "flatpak"] {
            assert_eq!(t.reason(path), Some(Reason::PackageCache), "{path}");
        }
        assert_eq!(t.reason("flatpak-own"), None);
        assert_eq!(t.reason("web"), None);
        let Some(DirMatch::Signature(uv)) = t.matched("uv") else {
            panic!("uv cache not found");
        };
        assert_eq!(uv.age, AgeClass::PackageCache);
    }

    #[test]
    fn a_bare_git_repository_named_repo_is_not_a_flatpak_installation() {
        let t = Tree::new();
        bare_repository(&t, "project/repo");
        t.dir("project/repo/worktrees/feature");
        t.dir("no-version/repo/objects")
            .file("no-version/repo/config", b"[core]\n");
        t.dir("with-head/repo/objects")
            .file("with-head/repo/config", OSTREE_CONFIG)
            .file("with-head/repo/HEAD", b"ref: refs/heads/main\n");
        for path in ["project", "no-version", "with-head"] {
            assert_eq!(t.reason(path), None, "{path}");
        }
    }

    #[test]
    fn a_hugging_face_cache_needs_snapshots() {
        let t = Tree::new();
        t.dir("hub/models--example-org--tiny/snapshots/abc")
            .dir("hub/models--example-org--tiny/blobs");
        t.dir("hub/models--example-org--partial/blobs");
        let Some(DirMatch::Signature(found)) = t.matched("hub/models--example-org--tiny") else {
            panic!("cache not found");
        };
        assert_eq!(found.reason, Reason::HuggingFaceCache);
        assert_eq!(found.class, Class::ModelCache);
        assert_eq!(found.age, AgeClass::ModelCache);
        assert_eq!(t.reason("hub/models--example-org--partial"), None);
    }

    #[test]
    fn a_hauler_store_needs_a_manifest_next_to_it() {
        let t = Tree::new();
        for bundle in ["bundle", "no-manifest"] {
            t.file(&format!("{bundle}/store/oci-layout"), b"{}")
                .file(&format!("{bundle}/store/index.json"), b"{}")
                .dir(&format!("{bundle}/store/blobs/sha256"));
        }
        t.file(
            "bundle/models.yaml",
            b"apiVersion: content.hauler.cattle.io/v1\nkind: Files\n",
        );
        t.file("no-manifest/other.yaml", b"apiVersion: v1\n");
        assert_eq!(t.reason("bundle/store"), Some(Reason::HaulerStore));
        assert_eq!(t.reason("bundle"), None);
        assert_eq!(t.reason("no-manifest/store"), None);
    }

    #[test]
    fn cmake_output_is_a_hint() {
        let t = Tree::new();
        t.file("build/CMakeCache.txt", b"# cache");
        assert_eq!(
            t.matched("build"),
            Some(DirMatch::Hint {
                class: Class::BuildOutput,
                reason: Reason::NoSignature
            })
        );
    }

    #[test]
    fn match_path_does_not_follow_a_link_to_a_directory() {
        let t = Tree::new();
        t.file("real/CACHEDIR.TAG", TAG);
        symlink(t.path("real"), t.path("link")).unwrap();
        assert_eq!(t.reason("real"), Some(Reason::CachedirTag));
        assert_eq!(t.matched("link"), None);
    }

    #[test]
    fn age_limits_and_volume_modes_follow_the_class() {
        let ages = AgeLimits::default();
        let classes = VolumeClasses {
            zig_cache: VolumeMode::Auto,
            build_output: VolumeMode::Auto,
            ..VolumeClasses::default()
        };
        let sig = |reason, age| Signature::new(reason, age, String::new());
        let zig = sig(Reason::ZigCache, AgeClass::BuildOutput);
        let tag = sig(Reason::CachedirTag, AgeClass::BuildOutput);
        let package = sig(Reason::PackageCache, AgeClass::PackageCache);
        let model = sig(Reason::HuggingFaceCache, AgeClass::ModelCache);
        assert_eq!(zig.age_limit_days(&ages, 3), 3);
        assert_eq!(package.age_limit_days(&ages, 3), 14);
        assert_eq!(model.age_limit_days(&ages, 3), 7);
        assert_eq!(zig.volume_mode(&classes), VolumeMode::Auto);
        assert_eq!(tag.volume_mode(&classes), VolumeMode::Auto);
        assert_eq!(package.volume_mode(&classes), VolumeMode::Suggest);
        assert_eq!(model.volume_mode(&classes), VolumeMode::Suggest);
    }
}
