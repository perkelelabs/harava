//! Runs external commands (`gh`, `git`, `podman`, `go`) with captured output.
//!
//! All external commands go through a [`Runner`], so that a test can put fake
//! commands first in `PATH` with [`Runner::with_path`]. A test never runs the
//! real `gh`, `podman` or `go`.

use std::ffi::OsString;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// The git variables that select one repository, as `git rev-parse
/// --local-env-vars` lists them. A command inherits none of them. Thus,
/// when a git hook or `git rebase --exec` starts harava, `git -C <dir>`
/// examines `<dir>`, not the repository of the caller.
pub const GIT_REPOSITORY_VARIABLES: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// Runs commands with the environment of harava plus the overrides, without
/// the [`GIT_REPOSITORY_VARIABLES`].
#[derive(Debug, Clone, Default)]
pub struct Runner {
    env: Vec<(OsString, OsString)>,
}

impl Runner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets `PATH` for all commands. The program is looked up in this `PATH`.
    pub fn with_path(self, path: impl Into<OsString>) -> Self {
        self.with_env("PATH", path)
    }

    /// Sets an environment variable for all commands.
    pub fn with_env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Runs the command and returns its output, also when the exit status is
    /// not zero. Standard input is empty.
    pub fn run(&self, cmd: &Cmd) -> Result<Output, RunError> {
        let mut command = self.command(cmd);
        let mut child = spawn(&mut command).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => RunError::NotFound(cmd.program.clone()),
            _ => RunError::Spawn {
                command: cmd.display(),
                source,
            },
        })?;
        let stdout = read_in_thread(child.stdout.take());
        let stderr = read_in_thread(child.stderr.take());
        let status = wait(&mut child, cmd.timeout).map_err(|source| RunError::Spawn {
            command: cmd.display(),
            source,
        })?;
        let Some(status) = status else {
            return Err(RunError::TimedOut {
                command: cmd.display(),
                after: cmd.timeout.unwrap_or_default(),
            });
        };
        Ok(Output {
            code: status.code(),
            stdout: stdout.join().unwrap_or_default(),
            stderr: stderr.join().unwrap_or_default(),
        })
    }

    fn command(&self, cmd: &Cmd) -> Command {
        let mut command = Command::new(&cmd.program);
        for name in GIT_REPOSITORY_VARIABLES {
            command.env_remove(name);
        }
        command
            .args(&cmd.args)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .envs(cmd.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &cmd.dir {
            command.current_dir(dir);
        }
        command
    }

    /// Runs the command and returns its standard output when the exit status
    /// is zero.
    pub fn run_ok(&self, cmd: &Cmd) -> Result<String, RunError> {
        let output = self.run(cmd)?;
        if output.success() {
            Ok(output.stdout)
        } else {
            Err(RunError::Failed {
                command: cmd.display(),
                code: output.code,
                stderr: output.stderr.trim().to_owned(),
            })
        }
    }
}

