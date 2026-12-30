//! Runs external commands (`gh`, `git`, `podman`, `go`) with captured output.
//!
//! All external commands go through a [`Runner`], so that a test can put fake
//! commands first in `PATH` with [`Runner::with_path`]. A test never runs the
//! real `gh`, `podman` or `go`.

use std::ffi::OsString;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

use crate::stop::StopFlag;

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const INTERRUPT_GRACE: Duration = Duration::from_secs(2);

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
    stop: StopFlag,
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

    /// Sets the stop flag that interrupts running commands and their process
    /// groups.
    pub fn with_stop(mut self, stop: StopFlag) -> Self {
        self.stop = stop;
        self
    }

    pub fn stop(&self) -> &StopFlag {
        &self.stop
    }

    /// Runs the command and returns its output, also when the exit status is
    /// not zero. Standard input is empty.
    ///
    /// The command runs in a new process group. At the timeout, harava kills
    /// the whole group, so that no child of the command runs on. When the stop
    /// flag is set, harava sends `SIGTERM` to the group, waits up to two
    /// seconds, and sends `SIGKILL` if any process still runs. The timeout
    /// and stop check also cover the output: when a child keeps the output
    /// open after the command stopped, the run ends at the timeout or stop.
    /// The new group also means that Ctrl+C in a terminal goes only to
    /// harava, which stops the group cleanly.
    pub fn run(&self, cmd: &Cmd) -> Result<Output, RunError> {
        if self.stop.is_requested() {
            return Err(RunError::Interrupted {
                command: cmd.display(),
            });
        }
        let mut command = self.command(cmd);
        let deadline = cmd.timeout.map(|timeout| Instant::now() + timeout);
        let mut child = spawn(&mut command).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => RunError::NotFound(cmd.program.clone()),
            _ => RunError::Spawn {
                command: cmd.display(),
                source,
            },
        })?;
        let group = Pid::from_child(&child);
        let (sender, receiver) = mpsc::channel();
        read_in_thread(Stream::Stdout, child.stdout.take(), sender.clone());
        read_in_thread(Stream::Stderr, child.stderr.take(), sender);
        let timed_out = || {
            // The group can still have members after the command stopped.
            let _ = kill_process_group(group, Signal::KILL);
            RunError::TimedOut {
                command: cmd.display(),
                after: cmd.timeout.unwrap_or_default(),
            }
        };
        let status =
            match wait(&mut child, deadline, &self.stop).map_err(|source| RunError::Spawn {
                command: cmd.display(),
                source,
            })? {
                WaitOutcome::Exited(status) => status,
                WaitOutcome::TimedOut => {
                    let error = timed_out();
                    let _ = child.wait();
                    return Err(error);
                }
                WaitOutcome::Interrupted => {
                    interrupt_process_group(group, Some(&mut child));
                    return Err(RunError::Interrupted {
                        command: cmd.display(),
                    });
                }
            };
        let (stdout, stderr) = match collect(&receiver, deadline, &self.stop) {
            CollectOutcome::Done(stdout, stderr) => (stdout, stderr),
            CollectOutcome::TimedOut => return Err(timed_out()),
            CollectOutcome::Interrupted => {
                interrupt_process_group(group, None);
                return Err(RunError::Interrupted {
                    command: cmd.display(),
                });
            }
        };
        Ok(Output {
            code: status.code(),
            stdout,
            stderr,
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
            .stderr(Stdio::piped())
            .process_group(0);
        for key in &cmd.env_remove {
            command.env_remove(key);
        }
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

#[derive(Debug, Clone, Copy)]
enum Stream {
    Stdout,
    Stderr,
}

/// Reads a pipe to its end in a thread, and sends the text. The thread is
/// not joined: when a child of the command keeps the pipe open, the thread
/// waits until that child stops, and the run does not wait for it.
fn read_in_thread(
    stream: Stream,
    pipe: Option<impl Read + Send + 'static>,
    sender: Sender<(Stream, String)>,
) {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = sender.send((stream, String::from_utf8_lossy(&bytes).into_owned()));
    });
}

