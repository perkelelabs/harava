//! Integration tests for graceful `SIGTERM` handling in the real `harava`
//! binary: stopping while an external remover (`podman` or `go`) hangs must
//! kill its process group, preserve remaining state, keep `--apply` from
//! flipping mode, and emit valid `RemovalReport` JSON (or exit 143 without
//! `--json`).

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use harava::report::{PendingReport, ProgressEvent, RemovalReport, Status};
use rustix::process::{Pid, Signal, kill_process};
use tempfile::TempDir;

const GO_README: &str = "This directory holds cached build artifacts from the Go build command.\n";

struct Sandbox {
    _dir: TempDir,
    base: PathBuf,
    home: PathBuf,
    bin: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = dir.path().canonicalize().unwrap();
        let home = base.join("home");
        let bin = base.join("bin");
        fs::create_dir_all(home.join("tmp")).unwrap();
        fs::create_dir_all(home.join(".config/harava")).unwrap();
        fs::create_dir_all(&bin).unwrap();

        fs::write(
            home.join(".config/harava/config.json"),
            r#"{
              "mode": "dry-run",
              "roots": [{"path": "~/tmp", "policy": "all"}],
              "go_cache_limit": "4K"
            }"#,
        )
        .unwrap();

        // A 64K Go build cache whose `go clean -cache` hangs with a background
        // child so we can test stopping `harava approve --apply`.
        let cache = home.join(".cache/go-build");
        fs::create_dir_all(cache.join("0a")).unwrap();
        fs::write(cache.join("README"), GO_README).unwrap();
        fs::write(cache.join("0a/0a1b-d"), vec![7u8; 64 << 10]).unwrap();
        let go_pid = base.join("go_clean.pid");
        let go_child_pid = base.join("go_child.pid");
        let go = bin.join("go");
        fs::write(
            &go,
            format!(
                r#"#!/bin/sh
case "$*" in
  "env GOCACHE") echo "{cache}" ;;
  "env GOMODCACHE") echo "{modcache}" ;;
  "clean -cache")
    echo $$ > "{go_pid}"
    sleep 30 &
    echo $! > "{go_child_pid}"
    exec sleep 30
    ;;
  *) exit 2 ;;
esac
"#,
                cache = cache.display(),
                modcache = home.join("go/pkg/mod").display(),
                go_pid = go_pid.display(),
                go_child_pid = go_child_pid.display(),
            ),
        )
        .unwrap();
        fs::set_permissions(&go, fs::Permissions::from_mode(0o755)).unwrap();

        // Three old stopped containers (their age comes from FinishedAt JSON,
        // so `harava scan` suggests all three immediately). c1 removes fast,
        // c2 hangs on `podman container rm` with a child process, c3 stays
        // unstarted.
        let c1 = "1".repeat(64);
        let c2 = "2".repeat(64);
        let c3 = "3".repeat(64);
        let img = "a".repeat(64);
        let containers_json = format!(
            "[{}, {}, {}]",
            stopped_container(&c1, "app-one", &img),
            stopped_container(&c2, "app-two", &img),
            stopped_container(&c3, "app-three", &img),
        );
        let containers_file = base.join("containers.json");
        fs::write(&containers_file, &containers_json).unwrap();
        let podman_pid = base.join("podman_rm.pid");
        let podman_child_pid = base.join("podman_child.pid");
        let podman_log = base.join("podman.log");
        let store = base.join("storage");
        let podman = bin.join("podman");
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{podman_log}"
case "$*" in
  "info --format json")
    printf '{{"host":{{"security":{{"rootless":true}},"serviceIsRemote":false}},"store":{{"graphRoot":"%s","graphDriverName":"overlay","volumePath":"%s/volumes","imageStore":{{"number":0}}}}}}\n' "{store}" "{store}"
    ;;
  "image ls --format json"|"volume ls --format json")
    printf '[]\n'
    ;;
  "ps --all --quiet --no-trunc")
    printf '%s\n%s\n%s\n' "{c1}" "{c2}" "{c3}"
    ;;
  "container inspect --size --format json -- "*)
    /usr/bin/cat "{containers_file}"
    ;;
  "system df --format json")
    printf '[]\n'
    ;;
  "container rm -- {c1}")
    exit 0
    ;;
  "container rm -- {c2}")
    echo $$ > "{podman_pid}"
    sleep 30 &
    echo $! > "{podman_child_pid}"
    exec sleep 30
    ;;
  "container rm -- {c3}")
    exit 0
    ;;
  *)
    echo "unexpected podman args: $*" >&2
    exit 2
    ;;
