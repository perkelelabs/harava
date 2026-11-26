//! Tests with real local git repositories in a temporary directory and a
//! fake `gh`. The runner `PATH` has only the fake commands, so that no test
//! can run the real `gh`. A bare repository is the push target of `origin`;
//! the fetch URL of `origin` is a GitHub URL that `gh` would use.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use tempfile::TempDir;

use super::*;
use crate::config::GhAccount;
use crate::model::Trigger;
use crate::testutil::{exec_tempdir, git, which, write_script};

const NOW: &str = "2026-11-26T12:00:00Z";
const OLD: i64 = 40;
const OTHER_OID: &str = "0123456789abcdef0123456789abcdef01234567";

struct Fixture {
    _dir: TempDir,
    root: PathBuf,
    bin: PathBuf,
    gh_log: PathBuf,
    git_log: PathBuf,
    runner: Runner,
    main: PathBuf,
}

impl Fixture {
    /// A main checkout with one pushed commit on `main`.
    fn new() -> Self {
        let dir = exec_tempdir();
        let root = dir.path().canonicalize().unwrap();
        let bin = root.join("bin");
        fs::create_dir(&bin).unwrap();
        let gh_log = root.join("gh.log");
        let git_log = root.join("git.log");
        write_script(
            &bin,
            "git",
            &format!(
                "echo \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
                git_log.display(),
                which("git").display()
            ),
        );
        let runner = Runner::new()
            .with_path(&bin)
            .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
            .with_env("GIT_CONFIG_NOSYSTEM", "1")
            .with_env("GIT_CEILING_DIRECTORIES", &root)
            .with_env("GH_TOKEN", "");
        let fixture = Self {
            main: root.join("main"),
            _dir: dir,
            root,
            bin,
            gh_log,
            git_log,
            runner,
        };
        fixture.git(&fixture.root, &["init", "-q", "--bare", "origin.git"]);
        fixture.git(&fixture.root, &["init", "-q", "main"]);
        let main = &fixture.main;
        fixture.git(
            main,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example-org/example.git",
            ],
        );
        let push_url = fixture.root.join("origin.git");
        fixture.git(
            main,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                push_url.to_str().unwrap(),
            ],
        );
        fixture.commit(main, "first");
        fixture.git(main, &["push", "-q", "origin", "main"]);
        fixture
    }

    /// Runs the real git for the test setup, with a fixed identity and no
    /// user config.
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = git(dir)
            .args(["-c", "init.defaultBranch=main"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .env("GIT_AUTHOR_NAME", "Example User")
            .env("GIT_AUTHOR_EMAIL", "user@example.com")
            .env("GIT_COMMITTER_NAME", "Example User")
            .env("GIT_COMMITTER_EMAIL", "user@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, dir: &Path, name: &str) -> String {
        fs::write(dir.join(name), name).unwrap();
        self.git(dir, &["add", name]);
        self.git(dir, &["commit", "-q", "-m", name]);
        self.head(dir)
    }

    fn head(&self, dir: &Path) -> String {
        self.git(dir, &["rev-parse", "HEAD"])
    }

    fn branch_exists(&self, branch: &str) -> bool {
        git(&self.main)
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("refs/heads/{branch}"))
            .output()
            .unwrap()
            .status
            .success()
    }

    /// A linked worktree on a new branch with one commit, pushed.
    fn worktree(&self, branch: &str) -> PathBuf {
        let path = self.root.join("worktrees").join(branch);
        self.git(
            &self.main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().unwrap(),
            ],
        );
        self.commit(&path, &format!("{branch}.txt"));
        self.git(&path, &["push", "-q", "origin", branch]);
        path
    }

    /// A fake `gh`. `pr_list` is the shell code for `gh pr list`.
    fn fake_gh(&self, pr_list: &str) {
        write_script(
            &self.bin,
            "gh",
            &format!(
                "echo \"$* | token=${{GH_TOKEN:-}}\" >> '{log}'\n\
                 case \"$1 $2\" in\n\
                 'auth token') echo work-token ;;\n\
                 'pr list') {pr_list} ;;\n\
                 *) echo \"unexpected: $*\" >&2; exit 2 ;;\n\
                 esac\n",
                log = self.gh_log.display()
            ),
        );
    }

    /// A fake `gh` that lists these pull requests.
    fn gh_lists(&self, prs: &[(&str, &str)]) {
        let items: Vec<String> = prs
            .iter()
            .enumerate()
            .map(|(i, (state, head))| {
                format!(
                    r#"{{"number":{n},"state":"{state}","headRefOid":"{head}","mergedAt":null,"url":"https://github.com/example-org/example/pull/{n}"}}"#,
                    n = i + 1
                )
            })
            .collect();
        self.fake_gh(&format!("printf '%s\\n' '[{}]'", items.join(",")));
    }

    fn gh_calls(&self) -> Vec<String> {
        fs::read_to_string(&self.gh_log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn git_calls(&self) -> Vec<String> {
        fs::read_to_string(&self.git_log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn assess_with(&self, config: &Config, path: &Path, age_days: i64) -> Verdict {
        let now: Timestamp = NOW.parse().unwrap();
        Assessor::new(&self.runner, config, now)
            .unwrap()
            .with_gh_timeout(Duration::from_millis(300))
            .assess(&item(path, age_days, now))
            .unwrap()
    }

    fn assess(&self, path: &Path, age_days: i64) -> Verdict {
        self.assess_with(&Config::default(), path, age_days)
    }

    fn remove(&self, action: &Action, dry_run: bool) -> Result<Removal, RemoveError> {
        remove(&self.runner, &MountTable::default(), action, dry_run)
    }
}

fn item(path: &Path, age_days: i64, now: Timestamp) -> Item {
    let meta = fs::symlink_metadata(path).unwrap();
    Item {
        path: path.to_path_buf(),
        bytes: 4096,
        newest_change: Some(now - SignedDuration::from_hours(24 * age_days)),
        unreadable: false,
        device: meta.dev(),
        inode: meta.ino(),
    }
}

fn automatic(verdict: Verdict) -> PlanEntry {
    match verdict {
        Verdict::Remove(entry) => entry,
        other => panic!("expected an automatic removal, got {other:?}"),
    }
}

fn suggested(verdict: Verdict) -> Suggestion {
    match verdict {
        Verdict::Suggest(suggestion) => suggestion,
        other => panic!("expected a suggestion, got {other:?}"),
    }
}

#[test]
fn merged_pull_request_at_the_local_head_is_removed_with_its_branch() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    let head = f.head(&wt);
    f.gh_lists(&[("MERGED", &head)]);

    let entry = automatic(f.assess(&wt, 0));
    assert_eq!(entry.reason, Reason::MergedPullRequest);
    assert_eq!(entry.trigger, Trigger::Auto);
    assert_eq!(entry.class, Class::Worktree);
    assert!(entry.evidence.as_deref().unwrap().contains(&head));
    assert_eq!(
        entry.action,
        Action::RemoveWorktree {
            repository: f.main.clone(),
            worktree: wt.clone(),
            branch: "feat".into(),
            head: head.clone(),
            delete_branch: true,
        }
    );
    assert_eq!(
        f.gh_calls(),
        vec![
            "pr list --repo github.com/example-org/example --head feat --state all \
             --limit 100 --json number,state,headRefOid,mergedAt,url | token="
        ]
    );

    fs::remove_file(&f.git_log).unwrap();
    let removal = f.remove(&entry.action, false).unwrap();
    assert!(removal.bytes > 0);
    assert_eq!(removal.branch, BranchOutcome::Deleted);
    assert!(!wt.exists());
    assert!(!f.branch_exists("feat"));
    assert!(f.branch_exists("main"));
    assert!(f.main.join("first").exists());
    // One step that checks the head commit and deletes the branch.
    let calls = f.git_calls();
    let delete = format!("update-ref -d refs/heads/feat {head}");
    assert!(
        calls.iter().any(|call| call.ends_with(&delete)),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|call| call.contains("branch -D")),
        "{calls:?}"
    );
}

#[test]
fn a_person_who_removes_a_suggested_worktree_keeps_its_branch() {
    for (name, prs) in [
        ("no pull request", Vec::new()),
        ("merged other head", vec![("MERGED", OTHER_OID)]),
        ("closed", vec![("CLOSED", "")]),
    ] {
        let f = Fixture::new();
        let wt = f.worktree("feat");
        let head = f.head(&wt);
        let prs: Vec<(&str, &str)> = prs
            .iter()
            .map(|(state, oid)| (*state, if oid.is_empty() { head.as_str() } else { oid }))
            .collect();
        f.gh_lists(&prs);

        let suggestion = suggested(f.assess(&wt, OLD));
        let Some(Action::RemoveWorktree { delete_branch, .. }) = &suggestion.action else {
            panic!("{name}: the suggestion has a worktree action");
        };
        assert!(!delete_branch, "{name}");
        let removal = f
            .remove(suggestion.action.as_ref().unwrap(), false)
            .unwrap();
        assert!(matches!(removal.branch, BranchOutcome::Kept(_)), "{name}");
        assert!(!wt.exists(), "{name}");
        assert!(
            f.branch_exists("feat"),
            "{name}: the branch has the commits"
        );
    }
}

#[test]
fn a_branch_that_a_worktree_uses_is_kept() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    let head = f.head(&wt);
    assert!(matches!(
        delete_branch_at_head(&f.runner, &f.main, "feat", &head),
        BranchOutcome::Kept(_)
    ));
    assert!(f.branch_exists("feat"));
}

