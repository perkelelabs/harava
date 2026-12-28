//! The pull requests of a branch, from `gh pr list` (ADR 0004).
//!
//! This is the only network access of harava. Any problem (no `gh`, not
//! logged in, an error, a timeout, JSON that harava cannot read) gives
//! [`PrLookup::Unknown`], never an empty list.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use globset::{GlobBuilder, GlobMatcher};
use serde::Deserialize;

use super::remote::RepoRef;
use crate::config::GhAccount;
use crate::run::{Cmd, RunError, Runner};

/// When `gh` gives this many pull requests for one branch name, the list can
/// be incomplete, thus the state is unknown.
const LIMIT: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum PrState {
    Open,
    Closed,
    Merged,
}

/// One item of `gh pr list --json number,state,headRefOid,mergedAt,url`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u64,
    pub state: PrState,
    /// The head commit of the pull request. For a merged pull request, the
    /// commit that was merged.
    pub head_ref_oid: String,
    pub merged_at: Option<String>,
    pub url: String,
}

/// The answer of `gh`. `Unknown` is never "no pull request" (ADR 0004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrLookup {
    Known(Vec<PullRequest>),
    /// The text tells why, for the person.
    Unknown(String),
}

/// Runs `gh` with the account that the config maps to the remote.
#[derive(Debug)]
pub struct Gh<'a> {
    runner: &'a Runner,
    accounts: Vec<(GlobMatcher, String)>,
    timeout: Duration,
    /// The token of each (host, account), or the error, read one time for
    /// each run.
    tokens: Mutex<HashMap<(String, String), Result<String, String>>>,
    /// A call found no `gh` in `PATH`.
    not_installed: AtomicBool,
}

