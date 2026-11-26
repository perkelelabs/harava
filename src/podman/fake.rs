//! A fake `podman` command for tests. It answers each known command line
//! with canned output and writes each command line to a log. `PATH` has only
//! the directory of the fake, so that a test can never run the real podman.

use std::fs;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::run::Runner;
use crate::testutil::{exec_tempdir, write_script};

struct Answer {
    /// The command line after `podman`. A final `*` matches any rest.
    pattern: String,
    stdout: String,
    stderr: String,
    code: i32,
}

pub struct FakePodman {
    dir: TempDir,
    answers: Vec<Answer>,
}

impl FakePodman {
    pub fn new() -> Self {
        Self {
            dir: exec_tempdir(),
            answers: Vec::new(),
        }
    }

    /// A fake that answers `podman info` for a local podman.
    pub fn local() -> Self {
        Self::new().json("info --format json", info(Path::new("/var/empty")))
    }

    /// Answers the command line with JSON on standard output.
    pub fn json(mut self, pattern: &str, value: Value) -> Self {
        self.answers.push(Answer {
            pattern: pattern.to_owned(),
            stdout: format!("{value:#}\n"),
            stderr: String::new(),
            code: 0,
        });
        self
    }

    /// Answers the command line with text on standard output.
    pub fn text(mut self, pattern: &str, stdout: &str) -> Self {
        self.answers.push(Answer {
            pattern: pattern.to_owned(),
            stdout: stdout.to_owned(),
            stderr: String::new(),
            code: 0,
        });
        self
    }

    /// Answers the command line with no output and exit code 0.
    pub fn ok(self, pattern: &str) -> Self {
        self.text(pattern, "")
    }

    /// Answers the command line with an error message and an exit code.
    pub fn fail(mut self, pattern: &str, code: i32, stderr: &str) -> Self {
        self.answers.push(Answer {
            pattern: pattern.to_owned(),
            stdout: String::new(),
            stderr: format!("{stderr}\n"),
            code,
        });
        self
    }

    /// Writes the script and returns a runner whose `PATH` has only the
    /// fake.
    pub fn runner(&self) -> Runner {
        let dir = self.dir.path();
        let mut script = format!("printf '%s\\n' \"$*\" >> '{}'\n", self.log_path().display());
        // harava must not give podman a connection to a remote service.
        script.push_str(
            "if [ -n \"${CONTAINER_HOST+x}${CONTAINER_CONNECTION+x}\" ]; then\n  \
             echo 'Error: the fake got a remote connection variable' >&2; exit 125\nfi\n",
        );
        script.push_str("case \"$*\" in\n");
        for (index, answer) in self.answers.iter().enumerate() {
            let stdout = dir.join(format!("stdout-{index}"));
            let stderr = dir.join(format!("stderr-{index}"));
            fs::write(&stdout, &answer.stdout).unwrap();
            fs::write(&stderr, &answer.stderr).unwrap();
            let pattern = match answer.pattern.strip_suffix('*') {
                Some(prefix) => format!("'{prefix}'*"),
                None => format!("'{}'", answer.pattern),
            };
            script.push_str(&format!(
                "  {pattern}) /bin/cat '{}'; /bin/cat '{}' >&2; exit {} ;;\n",
                stdout.display(),
                stderr.display(),
                answer.code
            ));
        }
        script.push_str(
            "  *) echo \"Error: the fake has no answer for: $*\" >&2; exit 125 ;;\nesac\n",
        );
        write_script(dir, "podman", &script);
        Runner::new().with_path(dir)
    }

    /// The directory of the fake script, for a `PATH` with more fakes.
    pub fn bin_dir(&self) -> &Path {
        self.dir.path()
    }

    fn log_path(&self) -> PathBuf {
        self.dir.path().join("log")
    }