#[test]
fn an_ignored_repository_makes_a_merged_worktree_a_suggestion() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    fs::write(wt.join(".gitignore"), "vendor/\n").unwrap();
    f.git(&wt, &["add", ".gitignore"]);
    f.git(&wt, &["commit", "-q", "-m", "ignore"]);
    f.git(&wt, &["push", "-q", "origin", "feat"]);
    f.gh_lists(&[("MERGED", &f.head(&wt))]);
    let entry = automatic(f.assess(&wt, 0));

    // A repository with a commit that exists only here, below an ignored
    // directory: git status does not show it.
    let nested = wt.join("vendor/lib/dep");
    fs::create_dir_all(&nested).unwrap();
    f.git(&nested, &["init", "-q"]);
    f.commit(&nested, "local-work.txt");
    assert_eq!(f.git(&wt, &["status", "--porcelain"]), "");

    assert_eq!(f.assess(&wt, 0), Verdict::Nothing);
    let suggestion = suggested(f.assess(&wt, OLD));
    assert_eq!(suggestion.reason, Reason::IgnoredRepository);
    assert_eq!(suggestion.action, None);
    assert!(suggestion.hint.unwrap().contains("vendor"));

    let error = f.remove(&entry.action, false).unwrap_err();
    assert_eq!(error.suggestion_reason(), Some(Reason::IgnoredRepository));
    assert!(nested.join("local-work.txt").exists());
}