enum WaitOutcome {
    Exited(std::process::ExitStatus),
    TimedOut,
    Interrupted,
}

enum CollectOutcome {
    Done(String, String),
    TimedOut,
    Interrupted,
}

/// The standard output and the standard error, polling every 20 ms so a stop
/// request interrupts a child that keeps the output open.
fn collect(
    receiver: &Receiver<(Stream, String)>,
    deadline: Option<Instant>,
    stop: &StopFlag,
) -> CollectOutcome {
    let (mut stdout, mut stderr) = (None, None);
    while stdout.is_none() || stderr.is_none() {
        let slice = match deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return CollectOutcome::TimedOut;
                }
                remaining.min(POLL_INTERVAL)
            }
            None => POLL_INTERVAL,
        };
        match receiver.recv_timeout(slice) {
            Ok((Stream::Stdout, text)) => stdout = Some(text),
            Ok((Stream::Stderr, text)) => stderr = Some(text),
            Err(RecvTimeoutError::Timeout) => {
                if stop.is_requested() {
                    return CollectOutcome::Interrupted;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    match stdout.zip(stderr) {
        Some((stdout, stderr)) => CollectOutcome::Done(stdout, stderr),
        None => CollectOutcome::TimedOut,
    }
}

/// Waits for the child, polling every 20 ms for a stop request or a timeout.
fn wait(
    child: &mut Child,
    deadline: Option<Instant>,
    stop: &StopFlag,
) -> std::io::Result<WaitOutcome> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(WaitOutcome::Exited(status));
        }
        if stop.is_requested() {
            return Ok(WaitOutcome::Interrupted);
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Ok(WaitOutcome::TimedOut);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Sends `SIGTERM` to the process group and waits up to [`INTERRUPT_GRACE`]
/// for the child and all members of the group to exit. Escalates to `SIGKILL`
/// if any process in the group still runs.
fn interrupt_process_group(group: Pid, mut child: Option<&mut Child>) {
    let _ = kill_process_group(group, Signal::TERM);
    let deadline = Instant::now() + INTERRUPT_GRACE;
    loop {
        if let Some(process) = child.as_deref_mut()
            && matches!(process.try_wait(), Ok(Some(_)) | Err(_))
        {
            child = None;
        }
        if child.is_none() && test_kill_process_group(group).is_err() {
            return;
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    let _ = kill_process_group(group, Signal::KILL);
    if let Some(process) = child {
        let _ = process.wait();
    }
}

/// One command line.
#[derive(Debug, Clone)]
pub struct Cmd {
    program: String,
    args: Vec<OsString>,
    dir: Option<PathBuf>,
    env: Vec<(OsString, OsString)>,
    env_remove: Vec<OsString>,
    timeout: Option<Duration>,
}

impl Cmd {
    pub fn new(program: &str) -> Self {
        Self {
            program: program.to_owned(),
            args: Vec::new(),
            dir: None,
            env: Vec::new(),
            env_remove: Vec::new(),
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

    /// Removes an environment variable for this command only, also when
    /// harava has it or a runner sets it.
    pub fn env_remove(mut self, key: impl Into<OsString>) -> Self {
        self.env_remove.push(key.into());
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
    #[error("{command} was stopped")]
    Interrupted { command: String },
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
    fn a_removed_variable_does_not_go_to_the_command() {
        let dir = exec_tempdir();
        write_script(
            dir.path(),
            "show",
            "echo \"host=${CONTAINER_HOST-unset}\"\n",
        );
        let runner = Runner::new()
            .with_path(dir.path())
            .with_env("CONTAINER_HOST", "ssh://example.invalid/run/podman.sock");
        let cmd = Cmd::new("show").env_remove("CONTAINER_HOST");
        assert_eq!(runner.run_ok(&cmd).unwrap(), "host=unset\n");
    }

    #[test]
    fn a_missing_command_is_not_found() {
        let dir = exec_tempdir();
        let runner = Runner::new().with_path(dir.path());
        let error = runner.run(&Cmd::new("podman")).unwrap_err();
        assert!(matches!(error, RunError::NotFound(_)), "{error}");
    }

    /// True when the process does not run any more: it is gone, or it is a
    /// zombie that waits for its parent.
    fn is_stopped(pid: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let stopped = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                Ok(stat) => stat.rsplit(") ").next().is_some_and(|s| s.starts_with('Z')),
                Err(_) => true,
            };
            if stopped || Instant::now() >= deadline {
                return stopped;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn the_timeout_kills_the_children_of_the_command_too() {
        let dir = exec_tempdir();
        let pid_file = dir.path().join("grandchild");
        write_script(
            dir.path(),
            "spawner",
            &format!(
                "sleep 5 &\necho $! > '{}'\nexec sleep 5\n",
                pid_file.display()
            ),
        );
        let runner = Runner::new().with_path(format!("{}:/usr/bin:/bin", dir.path().display()));
        let started = Instant::now();
        let error = runner
            .run(&Cmd::new("spawner").timeout(Duration::from_millis(300)))
            .unwrap_err();
        assert!(matches!(error, RunError::TimedOut { .. }), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        assert!(is_stopped(pid.trim()), "the grandchild {pid} runs on");
    }

    #[test]
    fn output_that_a_child_keeps_open_after_the_exit_ends_at_the_timeout() {
        let dir = exec_tempdir();
        write_script(dir.path(), "leaves", "sleep 5 &\necho done\n");
        let runner = Runner::new().with_path(format!("{}:/usr/bin:/bin", dir.path().display()));
        let started = Instant::now();
        let error = runner
            .run(&Cmd::new("leaves").timeout(Duration::from_millis(300)))
            .unwrap_err();
        assert!(matches!(error, RunError::TimedOut { .. }), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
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

    #[test]
    fn stop_flag_kills_slow_command_and_its_process_group() {
        let dir = exec_tempdir();
        let pid_file = dir.path().join("grandchild");
        write_script(
            dir.path(),
            "spawner",
            &format!(
                "sleep 10 &\necho $! > '{}'\nexec sleep 10\n",
                pid_file.display()
            ),
        );
        let stop = StopFlag::new();
        let trigger = stop.clone();
        let ready = pid_file.clone();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !std::fs::metadata(&ready).is_ok_and(|m| m.len() > 0) {
                assert!(Instant::now() < deadline, "child did not write {ready:?}");
                thread::sleep(Duration::from_millis(20));
            }
            trigger.request();
        });
        let runner = Runner::new()
            .with_path(format!("{}:/usr/bin:/bin", dir.path().display()))
            .with_stop(stop);
        let started = Instant::now();
        let error = runner.run(&Cmd::new("spawner")).unwrap_err();
        assert!(matches!(error, RunError::Interrupted { .. }), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        assert!(is_stopped(pid.trim()), "the grandchild {pid} runs on");
    }

    #[test]
    fn stop_flag_escalates_to_sigkill_when_child_ignores_sigterm() {
        let dir = exec_tempdir();
        let pid_file = dir.path().join("stubborn.pid");
        write_script(
            dir.path(),
            "stubborn",
            &format!(
                "set +e\ntrap '' TERM\necho $$ > '{}'\nwhile true; do sleep 1; done\n",
                pid_file.display()
            ),
        );
        let stop = StopFlag::new();
        let trigger = stop.clone();
        let ready = pid_file.clone();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !std::fs::metadata(&ready).is_ok_and(|m| m.len() > 0) {
                assert!(Instant::now() < deadline, "child did not write {ready:?}");
                thread::sleep(Duration::from_millis(20));
            }
            trigger.request();
        });
        let runner = Runner::new()
            .with_path(format!("{}:/usr/bin:/bin", dir.path().display()))
            .with_stop(stop);
        let started = Instant::now();
        let error = runner.run(&Cmd::new("stubborn")).unwrap_err();
        assert!(matches!(error, RunError::Interrupted { .. }), "{error}");
        assert!(
            started.elapsed() >= Duration::from_millis(1800)
                && started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        assert!(is_stopped(pid.trim()), "the stubborn process {pid} runs on");
    }
}
