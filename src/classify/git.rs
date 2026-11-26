//! Git facts for the classifier: linked worktrees, main repositories and the
//! remotes of a repository. The classifier only reads files here; the
//! `worktree` module runs `git` and `gh`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::fsops::{DirVisit, EntryKind, read_head};

/// The remotes of one repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remotes {
    /// No remote: the commits can exist only here.
    None,
    /// All remotes are local paths, for example a bare repository in the
    /// same directory.
    LocalOnly,
    /// At least one remote is on the network.
    Network,
}

/// What the classifier knows about a repository in a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repository {
    /// Linked worktrees use this repository: it holds their commits.
    pub main_repository: bool,
    /// The directory is a linked worktree: its git directory has a
    /// `commondir` file, or is gone. A submodule has a `.git` file too, but
    /// no `commondir`.
    pub linked_worktree: bool,
    /// `None` when the config cannot be read.
    pub remotes: Option<Remotes>,
}

/// The git directory of a linked worktree: the directory has a `.git`
/// file that starts with `gitdir:`. A relative path is made absolute.
pub fn linked_worktree_gitdir(dir: &DirVisit<'_>) -> Option<PathBuf> {
    if !dir.has(".git", EntryKind::File) {
        return None;
    }
    let head = read_head(&dir.path.join(".git"), 4096).ok()?;
    let text = String::from_utf8(head).ok()?;
    let gitdir = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    (!gitdir.is_empty()).then(|| dir.path.join(gitdir))
}

/// Examines a directory that has a `.git` directory or file, or that is a
/// bare repository. Returns `None` for a directory that is not a repository.
pub fn examine(dir: &DirVisit<'_>) -> Option<Repository> {
    if dir.has(".git", EntryKind::Dir) {
        let git_dir = dir.path.join(".git");
        return Some(Repository {
            main_repository: has_entries(&git_dir.join("worktrees")),
            linked_worktree: false,
            remotes: remotes(&git_dir.join("config")),
        });
    }
    if let Some(gitdir) = linked_worktree_gitdir(dir) {
        // A git directory that is gone can be the admin directory of a
        // worktree whose main repository moved or was removed. It counts as
        // a worktree, so that harava never removes the directory itself.
        let gone = fs::symlink_metadata(&gitdir).is_err();
        return Some(Repository {
            main_repository: false,
            linked_worktree: gone || fs::symlink_metadata(gitdir.join("commondir")).is_ok(),
            remotes: remotes(&common_dir(&gitdir).join("config")),
        });
    }
    is_bare_repository(dir).then(|| Repository {
        main_repository: has_entries(&dir.path.join("worktrees")),
        linked_worktree: false,
        remotes: remotes(&dir.path.join("config")),
    })
}

/// True when the directory has a `.git` entry of any kind, or is a bare
/// repository.
pub fn is_repository(dir: &DirVisit<'_>) -> bool {
    dir.entries.iter().any(|e| e.name == ".git") || is_bare_repository(dir)
}

/// [`is_repository`] for a directory that the walk did not list. It reads
/// only the metadata of `.git`, `HEAD`, `objects` and `refs`, and does not
/// follow symbolic links.
pub fn is_repository_path(path: &Path) -> bool {
    let kind = |name: &str| fs::symlink_metadata(path.join(name)).map(|m| m.file_type());
    kind(".git").is_ok()
        || (kind("HEAD").is_ok_and(|t| t.is_file())
            && kind("objects").is_ok_and(|t| t.is_dir())
            && kind("refs").is_ok_and(|t| t.is_dir()))
}

/// The layout that git needs for a bare repository: `HEAD`, `objects/` and
/// `refs/`.
fn is_bare_repository(dir: &DirVisit<'_>) -> bool {
    dir.has("HEAD", EntryKind::File)
        && dir.has("objects", EntryKind::Dir)
        && dir.has("refs", EntryKind::Dir)
}

/// The common git directory of a linked worktree, from the `commondir`
/// file in its git directory.
fn common_dir(gitdir: &Path) -> PathBuf {
    read_head(&gitdir.join("commondir"), 4096)
        .ok()
        .and_then(|head| String::from_utf8(head).ok())
        .map(|text| gitdir.join(text.trim()))
        .unwrap_or_else(|| gitdir.to_path_buf())
}

fn has_entries(path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|mut listing| listing.next().is_some())
}

fn remotes(config: &Path) -> Option<Remotes> {
    let head = read_head(config, 256 * 1024).ok()?;
    let urls = remote_urls(&String::from_utf8_lossy(&head));
    Some(if urls.is_empty() {
        Remotes::None
    } else if urls.iter().all(|url| is_local_url(url)) {
        Remotes::LocalOnly
    } else {
        Remotes::Network
    })
}

/// The `url` values of the `[remote "..."]` sections of a git config.
fn remote_urls(config: &str) -> Vec<String> {
    let mut in_remote = false;
    let mut urls = Vec::new();
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            in_remote = line.starts_with("[remote ");
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if in_remote && key.trim() == "url" {
            urls.push(value.trim().trim_matches('"').to_owned());
        }
    }
    urls
}

/// True for a path or a `file:` URL. Git reads `host:path` as an SSH
/// address when the colon comes before the first slash.
fn is_local_url(url: &str) -> bool {
    if url.starts_with("file:") {
        return true;
    }
    if url.contains("://") {
        return false;
    }
    match url.find(':') {
        Some(colon) => url[..colon].contains('/'),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_urls_come_only_from_remote_sections() {
        let config = r#"
[core]
	url = not-a-remote
[remote "origin"]
	url = git@github.com:example-org/myapp.git
	fetch = +refs/heads/*:refs/remotes/origin/*
[remote "backup"]
	url = "/srv/backup/myapp.git"
[branch "main"]
	remote = origin
"#;
        assert_eq!(
            remote_urls(config),
            vec![
                "git@github.com:example-org/myapp.git",
                "/srv/backup/myapp.git"
            ]
        );
    }

    #[test]
    fn local_and_network_urls_are_told_apart() {
        for url in [
            "/srv/repo.git",
            "../bare.git",
            "bare.git",
            "file:///srv/repo.git",
            "./a:b",
        ] {
            assert!(is_local_url(url), "{url} is local");
        }
        for url in [
            "https://github.com/example-org/myapp.git",
            "ssh://git@example.com/myapp.git",
            "git@github.com:example-org/myapp.git",
            "host:repo.git",
        ] {
            assert!(!is_local_url(url), "{url} is on the network");
        }
    }
}