#[test]
fn a_hidden_change_makes_a_merged_worktree_a_suggestion() {
    for flag in ["--skip-worktree", "--assume-unchanged"] {
        let f = Fixture::new();
        let wt = f.worktree("feat");
        f.gh_lists(&[("MERGED", &f.head(&wt))]);
        let entry = automatic(f.assess(&wt, 0));
        f.git(&wt, &["update-index", flag, "feat.txt"]);
        fs::write(wt.join("feat.txt"), "a local change").unwrap();
        assert_eq!(f.git(&wt, &["status", "--porcelain"]), "", "{flag}");

        let suggestion = suggested(f.assess(&wt, OLD));
        assert_eq!(suggestion.reason, Reason::HiddenChange, "{flag}");
        assert_eq!(suggestion.action, None, "{flag}");
        assert!(suggestion.hint.unwrap().contains("feat.txt"), "{flag}");

        let error = f.remove(&entry.action, false).unwrap_err();
        assert_eq!(
            error.suggestion_reason(),
            Some(Reason::HiddenChange),
            "{flag}"
        );
        assert_eq!(
            fs::read_to_string(wt.join("feat.txt")).unwrap(),
            "a local change"
        );
    }
}

#[test]
fn a_sparse_checkout_entry_with_no_file_does_not_stop_the_removal() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    fs::create_dir_all(wt.join("docs")).unwrap();
    fs::create_dir_all(wt.join("src")).unwrap();
    fs::write(wt.join("docs/guide.md"), "guide").unwrap();
    fs::write(wt.join("src/main.rs"), "fn main() {}").unwrap();
    f.git(&wt, &["add", "docs", "src"]);
    f.git(&wt, &["commit", "-q", "-m", "tree"]);
    f.git(&wt, &["push", "-q", "origin", "feat"]);
    f.git(&wt, &["sparse-checkout", "set", "src"]);
    assert!(!wt.join("docs/guide.md").exists());
    f.gh_lists(&[("MERGED", &f.head(&wt))]);

    let entry = automatic(f.assess(&wt, 0));
    f.remove(&entry.action, false).unwrap();
    assert!(!wt.exists());
}

