//! The repository of a git remote URL, in the `HOST/OWNER/NAME` form that
//! `gh --repo` and the `gh_accounts` patterns of the config use.

use std::fmt;

/// A repository on a host, for example `github.com/example-org/example`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    /// The host name in lower case.
    pub host: String,
    pub owner: String,
    pub name: String,
}

impl fmt::Display for RepoRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", self.host, self.owner, self.name)
    }
}

/// The kind of a remote URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remote {
    /// A host with an `owner/name` path. `gh` can know its pull requests.
    Hosted(RepoRef),
    /// A path on this machine.
    Local,
    /// A URL with a path that is not `owner/name`, for example a GitLab
    /// subgroup, or with an unknown scheme.
    Other,
}

/// Reads the ssh form (`git@github.com:owner/name.git`), the URL forms
/// (`https://`, `ssh://`, `git://`) and local paths. User names, passwords
/// and ports are not part of the result.
pub fn parse(url: &str) -> Remote {
    let url = url.trim();
    if url.starts_with('/') || url.starts_with("file:") {
        return Remote::Local;
    }
    let (authority, path) = if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(
            scheme,
            "https" | "http" | "ssh" | "git" | "git+ssh" | "ssh+git"
        ) {
            return Remote::Other;
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
        (authority.split(':').next().unwrap_or(""), path)
    } else {
        // git reads `host:path` as ssh only when no slash comes before the
        // colon. Else the URL is a local path, for example `../origin.git`.
        match url.split_once(':') {
            Some((authority, path)) if !authority.contains('/') => (
                authority.rsplit_once('@').map_or(authority, |(_, a)| a),
                path,
            ),
            _ => return Remote::Local,
        }
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    match path.split('/').collect::<Vec<_>>()[..] {
        [owner, name] if !authority.is_empty() && !owner.is_empty() && !name.is_empty() => {
            Remote::Hosted(RepoRef {
                host: authority.to_ascii_lowercase(),
                owner: owner.to_owned(),
                name: name.to_owned(),
            })
        }
        _ => Remote::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosted(url: &str) -> String {
        match parse(url) {
            Remote::Hosted(repo) => repo.to_string(),
            other => panic!("{url}: {other:?}"),
        }
    }

    #[test]
    fn ssh_and_https_forms_give_host_owner_and_name() {
        for url in [
            "git@github.com:example-org/example.git",
            "git@github.com:/example-org/example.git",
            "ssh://git@github.com/example-org/example.git",
            "ssh://git@github.com:22/example-org/example",
            "https://github.com/example-org/example.git",
            "https://github.com/example-org/example/",
            "https://example-user:secret@GitHub.com/example-org/example.git",
            "git://github.com/example-org/example.git",
        ] {
            assert_eq!(hosted(url), "github.com/example-org/example", "{url}");
        }
        assert_eq!(
            hosted("git@git.example.com:team/tool.git"),
            "git.example.com/team/tool"
        );
    }

    #[test]
    fn local_paths_are_local() {
        for url in [
            "/srv/git/example.git",
            "file:///srv/git/example.git",
            "../origin.git",
            "./origin",
            "origin.git",
            "relative/dir:with-colon",
        ] {
            assert_eq!(parse(url), Remote::Local, "{url}");
        }
    }

    #[test]
    fn paths_that_are_not_owner_and_name_are_other() {
        for url in [
            "https://gitlab.example.com/group/subgroup/project.git",
            "https://github.com/example-org",
            "git@github.com:example.git",
            "ftp://github.com/example-org/example.git",
        ] {
            assert_eq!(parse(url), Remote::Other, "{url}");
        }
    }
}