/// Spawns the command. Tries again a few times when the program file is busy
/// (ETXTBSY): this happens when another thread forks at the time a script
/// is written, for example a fake command in a test.
fn spawn(command: &mut Command) -> std::io::Result<Child> {
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 5 =>
            {
                attempts += 1;
                thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

fn read_in_thread(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Waits for the child. Returns `None` when the timeout ends first; then the
/// child is killed.
fn wait(
    child: &mut Child,
    timeout: Option<Duration>,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    let Some(timeout) = timeout else {
        return child.wait().map(Some);
    };
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// One command line.
#[derive(Debug, Clone)]
pub struct Cmd {
    program: String,
    args: Vec<OsString>,
    dir: Option<PathBuf>,
    env: Vec<(OsString, OsString)>,
    timeout: Option<Duration>,
}

impl Cmd {
    pub fn new(program: &str) -> Self {
        Self {
            program: program.to_owned(),
            args: Vec::new(),
            dir: None,
            env: Vec::new(),
            timeout: None,
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I: IntoIterator<Item = A>, A: Into<OsString>>(mut self, args: I) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir = Some(dir.into());
        self
    }

    /// Sets an environment variable for this command only, for example
    /// `GH_TOKEN`.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Kills the command when it runs longer than `timeout`.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// The command line for messages. Environment values are not shown,
    /// because they can hold a token.
    pub fn display(&self) -> String {
        let mut line = self.program.clone();
        for arg in &self.args {
            line.push(' ');
            line.push_str(&arg.to_string_lossy());
        }
        line
    }
}

/// The result of a command that ran to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// `None` when a signal stopped the command.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("{0} is not installed or not in PATH")]
    NotFound(String),
    #[error("cannot run {command}: {source}")]
    Spawn {
        command: String,
        source: std::io::Error,
    },
    #[error("{command} did not stop in {after:?}")]
    TimedOut { command: String, after: Duration },
    #[error("{command} failed (exit code {code:?}): {stderr}")]
    Failed {
        command: String,
        code: Option<i32>,
        stderr: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{exec_tempdir, write_script};

    #[test]
    fn a_fake_command_in_path_is_used_and_its_output_captured() {
        let dir = exec_tempdir();
        write_script(
            dir.path(),
            "gh",
            "echo \"args: $*\"\necho \"token: $GH_TOKEN\" >&2\nexit 3\n",
        );
        let runner = Runner::new().with_path(dir.path());
        let cmd = Cmd::new("gh").args(["pr", "list"]).env("GH_TOKEN", "t0k3n");
        let output = runner.run(&cmd).unwrap();
        assert_eq!(output.code, Some(3));
        assert_eq!(output.stdout, "args: pr list\n");
        assert_eq!(output.stderr, "token: t0k3n\n");
        let error = runner.run_ok(&cmd).unwrap_err();
        assert!(matches!(error, RunError::Failed { code: Some(3), .. }));
        assert_eq!(cmd.display(), "gh pr list");
    }

    #[test]
    fn run_ok_returns_stdout_and_uses_the_directory() {
        let dir = exec_tempdir();
        write_script(dir.path(), "where", "pwd\n");
        let work = exec_tempdir();
        let runner = Runner::new().with_path(dir.path());
        let stdout = runner
            .run_ok(&Cmd::new("where").current_dir(work.path()))
            .unwrap();
        assert_eq!(
            PathBuf::from(stdout.trim()).canonicalize().unwrap(),
            work.path().canonicalize().unwrap()
        );
    }

    /// A test cannot change the environment of its own process safely, thus
    /// it reads the changes that the runner makes for the child.
    #[test]
    fn a_command_inherits_no_git_repository_variable() {
        let runner = Runner::new().with_env("GIT_CEILING_DIRECTORIES", "/home");
        let command = runner.command(&Cmd::new("git").arg("status"));
        let changes: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(key, value)| {
                let text = |v: &std::ffi::OsStr| v.to_string_lossy().into_owned();
                (text(key), value.map(text))
            })
            .collect();
        for name in GIT_REPOSITORY_VARIABLES {
            assert!(
                changes.contains(&(name.to_owned(), None)),
                "{name} must be removed: {changes:?}"
            );
        }
        assert!(changes.contains(&("GIT_CEILING_DIRECTORIES".into(), Some("/home".into()))));
        assert!(GIT_REPOSITORY_VARIABLES.contains(&"GIT_DIR"));
    }

    #[test]
    fn a_missing_command_is_not_found() {
        let dir = exec_tempdir();
        let runner = Runner::new().with_path(dir.path());
        let error = runner.run(&Cmd::new("podman")).unwrap_err();
        assert!(matches!(error, RunError::NotFound(_)), "{error}");
    }

    #[test]
    fn a_slow_command_is_killed_at_the_timeout() {
        let dir = exec_tempdir();
        write_script(dir.path(), "slow", "exec sleep 10\n");
        let runner = Runner::new().with_path(format!("{}:/usr/bin:/bin", dir.path().display()));
        let started = Instant::now();
        let error = runner
            .run(&Cmd::new("slow").timeout(Duration::from_millis(200)))
            .unwrap_err();
        assert!(matches!(error, RunError::TimedOut { .. }), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