#[test]
fn a_removal_that_keeps_the_branch_removes_only_the_worktree() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    let head = f.commit(&wt, "local-only");
    let action = Action::RemoveWorktree {
        repository: f.main.clone(),
        worktree: wt.clone(),
        branch: "feat".into(),
        head: head.clone(),
        delete_branch: false,
    };
    let removal = f.remove(&action, false).unwrap();
    assert!(matches!(removal.branch, BranchOutcome::Kept(_)));
    assert!(!wt.exists());
    assert!(f.branch_exists("feat"));
    assert_eq!(f.git(&f.main, &["rev-parse", "refs/heads/feat"]), head);
}

#[test]
fn ignored_files_do_not_stop_the_removal() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    fs::write(wt.join(".gitignore"), "target/\n").unwrap();
    f.git(&wt, &["add", ".gitignore"]);
    f.git(&wt, &["commit", "-q", "-m", "ignore"]);
    f.git(&wt, &["push", "-q", "origin", "feat"]);
    fs::create_dir(wt.join("target")).unwrap();
    fs::write(wt.join("target/output"), "x".repeat(10_000)).unwrap();
    f.gh_lists(&[("MERGED", &f.head(&wt))]);

    let entry = automatic(f.assess(&wt, 0));
    f.remove(&entry.action, false).unwrap();
    assert!(!wt.exists());
}

#[test]
fn squash_merge_with_a_removed_remote_branch_is_still_automatic() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    // The remote branch is gone after the merge, and a fetch with prune
    // removed the remote-tracking branch. The pull request head has the
    // commits.
    f.git(&f.main, &["update-ref", "-d", "refs/remotes/origin/feat"]);
    f.gh_lists(&[("MERGED", &f.head(&wt))]);

    automatic(f.assess(&wt, 0));
}

#[test]
fn merged_pull_request_with_another_head_is_a_suggestion() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.gh_lists(&[("MERGED", OTHER_OID)]);

    assert_eq!(f.assess(&wt, 6), Verdict::Nothing);
    let suggestion = suggested(f.assess(&wt, 7));
    assert_eq!(suggestion.reason, Reason::MergedOtherHead);
    assert_eq!(suggestion.class, Class::Worktree);
    assert!(matches!(
        suggestion.action,
        Some(Action::RemoveWorktree { .. })
    ));
}

#[test]
fn changes_that_are_not_committed_make_a_merged_worktree_a_suggestion() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.gh_lists(&[("MERGED", &f.head(&wt))]);
    fs::write(wt.join("notes.txt"), "work").unwrap();

    assert_eq!(f.assess(&wt, 0), Verdict::Nothing);
    let suggestion = suggested(f.assess(&wt, OLD));
    assert_eq!(suggestion.reason, Reason::UncommittedChanges);
    assert_eq!(suggestion.action, None);
    assert!(suggestion.hint.unwrap().contains("worktree remove"));
}

#[test]
fn commits_that_are_not_pushed_make_a_merged_worktree_a_suggestion() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    let merged = f.head(&wt);
    f.commit(&wt, "later.txt");
    f.gh_lists(&[("MERGED", &merged)]);

    assert_eq!(f.assess(&wt, 0), Verdict::Nothing);
    assert_eq!(
        suggested(f.assess(&wt, OLD)).reason,
        Reason::UnpushedCommits
    );
}

#[test]
fn closed_pull_request_is_a_suggestion_after_seven_days() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.gh_lists(&[("CLOSED", &f.head(&wt))]);

    assert_eq!(f.assess(&wt, 6), Verdict::Nothing);
    assert_eq!(
        suggested(f.assess(&wt, 7)).reason,
        Reason::ClosedPullRequest
    );
}

#[test]
fn an_open_pull_request_keeps_the_worktree_also_with_a_merged_one() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    let head = f.head(&wt);
    f.gh_lists(&[("MERGED", &head), ("OPEN", &head)]);

    assert_eq!(f.assess(&wt, 0), Verdict::Nothing);
    assert_eq!(f.assess(&wt, OLD), Verdict::Nothing);
}

#[test]
fn no_pull_request_is_a_suggestion_after_thirty_days() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.gh_lists(&[]);

    assert_eq!(f.assess(&wt, 29), Verdict::Nothing);
    let suggestion = suggested(f.assess(&wt, 30));
    assert_eq!(suggestion.reason, Reason::NoPullRequest);
    assert!(suggestion.action.is_some());
}

