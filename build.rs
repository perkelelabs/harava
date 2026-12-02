//! Sets `HARAVA_VERSION`, the version that `harava --version`, `harava status`
//! and the About menu show (docs/building.md):
//!
//! - the release tag, for example `v1.2.3`, when the commit has a tag `v*`
//! - else `git-<commit>`, the short hash of the commit
//! - else `dev`, for example in a source archive with no git
//!
//! A `HARAVA_VERSION` in the environment of the build replaces the value.
use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=HARAVA_VERSION");
    println!("cargo:rerun-if-env-changed=GIT_DIR");
    let version = std::env::var("HARAVA_VERSION").unwrap_or_else(|_| {
        watch_git();
        git(&["describe", "--tags", "--exact-match", "--match", "v[0-9]*"])
            .or_else(|| git(&["rev-parse", "--short", "HEAD"]).map(|hash| format!("git-{hash}")))
            .unwrap_or_else(|| "dev".to_owned())
    });
    println!("cargo:rustc-env=HARAVA_VERSION={version}");
}

/// Runs the build script again after a commit, a checkout or a new tag. Cargo
/// runs it at each build when a path does not exist, thus only the paths that
/// exist are watched.
fn watch_git() {
    let mut paths = vec![
        "HEAD".to_owned(),
        "packed-refs".to_owned(),
        "refs/tags".to_owned(),
    ];
    paths.extend(git(&["symbolic-ref", "--quiet", "HEAD"]));
    for path in paths {
        if let Some(file) = git(&["rev-parse", "--git-path", &path])
            && Path::new(&file).exists()
        {
            println!("cargo:rerun-if-changed={file}");
        }
    }
}

/// The output of a git command, or `None` when git is missing or fails.
fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (output.status.success() && !text.is_empty()).then_some(text)
}