    /// The command lines that ran, in order.
    pub fn log(&self) -> Vec<String> {
        fs::read_to_string(self.log_path())
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

// JSON in the shape of the podman 4 output, with generic names and IDs.

/// A full podman ID made of one character.
pub fn id(c: char) -> String {
    c.to_string().repeat(64)
}

/// RFC 3339, as `podman container inspect` writes times.
pub fn rfc3339(time: Timestamp) -> String {
    time.to_string()
}

/// A fake that answers the commands of `Inventory::load`. The image storage
/// is `<base>/storage`.
pub fn podman(base: &Path, images: Value, containers: Value, volumes: Value) -> FakePodman {
    let ids: Vec<&str> = containers
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["Id"].as_str().unwrap())
        .collect();
    let ps = ids.iter().map(|id| format!("{id}\n")).collect::<String>();
    FakePodman::new()
        .json("info --format json", info(base))
        .json("volume ls --format json", volumes)
        .json("image ls --format json", images)
        .text("ps --all --quiet --no-trunc", &ps)
        .json("container inspect --size --format json -- *", containers)
}

pub fn info(base: &Path) -> Value {
    let root = base.join("storage");
    json!({
        "host": {"security": {"rootless": true}, "serviceIsRemote": false},
        "store": {
            "graphRoot": root,
            "graphDriverName": "overlay",
            "volumePath": root.join("volumes"),
            "imageStore": {"number": 2},
        },
    })
}

/// An image with names. Each repository of a name gets a digest.
pub fn image(id: &str, names: &[&str], containers: u64) -> Value {
    let digests: Vec<String> = names
        .iter()
        .map(|name| {
            let (path, last) = name.rsplit_once('/').unwrap_or(("", name));
            let repository = last.split(':').next().unwrap();
            let prefix = if path.is_empty() {
                String::new()
            } else {
                format!("{path}/")
            };
            format!("{prefix}{repository}@sha256:{}", self::id('f'))
        })
        .collect();
    json!({
        "Id": id,
        "ParentId": "",
        "RepoTags": names,
        "RepoDigests": digests,
        "Size": 7000000,
        "SharedSize": 0,
        "VirtualSize": 7000000,
        "Labels": {},
        "Containers": containers,
        "Names": names,
        "Digest": format!("sha256:{}", self::id('f')),
        "History": [],
        "Created": 1795000000,
        "CreatedAt": "2026-11-18T08:26:40Z",
    })
}

pub fn dangling_image(id: &str) -> Value {
    json!({
        "Id": id,
        "ParentId": "",
        "RepoTags": null,
        "RepoDigests": [],
        "Size": 1000000,
        "SharedSize": 0,
        "VirtualSize": 1000000,
        "Labels": {},
        "Containers": 0,
        "Dangling": true,
        "Digest": format!("sha256:{}", self::id('e')),
        "History": ["localhost/myapp:old"],
        "Created": 1795000000,
        "CreatedAt": "2026-11-18T08:26:40Z",
    })
}

/// A container in the shape of `podman container inspect --size`. The
/// newest of its times is `stopped`.
pub fn container(
    id: &str,
    name: &str,
    state: &str,
    image: &str,
    mounts: Value,
    stopped: Timestamp,
) -> Value {
    let started = stopped - jiff::SignedDuration::from_hours(2);
    let created = started - jiff::SignedDuration::from_hours(1);
    json!({
        "Id": id,
        "Created": rfc3339(created),
        "Path": "/bin/sh",
        "State": {
            "Status": state,
            "Running": state == "running",
            // Podman writes local times with an offset.
            "StartedAt": started.display_with_offset(jiff::tz::offset(2)).to_string(),
            "FinishedAt": rfc3339(stopped),
        },
        "Image": image,
        "ImageName": "docker.io/library/alpine:3.20",
        "Name": name,
        "IsInfra": false,
        "Mounts": mounts,
        "Config": {"Labels": {}},
        "SizeRw": 4096,
        "SizeRootFs": 7004096,
    })
}

/// A node container of a kind cluster.
pub fn kind_node(id: &str, cluster: &str, state: &str, image: &str, mounts: Value) -> Value {
    let mut node = container(
        id,
        &format!("{cluster}-control-plane"),
        state,
        image,
        mounts,
        "2026-11-04T14:24:08Z".parse().unwrap(),
    );
    node["State"]["FinishedAt"] = json!("0001-01-01T00:00:00Z");
    node["Config"]["Labels"] = json!({
        "io.x-k8s.kind.cluster": cluster,
        "io.x-k8s.kind.role": "control-plane",
    });
    node
}

pub fn bind_mount(source: &str) -> Value {
    json!({"Type": "bind", "Source": source, "Destination": "/src", "Options": ["rbind"], "RW": true})
}

pub fn volume_mount(name: &str, base: &Path) -> Value {
    json!({
        "Type": "volume",
        "Name": name,
        "Source": base.join(name).join("_data"),
        "Destination": "/data",
        "Driver": "local",
        "RW": true,
    })
}

pub fn volume(name: &str, mount_point: &Path, anonymous: bool) -> Value {
    json!({
        "Name": name,
        "Driver": "local",
        "Mountpoint": mount_point,
        "CreatedAt": "2026-11-01T10:00:00.5+02:00",
        "Labels": {},
        "Scope": "local",
        "Options": {},
        "Anonymous": anonymous,
        "MountCount": 0,
        "NeedsCopyUp": true,
        "LockNumber": 1,
    })
}