#[test]
fn a_gh_problem_is_unknown_and_never_no_pull_request() {
    let sleep = which("sleep");
    let scenarios = [
        (
            "error exit",
            "echo 'HTTP 502: Bad Gateway' >&2; exit 1".to_owned(),
        ),
        (
            "bad json",
            "printf '%s\\n' 'Welcome to GitHub CLI'".to_owned(),
        ),
        ("timeout", format!("exec '{}' 10", sleep.display())),
        ("missing gh", String::new()),
    ];
    for (name, pr_list) in scenarios {
        let f = Fixture::new();
        let wt = f.worktree("feat");
        if !pr_list.is_empty() {
            f.fake_gh(&pr_list);
        }

        assert_eq!(f.assess(&wt, 0), Verdict::Nothing, "{name}");
        assert_eq!(f.assess(&wt, 29), Verdict::Nothing, "{name}");
        let suggestion = suggested(f.assess(&wt, 30));
        assert_eq!(suggestion.reason, Reason::PullRequestUnknown, "{name}");
        assert!(suggestion.hint.is_some(), "{name}");
    }
}

#[test]
fn a_mapped_remote_gets_the_token_of_its_account_and_gh_never_switches() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.gh_lists(&[("MERGED", &f.head(&wt))]);
    let mut config = Config::default();
    config.gh_accounts.push(GhAccount {
        remote: "github.com/example-org/*".into(),
        account: "work-account".into(),
    });

    automatic(f.assess_with(&config, &wt, 0));
    let calls = f.gh_calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].starts_with("auth token --hostname github.com --user work-account"));
    assert!(calls[1].starts_with("pr list "), "{calls:?}");
    assert!(calls[1].ends_with("| token=work-token"), "{calls:?}");
    assert!(calls.iter().all(|call| !call.contains("switch")));
}

#[test]
fn an_unmapped_remote_uses_the_active_gh_account() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.gh_lists(&[]);
    let mut config = Config::default();
    config.gh_accounts.push(GhAccount {
        remote: "github.com/other-org/*".into(),
        account: "work-account".into(),
    });

    f.assess_with(&config, &wt, 0);
    let calls = f.gh_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("pr list "));
    assert!(!calls[0].contains("work-token"));
}

#[test]
fn a_failed_token_lookup_makes_the_state_unknown() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    write_script(
        &f.bin,
        "gh",
        "case \"$1 $2\" in\n'auth token') echo 'no account' >&2; exit 1 ;;\n\
         *) printf '%s\\n' '[]' ;;\nesac\n",
    );
    let mut config = Config::default();
    config.gh_accounts.push(GhAccount {
        remote: "github.com/*/*".into(),
        account: "work-account".into(),
    });

    let suggestion = suggested(f.assess_with(&config, &wt, OLD));
    assert_eq!(suggestion.reason, Reason::PullRequestUnknown);
}

#[test]
fn removal_refuses_a_worktree_whose_head_moved() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.gh_lists(&[("MERGED", &f.head(&wt))]);
    let entry = automatic(f.assess(&wt, 0));
    f.commit(&wt, "new-work.txt");

    let error = f.remove(&entry.action, false).unwrap_err();
    assert!(matches!(error, RemoveError::Changed { .. }), "{error}");
    assert_eq!(error.suggestion_reason(), None);
    assert!(wt.join("new-work.txt").exists());
    assert!(f.branch_exists("feat"));
}

#[test]
fn removal_refuses_a_worktree_with_new_changes() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.gh_lists(&[("MERGED", &f.head(&wt))]);
    let entry = automatic(f.assess(&wt, 0));
    fs::write(wt.join("notes.txt"), "work").unwrap();

    let error = f.remove(&entry.action, false).unwrap_err();
    assert!(matches!(error, RemoveError::Dirty(_)), "{error}");
    assert_eq!(error.suggestion_reason(), Some(Reason::UncommittedChanges));
    assert!(wt.join("notes.txt").exists());
}