impl<'a> Gh<'a> {
    pub fn new(
        runner: &'a Runner,
        accounts: &[GhAccount],
        timeout: Duration,
    ) -> Result<Self, globset::Error> {
        let accounts = accounts
            .iter()
            .map(|account| {
                let glob = GlobBuilder::new(&account.remote)
                    .case_insensitive(true)
                    .build()?;
                Ok((glob.compile_matcher(), account.account.clone()))
            })
            .collect::<Result<_, globset::Error>>()?;
        Ok(Self {
            runner,
            accounts,
            timeout,
            tokens: Mutex::default(),
            not_installed: AtomicBool::new(false),
        })
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// `gh pr list --head <branch> --state all` in `repo`. When the config
    /// maps the remote to an account, the call gets the token of that
    /// account in `GH_TOKEN`. harava never runs `gh auth switch`.
    pub fn pull_requests(&self, repo: &RepoRef, branch: &str) -> PrLookup {
        let mut cmd = self.gh().args([
            "pr",
            "list",
            "--repo",
            &repo.to_string(),
            "--head",
            branch,
            "--state",
            "all",
            "--limit",
            &LIMIT.to_string(),
            "--json",
            "number,state,headRefOid,mergedAt,url",
        ]);
        if let Some(account) = self.account_for(repo) {
            match self.token(&repo.host, account) {
                // gh reads GH_TOKEN for github.com and GH_ENTERPRISE_TOKEN for
                // other hosts.
                Ok(token) => {
                    cmd = cmd
                        .env("GH_TOKEN", &token)
                        .env("GH_ENTERPRISE_TOKEN", &token)
                }
                Err(error) => return PrLookup::Unknown(error),
            }
        }
        match self.runner.run_ok(&cmd) {
            Ok(stdout) => parse(&stdout),
            Err(error) => PrLookup::Unknown(self.describe(&error)),
        }
    }

    /// True when a call of this run found no `gh` in `PATH`.
    pub fn not_installed(&self) -> bool {
        self.not_installed.load(Ordering::Relaxed)
    }

    fn describe(&self, error: &RunError) -> String {
        if matches!(error, RunError::NotFound(_)) {
            self.not_installed.store(true, Ordering::Relaxed);
        }
        describe(error)
    }

    fn account_for(&self, repo: &RepoRef) -> Option<&str> {
        let remote = repo.to_string();
        self.accounts
            .iter()
            .find(|(glob, _)| glob.is_match(&remote))
            .map(|(_, account)| account.as_str())
    }

    fn token(&self, host: &str, account: &str) -> Result<String, String> {
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        tokens
            .entry((host.to_owned(), account.to_owned()))
            .or_insert_with(|| {
                let cmd = self
                    .gh()
                    .args(["auth", "token", "--hostname", host, "--user", account]);
                match self.runner.run_ok(&cmd) {
                    Ok(stdout) if !stdout.trim().is_empty() => Ok(stdout.trim().to_owned()),
                    Ok(_) => Err(format!("gh has no token for the account {account}")),
                    Err(error) => Err(self.describe(&error)),
                }
            })
            .clone()
    }

    /// A `gh` command that does not prompt, does not look for updates and
    /// does not send telemetry, so that it reads only the pull requests.
    fn gh(&self) -> Cmd {
        Cmd::new("gh")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_TELEMETRY", "0")
            .timeout(self.timeout)
    }
}

fn parse(stdout: &str) -> PrLookup {
    let prs: Vec<PullRequest> = match serde_json::from_str(stdout) {
        Ok(prs) => prs,
        Err(error) => return PrLookup::Unknown(format!("gh gave JSON that is not valid: {error}")),
    };
    if prs.len() >= LIMIT {
        return PrLookup::Unknown(format!("the branch has {LIMIT} or more pull requests"));
    }
    if let Some(pr) = prs.iter().find(|pr| !is_oid(&pr.head_ref_oid)) {
        return PrLookup::Unknown(format!(
            "pull request {} has no valid head commit",
            pr.number
        ));
    }
    PrLookup::Known(prs)
}

/// A full SHA-1 or SHA-256 object name in lower case.
pub fn is_oid(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A short text for the person. It does not show the command line.
fn describe(error: &RunError) -> String {
    match error {
        RunError::NotFound(_) => "gh is not installed".to_owned(),
        RunError::TimedOut { after, .. } => format!("gh did not answer in {after:?}"),
        RunError::Failed { stderr, .. } => {
            let line = stderr.lines().next().unwrap_or("").trim();
            format!("gh failed: {line}")
        }
        RunError::Spawn { source, .. } => format!("cannot run gh: {source}"),
        RunError::Interrupted { .. } => "gh was stopped".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    fn pr_json(state: &str, head: &str) -> String {
        format!(
            r#"{{"number": 7, "state": "{state}", "headRefOid": "{head}", "mergedAt": null, "url": "https://github.com/example-org/example/pull/7"}}"#
        )
    }

    #[test]
    fn a_valid_list_is_known() {
        let lookup = parse(&format!("[{}]", pr_json("MERGED", HEAD)));
        let PrLookup::Known(prs) = lookup else {
            panic!("{lookup:?}")
        };
        assert_eq!(prs[0].state, PrState::Merged);
        assert_eq!(prs[0].head_ref_oid, HEAD);
        assert_eq!(parse("[]"), PrLookup::Known(Vec::new()));
    }

    #[test]
    fn json_that_harava_cannot_trust_is_unknown() {
        for stdout in [
            String::new(),
            "not json".to_owned(),
            "{}".to_owned(),
            format!("[{}]", pr_json("DRAFT", HEAD)),
            format!("[{}]", pr_json("MERGED", "--upload-pack=x")),
            format!("[{}]", pr_json("MERGED", &HEAD.to_uppercase())),
            format!("[{}]", vec![pr_json("CLOSED", HEAD); LIMIT].join(",")),
        ] {
            assert!(
                matches!(parse(&stdout), PrLookup::Unknown(_)),
                "{stdout:.80}"
            );
        }
    }
}