esac
"#,
            podman_log = podman_log.display(),
            store = store.display(),
            containers_file = containers_file.display(),
            podman_pid = podman_pid.display(),
            podman_child_pid = podman_child_pid.display(),
        );
        fs::write(&podman, script).unwrap();
        fs::set_permissions(&podman, fs::Permissions::from_mode(0o755)).unwrap();

        Self {
            _dir: dir,
            base,
            home,
            bin,
        }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_harava"));
        cmd.args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .stdin(Stdio::null());
        cmd
    }

    fn status(&self) -> Status {
        let out = self.cmd(&["status"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn pending(&self) -> PendingReport {
        let out = self.cmd(&["pending", "--json"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn wait_for_file(&self, name: &str) -> String {
        let path = self.base.join(name);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = fs::read_to_string(&path)
                && !text.trim().is_empty()
            {
                return text.trim().to_owned();
            }
            assert!(Instant::now() < deadline, "timeout waiting for {path:?}");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn stopped_container(id: &str, name: &str, image: &str) -> String {
    format!(
        r#"{{"Id":"{id}","Created":"2020-01-01T00:00:00Z","Path":"/bin/sh","State":{{"Status":"exited","Running":false,"StartedAt":"2020-01-01T01:00:00Z","FinishedAt":"2020-01-01T02:00:00Z"}},"Image":"{image}","ImageName":"docker.io/library/alpine:3.20","Name":"{name}","IsInfra":false,"Mounts":[],"Config":{{"Labels":{{}}}},"SizeRw":4096,"SizeRootFs":7004096}}"#
    )
}

fn is_stopped(pid: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let stopped = match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat.rsplit(") ").next().is_some_and(|s| s.starts_with('Z')),
            Err(_) => true,
        };
        if stopped || Instant::now() >= deadline {
            return stopped;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn config_mode(home: &Path) -> String {
    let text = fs::read_to_string(home.join(".config/harava/config.json")).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    value["mode"].as_str().unwrap().to_owned()
}

fn suggestion_id(status: &Status, name: &str) -> String {
    status
        .suggestions
        .iter()
        .find(|s| s.subject.name == name)
        .unwrap_or_else(|| panic!("no suggestion named {name}: {:?}", status.suggestions))
        .subject
        .id
        .to_string()
}

#[test]
fn sigterm_stops_hanging_podman_and_outputs_stopped_json_report() {
    let sb = Sandbox::new();
    let out = sb.cmd(&["scan"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let status = sb.status();
    let id1 = suggestion_id(&status, "app-one");
    let id2 = suggestion_id(&status, "app-two");
    let id3 = suggestion_id(&status, "app-three");

    let mut child = sb
        .cmd(&["remove", &id1, &id2, &id3, "--json", "--progress"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let stderr = child.stderr.take().unwrap();
    let progress_thread = thread::spawn(move || {
        BufReader::new(stderr)
            .lines()
            .map(|l| l.unwrap())
            .collect::<Vec<_>>()
    });

    let podman_pid = sb.wait_for_file("podman_rm.pid");
    let grandchild_pid = sb.wait_for_file("podman_child.pid");

    kill_process(Pid::from_child(&child), Signal::TERM).unwrap();

    let output = child.wait_with_output().unwrap();
    let stderr_lines = progress_thread.join().unwrap();

    assert!(
        output.status.success(),
        "expected exit 0 with --json: {output:?}"
    );
    let report: RemovalReport = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report.stopped, "{report:?}");
    assert_eq!(report.removed_count, 1, "{report:?}");
    assert_eq!(report.remaining_count, 1, "{report:?}");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert_eq!(report.failed[0].name, "app-two");
    assert!(
        report.failed[0]
            .why
            .contains("stopped before removal finished"),
        "{report:?}"
    );

    // Progress events on stderr were valid NDJSON covering app-one and app-two.
    let events: Vec<ProgressEvent> = stderr_lines
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 4, "{events:?}");
    assert_eq!(events[0].current.as_deref(), Some("app-one"));
    assert_eq!(events[2].current.as_deref(), Some("app-two"));
    assert_eq!(events[3].done, 2);
    assert_eq!(events[3].total, 3);
    assert_eq!(events[3].removed_count, 1);
    assert_eq!(events[3].failed_count, 1);

    // Only completed item (app-one) left suggestions; app-two and app-three stay.
    let after = sb.status();
    let mut names: Vec<&str> = after
        .suggestions
        .iter()
        .map(|s| s.subject.name.as_str())
        .collect();
    names.sort();
    assert_eq!(names, ["app-three", "app-two"]);

    // app-three was never passed to `podman container rm`.
    let podman_log = fs::read_to_string(sb.base.join("podman.log")).unwrap_or_default();
    assert!(
        !podman_log.contains(&format!("container rm -- {}", "3".repeat(64))),
        "{podman_log}"
    );

    // Both the fake podman and its child process must be stopped.
    assert!(is_stopped(&podman_pid), "podman {podman_pid} still runs");
    assert!(
        is_stopped(&grandchild_pid),
        "grandchild {grandchild_pid} still runs"
    );
}

#[test]
fn sigterm_stops_approve_apply_without_flipping_mode_and_exits_143_in_terminal() {
    let sb = Sandbox::new();
    let out = sb.cmd(&["clean", "--dry-run"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let pending = sb.pending();
    assert_eq!(pending.count, 1, "{pending:?}");
    let plan_id = pending.plan_id.unwrap();

    // 1. `approve --apply --json --progress`: SIGTERM stops hanging `go clean`,
    // preserves the pending plan, does NOT flip mode to apply, and exits 0.
    let child = sb
        .cmd(&[
            "approve",
            "--plan",
            &plan_id,
            "--apply",
            "--json",
            "--progress",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let go_pid = sb.wait_for_file("go_clean.pid");
    let go_child_pid = sb.wait_for_file("go_child.pid");
    kill_process(Pid::from_child(&child), Signal::TERM).unwrap();

    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: RemovalReport = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report.stopped, "{report:?}");
    assert_eq!(report.removed_count, 0, "{report:?}");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert!(report.notes.is_empty(), "{report:?}");
    assert_eq!(config_mode(&sb.home), "dry-run");
    assert_eq!(sb.pending().count, 1);
    assert!(is_stopped(&go_pid));
    assert!(is_stopped(&go_child_pid));

    // 2. Without --json, terminal mode prints "Stopped." and exits 143.
    let status = sb.status();
    let id1 = suggestion_id(&status, "app-one");
    let id2 = suggestion_id(&status, "app-two");
    let id3 = suggestion_id(&status, "app-three");
    let child = sb
        .cmd(&["remove", &id1, &id2, &id3])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let _podman_pid = sb.wait_for_file("podman_rm.pid");
    let grandchild_pid = sb.wait_for_file("podman_child.pid");
    kill_process(Pid::from_child(&child), Signal::TERM).unwrap();

    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(143), "{stdout}");
    assert!(stdout.contains("Stopped. 1 item remaining."), "{stdout}");
    assert!(is_stopped(&grandchild_pid));
}