#[test]
fn a_branch_that_moved_is_kept() {
    let f = Fixture::new();
    let first = f.head(&f.main);
    f.git(&f.main, &["branch", "old", &first]);
    let second = f.commit(&f.main, "second");

    let outcome = delete_branch_at_head(&f.runner, &f.main, "old", &second);
    assert!(matches!(outcome, BranchOutcome::Kept(_)), "{outcome:?}");
    assert!(f.branch_exists("old"));
    assert_eq!(
        delete_branch_at_head(&f.runner, &f.main, "old", &first),
        BranchOutcome::Deleted
    );
    assert!(!f.branch_exists("old"));
    assert!(matches!(
        delete_branch_at_head(&f.runner, &f.main, "old", &first),
        BranchOutcome::Kept(_)
    ));
}

#[test]
fn dry_run_checks_and_measures_but_changes_nothing() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.gh_lists(&[("MERGED", &f.head(&wt))]);
    let entry = automatic(f.assess(&wt, 0));
    fs::remove_file(&f.git_log).unwrap();

    let removal = f.remove(&entry.action, true).unwrap();
    assert!(removal.dry_run);
    assert!(removal.bytes > 0);
    assert_eq!(removal.branch, BranchOutcome::NotChanged);
    assert!(wt.join(".git").is_file());
    assert!(f.branch_exists("feat"));
    let calls = f.git_calls();
    assert!(!calls.is_empty());
    for call in calls {
        let subcommand = call.split_whitespace().nth(2).unwrap();
        assert!(
            ["rev-parse", "symbolic-ref", "status", "ls-files"].contains(&subcommand),
            "dry run ran: git {call}"
        );
    }
}

#[test]
fn git_refusal_is_an_error_that_the_engine_turns_into_a_suggestion() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    let origin = f.root.join("origin.git");
    f.git(
        &wt,
        &["submodule", "add", "-q", origin.to_str().unwrap(), "sub"],
    );
    f.git(&wt, &["commit", "-q", "-m", "submodule"]);
    f.git(&wt, &["push", "-q", "origin", "feat"]);
    f.gh_lists(&[("MERGED", &f.head(&wt))]);
    let entry = automatic(f.assess(&wt, 0));

    let error = f.remove(&entry.action, false).unwrap_err();
    assert!(matches!(error, RemoveError::Refused { .. }), "{error}");
    assert_eq!(error.suggestion_reason(), Some(Reason::GitRefused));
    assert!(wt.join(".git").is_file());
    assert!(f.branch_exists("feat"));
}

#[test]
fn a_main_checkout_is_never_assessed_or_removed() {
    let f = Fixture::new();
    f.worktree("feat");
    f.gh_lists(&[("MERGED", &f.head(&f.main))]);

    assert_eq!(f.assess(&f.main, OLD), Verdict::Nothing);
    let action = Action::RemoveWorktree {
        repository: f.main.clone(),
        worktree: f.main.clone(),
        branch: "main".into(),
        head: f.head(&f.main),
        delete_branch: true,
    };
    let error = f.remove(&action, false).unwrap_err();
    assert!(matches!(error, RemoveError::MainCheckout(_)), "{error}");
    assert!(f.main.join(".git").is_dir());
    assert!(f.gh_calls().is_empty());
}

#[test]
fn a_detached_head_is_never_automatic_and_needs_no_gh() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    let head = f.head(&wt);
    f.git(&wt, &["checkout", "-q", "--detach"]);
    f.gh_lists(&[("MERGED", &head)]);

    assert_eq!(f.assess(&wt, 0), Verdict::Nothing);
    let suggestion = suggested(f.assess(&wt, OLD));
    assert_eq!(suggestion.reason, Reason::NoPullRequest);
    assert_eq!(suggestion.action, None);
    assert!(suggestion.hint.is_some());
    assert!(f.gh_calls().is_empty());
}

#[test]
fn a_locked_worktree_is_kept() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.git(&f.main, &["worktree", "lock", wt.to_str().unwrap()]);
    f.gh_lists(&[("MERGED", &f.head(&wt))]);

    assert_eq!(f.assess(&wt, OLD), Verdict::Nothing);
}

#[test]
fn a_worktree_with_a_local_remote_is_a_suggestion_after_thirty_days() {
    let f = Fixture::new();
    let origin = f.root.join("origin.git");
    f.git(
        &f.main,
        &["remote", "set-url", "origin", origin.to_str().unwrap()],
    );
    let wt = f.worktree("feat");
    f.gh_lists(&[("MERGED", &f.head(&wt))]);

    assert_eq!(f.assess(&wt, 29), Verdict::Nothing);
    assert_eq!(suggested(f.assess(&wt, 30)).reason, Reason::LocalRemote);
    assert!(f.gh_calls().is_empty());
}

#[test]
fn an_unknown_age_is_never_an_automatic_removal() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    f.gh_lists(&[("MERGED", &f.head(&wt))]);
    let now: Timestamp = NOW.parse().unwrap();
    let mut unreadable = item(&wt, 0, now);
    unreadable.unreadable = true;

    let verdict = Assessor::new(&f.runner, &Config::default(), now)
        .unwrap()
        .assess(&unreadable)
        .unwrap();
    assert_eq!(suggested(verdict).reason, Reason::AgeUnknown);
}

#[test]
fn link_finds_the_main_repository_of_checkout_and_bare_layouts() {
    let f = Fixture::new();
    let wt = f.worktree("feat");
    let link = Link::read(&wt).unwrap().unwrap();
    assert_eq!(link.worktree, wt);
    assert_eq!(link.repository, f.main);
    assert_eq!(Link::read(&f.main).unwrap(), None);

    let bare = f.root.join("bare.git");
    f.git(
        &f.root,
        &[
            "clone",
            "-q",
            "--bare",
            f.root.join("origin.git").to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    let bare_wt = f.root.join("bare-wt");
    f.git(
        &bare,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "topic",
            bare_wt.to_str().unwrap(),
        ],
    );
    assert_eq!(Link::read(&bare_wt).unwrap().unwrap().repository, bare);

    // A copy has a .git file, but the main repository does not know it.
    let copy = f.root.join("copy");
    fs::create_dir(&copy).unwrap();
    fs::copy(wt.join(".git"), copy.join(".git")).unwrap();
    assert!(matches!(
        Link::read(&copy),
        Err(WorktreeError::NotLinked { .. })
    ));
}

#[test]
fn a_submodule_and_a_symbolic_link_are_not_worktrees() {
    let f = Fixture::new();
    let origin = f.root.join("origin.git");
    f.git(
        &f.main,
        &["submodule", "add", "-q", origin.to_str().unwrap(), "sub"],
    );
    assert!(f.main.join("sub/.git").is_file());
    assert!(matches!(
        Link::read(&f.main.join("sub")),
        Err(WorktreeError::NotLinked { .. })
    ));

    let wt = f.worktree("feat");
    let link = f.root.join("link");
    std::os::unix::fs::symlink(&wt, &link).unwrap();
    assert!(matches!(
        Link::read(&link),
        Err(WorktreeError::NotLinked { .. })
    ));
}

#[test]
fn repository_names_lists_branches_and_worktree_directories() {
    let f = Fixture::new();
    f.worktree("feat");
    f.worktree("fix-bug");
    f.git(&f.main, &["branch", "no-worktree"]);

    let names = repository_names(&f.runner, &f.main).unwrap();
    let branches: Vec<&str> = names.branches.iter().map(String::as_str).collect();
    assert_eq!(branches, ["feat", "fix-bug", "main", "no-worktree"]);
    let worktrees: Vec<&str> = names.worktrees.iter().map(String::as_str).collect();
    assert_eq!(worktrees, ["feat", "fix-bug", "main"]);
}

#[test]
fn another_action_is_refused() {
    let f = Fixture::new();
    let action = Action::GoCleanCache;
    assert!(matches!(
        f.remove(&action, false),
        Err(RemoveError::NotWorktreeAction)
    ));
    assert!(f.git_calls().is_empty());
}

fn facts(prs: Prs) -> Facts {
    Facts {
        head: OTHER_OID.to_owned(),
        branch: Some("feat".to_owned()),
        local_work: None,
        unpushed: false,
        prs,
    }
}

#[test]
fn decide_waits_the_limit_of_the_pull_request_state() {
    let limits = AgeLimits::default();
    let no_remote = facts(Prs::NoRemote);
    assert_eq!(decide(&no_remote, Some(29), &limits), Rule::Nothing);
    assert_eq!(
        decide(&no_remote, Some(30), &limits),
        Rule::Suggest(Reason::NoRemote)
    );
    assert_eq!(
        decide(&no_remote, None, &limits),
        Rule::Suggest(Reason::NoRemote)
    );
    let unknown = facts(Prs::Lookup(PrLookup::Unknown("offline".into())));
    assert_eq!(
        decide(&unknown, Some(OLD as u64), &limits),
        Rule::Suggest(Reason::PullRequestUnknown)
    );
}
