//! The podman inventory: images, containers, volumes and the image storage,
//! from the JSON output of the podman CLI.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::Duration;

use jiff::Timestamp;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::PodmanError;
use crate::model::{UsageEntry, UsageKind};
use crate::run::{Cmd, Runner};

/// The label that kind puts on each node container. Its value is the name of
/// the cluster.
pub const KIND_LABEL: &str = "io.x-k8s.kind.cluster";

const LIST_TIMEOUT: Duration = Duration::from_secs(120);
/// `podman system df` measures all volumes, which can take minutes.
const DF_TIMEOUT: Duration = Duration::from_secs(600);

/// One image, from `podman image ls`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// The full image ID, 64 hex characters.
    pub id: String,
    /// Repository and tag, for example `docker.io/library/alpine:3.20`.
    /// Empty for a dangling image.
    pub names: Vec<String>,
    /// `repository@sha256:...` for each repository of the image.
    pub repo_digests: Vec<String>,
    /// Podman marks the image as dangling: it has no name, and no image is
    /// made from it. An image with no name that has child images is not
    /// dangling.
    pub dangling: bool,
    /// The number of containers that use the image, as podman counts them.
    pub containers: u64,
    /// The size that podman shows. It includes the layers that other images
    /// share, so a removal can free less.
    pub bytes: u64,
}

impl Image {
    /// A digest from a registry, so that `podman pull` can get the image
    /// again. An image that was built on this machine and never named for a
    /// registry has only `localhost/` digests.
    pub fn registry_digest(&self) -> Option<&str> {
        self.repo_digests
            .iter()
            .map(String::as_str)
            .find(|digest| !digest.starts_with("localhost/"))
    }

    /// The first name, or the short ID of a dangling image. A name from a
    /// pull by digest shows only 8 hex characters of the digest.
    pub fn display_name(&self) -> String {
        let Some(name) = self.names.first() else {
            return self.id.chars().take(12).collect();
        };
        match name.split_once("@sha256:") {
            Some((repository, digest)) => {
                format!("{repository}@sha256:{}", digest.get(..8).unwrap_or(digest))
            }
            None => name.clone(),
        }
    }
}

/// One container, from `podman container inspect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub id: String,
    pub name: String,
    /// The podman state: `running`, `paused`, `created`, `exited` and others.
    pub state: String,
    /// The full ID of the image of the container.
    pub image_id: String,
    pub labels: BTreeMap<String, String>,
    /// The infra container of a pod. It goes away with its pod.
    pub infra: bool,
    /// The size of the writable layer, which a removal frees.
    pub bytes: u64,
    /// The newest of the times when podman made, started or stopped the
    /// container.
    pub newest_time: Option<Timestamp>,
    pub mounts: Vec<Mount>,
}

impl Container {
    /// True when no process of the container runs. A state that harava does
    /// not know counts as running, so that harava does not touch it.
    pub fn is_stopped(&self) -> bool {
        matches!(
            self.state.as_str(),
            "created" | "configured" | "exited" | "stopped"
        )
    }

    /// The kind cluster of a kind node.
    pub fn kind_cluster(&self) -> Option<&str> {
        self.labels.get(KIND_LABEL).map(String::as_str)
    }

    pub fn uses_volume(&self, name: &str) -> bool {
        self.mounts
            .iter()
            .any(|mount| mount.kind == MountKind::Volume && mount.volume.as_deref() == Some(name))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountKind {
    Bind,
    Volume,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub kind: MountKind,
    /// The volume name, for a volume mount.
    pub volume: Option<String>,
    /// The path on the host.
    pub source: PathBuf,
}

/// One volume, from `podman volume ls`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub name: String,
    /// The directory with the content (`.../volumes/<name>/_data`).
    pub mount_point: PathBuf,
    /// The time when podman made the volume, as podman writes it.
    pub created: String,
    /// Podman made the volume for a container that did not give it a name.
    pub anonymous: bool,
    /// The `local` driver with no mount options: the content is a plain
    /// directory that harava can walk. Other volumes are always kept.
    pub plain: bool,
}

impl Volume {
    /// Podman marks the volume as anonymous, and its name is 64 hex
    /// characters.
    pub fn is_anonymous(&self) -> bool {
        self.anonymous && is_hex_id(&self.name)
    }
}

/// All podman objects of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    pub images: Vec<Image>,
    pub containers: Vec<Container>,
    pub volumes: Vec<Volume>,
    /// The directory with one subdirectory for each image, for example
    /// `~/.local/share/containers/storage/overlay-images`.
    pub image_records: PathBuf,
}

impl Inventory {
    /// Reads all objects. When one command fails, the whole inventory fails:
    /// without the complete list of containers, harava cannot tell which
    /// images and volumes are in use.
    pub fn load(runner: &Runner) -> Result<Self, PodmanError> {
        let info = local_info(runner)?;
        let volumes: Vec<RawVolume> =
            podman_json(runner, &["volume", "ls", "--format", "json"], LIST_TIMEOUT)?;
        Ok(Self {
            images: list_images(runner)?,
            containers: list_containers(runner)?,
            volumes: volumes.into_iter().map(Volume::from).collect(),
            image_records: info
                .store
                .graph_root
                .join(format!("{}-images", info.store.graph_driver_name)),
        })
    }

    /// The bind mount sources of the containers that run. The classifier
    /// keeps an item that one of them is in or contains.
    pub fn running_bind_sources(&self) -> Vec<PathBuf> {
        let mut sources: Vec<PathBuf> = self
            .containers
            .iter()
            .filter(|container| !container.is_stopped())
            .flat_map(|container| &container.mounts)
            .filter(|mount| mount.kind == MountKind::Bind)
            .map(|mount| mount.source.clone())
            .collect();
        sources.sort();
        sources.dedup();
        sources
    }

    /// The age of an image: the ctime of its directory in the image storage,
    /// which is the time of the pull or the build. Podman does not
    /// record the last use. `None` when the directory cannot be read.
    pub fn image_age(&self, id: &str) -> Option<Timestamp> {
        if !is_hex_id(id) {
            return None;
        }
        let meta = fs::symlink_metadata(self.image_records.join(id)).ok()?;
        Timestamp::new(meta.ctime(), meta.ctime_nsec() as i32).ok()
    }

    pub fn volume(&self, name: &str) -> Option<&Volume> {
        self.volumes.iter().find(|volume| volume.name == name)
    }
}

/// The total size of the images and of the volumes, from
/// `podman system df`, for "Where is the rest?". The caller shows an error
/// as a note.
pub fn usage(runner: &Runner) -> Result<Vec<UsageEntry>, PodmanError> {
    local_info(runner)?;
    let rows: Vec<RawDf> = podman_json(runner, &["system", "df", "--format", "json"], DF_TIMEOUT)?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let kind = match row.kind.as_str() {
                "Images" => UsageKind::PodmanImages,
                "Local Volumes" => UsageKind::PodmanVolumes,
                _ => return None,
            };
            Some(UsageEntry {
                kind,
                path: None,
                bytes: bytes(row.raw_size),
            })
        })
        .collect())
}

pub(super) fn list_images(runner: &Runner) -> Result<Vec<Image>, PodmanError> {
    let images: Vec<RawImage> =
        podman_json(runner, &["image", "ls", "--format", "json"], LIST_TIMEOUT)?;
    Ok(images.into_iter().map(Image::from).collect())
}

/// One volume, from `podman volume inspect`. `None` when podman shows no
/// volume with this name.
pub(super) fn inspect_volume(runner: &Runner, name: &str) -> Result<Option<Volume>, PodmanError> {
    let args = ["volume", "inspect", "--format", "json", "--", name];
    let volumes: Vec<RawVolume> = podman_json(runner, &args, LIST_TIMEOUT)?;
    Ok(volumes
        .into_iter()
        .map(Volume::from)
        .find(|volume| volume.name == name))
}

fn list_containers(runner: &Runner) -> Result<Vec<Container>, PodmanError> {
    let ids =
        runner.run_ok(&podman(&["ps", "--all", "--quiet", "--no-trunc"]).timeout(LIST_TIMEOUT))?;
    let ids: Vec<&str> = ids.split_whitespace().collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["container", "inspect", "--size", "--format", "json", "--"];
    args.extend(ids);
    let containers: Vec<RawContainer> = podman_json(runner, &args, LIST_TIMEOUT)?;
    Ok(containers.into_iter().map(Container::from).collect())
}

/// A `podman` command for the local service. `CONTAINER_HOST` and
/// `CONTAINER_CONNECTION` make podman use a remote service: that is network
/// access, and the objects of another machine. Thus podman does not get them.
pub(super) fn podman(args: &[&str]) -> Cmd {
    Cmd::new("podman")
        .env_remove("CONTAINER_HOST")
        .env_remove("CONTAINER_CONNECTION")
        .args(args)
}

/// `podman info`, when podman uses the local service. The config of podman
/// can also select a remote service, thus harava asks podman.
pub(super) fn local_info(runner: &Runner) -> Result<RawInfo, PodmanError> {
    let info: RawInfo = podman_json(runner, &["info", "--format", "json"], LIST_TIMEOUT)?;
    if info.host.service_is_remote == Some(true) {
        return Err(PodmanError::Remote);
    }
    Ok(info)
}

fn podman_json<T: DeserializeOwned>(
    runner: &Runner,
    args: &[&str],
    timeout: Duration,
) -> Result<T, PodmanError> {
    let cmd = podman(args).timeout(timeout);
    let stdout = runner.run_ok(&cmd)?;
    serde_json::from_str(&stdout).map_err(|source| PodmanError::Output {
        command: cmd.display(),
        source,
    })
}

/// A full podman ID: 64 lowercase hex characters.
pub(super) fn is_hex_id(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Podman writes sizes as signed numbers.
fn bytes(value: Option<i64>) -> u64 {
    value.and_then(|v| u64::try_from(v).ok()).unwrap_or(0)
}

#[derive(Deserialize)]
pub(super) struct RawInfo {
    #[serde(default)]
    host: RawHost,
    store: RawStore,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawHost {
    service_is_remote: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStore {
    graph_root: PathBuf,
    graph_driver_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawImage {
    id: String,
    names: Option<Vec<String>>,
    repo_digests: Option<Vec<String>>,
    dangling: Option<bool>,
    containers: Option<u64>,
    size: Option<i64>,
}

impl From<RawImage> for Image {
    fn from(raw: RawImage) -> Self {
        let names = raw.names.unwrap_or_default();
        Self {
            // Podman leaves out the field when it is false.
            dangling: raw.dangling.unwrap_or(false),
            id: raw.id,
            names,
            repo_digests: raw.repo_digests.unwrap_or_default(),
            containers: raw.containers.unwrap_or(0),
            bytes: bytes(raw.size),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawContainer {
    id: String,
    name: Option<String>,
    image: Option<String>,
    created: Option<String>,
    is_infra: Option<bool>,
    size_rw: Option<i64>,
    state: Option<RawState>,
    config: Option<RawConfig>,
    mounts: Option<Vec<RawMount>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawState {
    status: Option<String>,
    started_at: Option<String>,
    finished_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawConfig {
    labels: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawMount {
    #[serde(rename = "Type")]
    kind: Option<String>,
    name: Option<String>,
    source: Option<PathBuf>,
}

impl From<RawContainer> for Container {
    fn from(raw: RawContainer) -> Self {
        let state = raw.state.unwrap_or(RawState {
            status: None,
            started_at: None,
            finished_at: None,
        });
        let newest_time = [&raw.created, &state.started_at, &state.finished_at]
            .into_iter()
            .filter_map(|time| time.as_deref()?.parse::<Timestamp>().ok())
            .max();
        let mounts = raw
            .mounts
            .unwrap_or_default()
            .into_iter()
            .map(|mount| Mount {
                kind: match mount.kind.as_deref() {
                    Some("bind") => MountKind::Bind,
                    Some("volume") => MountKind::Volume,
                    _ => MountKind::Other,
                },
                volume: mount.name,
                source: mount.source.unwrap_or_default(),
            })
            .collect();
        Self {
            name: raw
                .name
                .unwrap_or_else(|| raw.id.chars().take(12).collect()),
            id: raw.id,
            state: state.status.unwrap_or_default(),
            image_id: raw.image.unwrap_or_default(),
            labels: raw.config.and_then(|c| c.labels).unwrap_or_default(),
            infra: raw.is_infra.unwrap_or(false),
            bytes: bytes(raw.size_rw),
            newest_time,
            mounts,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawVolume {
    name: String,
    driver: Option<String>,
    mountpoint: Option<PathBuf>,
    created_at: Option<String>,
    options: Option<BTreeMap<String, String>>,
    anonymous: Option<bool>,
}

impl From<RawVolume> for Volume {
    fn from(raw: RawVolume) -> Self {
        let plain = raw.driver.as_deref() == Some("local")
            && raw.options.is_none_or(|options| options.is_empty())
            && raw.mountpoint.is_some();
        Self {
            name: raw.name,
            mount_point: raw.mountpoint.unwrap_or_default(),
            created: raw.created_at.unwrap_or_default(),
            anonymous: raw.anonymous.unwrap_or(false),
            plain,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawDf {
    #[serde(rename = "Type")]
    kind: String,
    raw_size: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::podman::fake::{self, FakePodman};
    use crate::run::RunError;
    use crate::testutil::exec_tempdir;
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn load_reads_images_containers_volumes_and_the_image_storage() {
        let store = TempDir::new().unwrap();
        let image = fake::id('a');
        let podman = fake::podman(
            store.path(),
            json!([
                fake::image(&image, &["docker.io/library/alpine:3.20"], 2),
                fake::dangling_image(&fake::id('b')),
            ]),
            json!([
                fake::container(
                    &fake::id('c'),
                    "myapp-dev",
                    "running",
                    &image,
                    json!([
                        fake::bind_mount("/home/user/src/myapp"),
                        fake::volume_mount("myapp-cache", store.path()),
                    ]),
                    "2026-11-20T08:00:00Z".parse().unwrap(),
                ),
                fake::kind_node(
                    &fake::id('9'),
                    "example-cluster",
                    "created",
                    &image,
                    json!([])
                ),
            ]),
            json!([
                fake::volume("myapp-cache", &store.path().join("myapp-cache"), false),
                fake::volume(&fake::id('d'), &store.path().join("anonymous"), true),
            ]),
        );
        let inventory = Inventory::load(&podman.runner()).unwrap();

        assert_eq!(
            inventory.image_records,
            store.path().join("storage/overlay-images")
        );
        assert_eq!(inventory.images.len(), 2);
        let alpine = &inventory.images[0];
        assert_eq!(alpine.id, image);
        assert_eq!(alpine.names, ["docker.io/library/alpine:3.20"]);
        assert_eq!(alpine.containers, 2);
        assert_eq!(alpine.bytes, 7_000_000);
        assert!(!alpine.dangling);
        assert_eq!(
            alpine.registry_digest(),
            Some(format!("docker.io/library/alpine@sha256:{}", fake::id('f')).as_str())
        );
        let dangling = &inventory.images[1];
        assert!(dangling.dangling);
        assert_eq!(dangling.display_name(), "bbbbbbbbbbbb");

        let container = &inventory.containers[0];
        assert_eq!(container.name, "myapp-dev");
        assert_eq!(container.image_id, image);
        assert_eq!(container.bytes, 4096);
        assert!(!container.is_stopped());
        assert!(container.uses_volume("myapp-cache"));
        assert_eq!(
            container.newest_time,
            Some("2026-11-20T08:00:00Z".parse().unwrap())
        );
        assert_eq!(container.kind_cluster(), None);
        let node = &inventory.containers[1];
        assert_eq!(node.kind_cluster(), Some("example-cluster"));
        assert!(node.is_stopped());
        // The newest time of the node is its start, written with an offset.
        assert_eq!(
            node.newest_time,
            Some("2026-11-04T12:24:08Z".parse().unwrap())
        );

        assert!(inventory.volumes.iter().all(|volume| volume.plain));
        assert!(!inventory.volumes[0].is_anonymous());
        assert!(inventory.volumes[1].is_anonymous());
        assert_eq!(
            podman.log()[..4],
            [
                "info --format json",
                "volume ls --format json",
                "image ls --format json",
                "ps --all --quiet --no-trunc",
            ]
        );
    }

    #[test]
    fn the_display_name_shows_8_characters_of_a_digest() {
        let image = |names: &[&str]| Image {
            id: fake::id('b'),
            names: names.iter().map(|name| name.to_string()).collect(),
            repo_digests: Vec::new(),
            dangling: names.is_empty(),
            containers: 0,
            bytes: 1,
        };
        let digest = format!("ghcr.io/team/lint@sha256:32dac941{}", "0".repeat(56));
        assert_eq!(
            image(&[&digest, "ghcr.io/team/lint:2"]).display_name(),
            "ghcr.io/team/lint@sha256:32dac941"
        );
        assert_eq!(
            image(&["docker.io/library/alpine:3.20"]).display_name(),
            "docker.io/library/alpine:3.20"
        );
        assert_eq!(image(&[]).display_name(), "bbbbbbbbbbbb");
    }

    #[test]
    fn with_no_containers_inspect_does_not_run() {
        let store = TempDir::new().unwrap();
        let podman = fake::podman(store.path(), json!([]), json!([]), json!([]));
        let inventory = Inventory::load(&podman.runner()).unwrap();
        assert!(inventory.containers.is_empty());
        assert!(!podman.log().iter().any(|line| line.contains("inspect")));
    }

    #[test]
    fn podman_that_is_not_installed_gives_not_found() {
        let empty = exec_tempdir();
        let error = Inventory::load(&Runner::new().with_path(empty.path())).unwrap_err();
        assert!(
            matches!(error, PodmanError::Run(RunError::NotFound(_))),
            "{error}"
        );
    }

    #[test]
    fn a_failing_command_fails_the_whole_inventory() {
        let store = TempDir::new().unwrap();
        let podman = FakePodman::new()
            .json("info --format json", fake::info(store.path()))
            .json("volume ls --format json", json!([]))
            .json("image ls --format json", json!([]))
            .fail(
                "ps --all --quiet --no-trunc",
                125,
                "Error: cannot open the database",
            );
        let error = Inventory::load(&podman.runner()).unwrap_err();
        assert!(
            error.to_string().contains("cannot open the database"),
            "{error}"
        );
    }

    #[test]
    fn output_that_is_not_json_is_an_error() {
        let podman = FakePodman::new().ok("info --format json");
        let error = Inventory::load(&podman.runner()).unwrap_err();
        assert!(matches!(error, PodmanError::Output { .. }), "{error}");
    }

    #[test]
    fn a_remote_podman_service_gives_no_inventory() {
        let store = TempDir::new().unwrap();
        let mut info = fake::info(store.path());
        info["host"]["serviceIsRemote"] = json!(true);
        let podman = FakePodman::new()
            .json("info --format json", info)
            .json("volume ls --format json", json!([]))
            .json("image ls --format json", json!([]))
            .text("ps --all --quiet --no-trunc", "");
        let error = Inventory::load(&podman.runner()).unwrap_err();
        assert!(matches!(error, PodmanError::Remote), "{error}");
        assert_eq!(podman.log(), ["info --format json"]);
    }

    #[test]
    fn podman_gets_no_variables_for_a_remote_connection() {
        let store = TempDir::new().unwrap();
        let podman = fake::podman(store.path(), json!([]), json!([]), json!([]));
        let runner = podman
            .runner()
            .with_env("CONTAINER_HOST", "ssh://example.invalid/run/podman.sock")
            .with_env("CONTAINER_CONNECTION", "example");
        Inventory::load(&runner).unwrap();
    }

    #[test]
    fn bind_sources_come_only_from_running_containers() {
        let running = Container {
            id: fake::id('1'),
            name: "web".into(),
            state: "running".into(),
            image_id: fake::id('a'),
            labels: BTreeMap::new(),
            infra: false,
            bytes: 0,
            newest_time: None,
            mounts: vec![
                Mount {
                    kind: MountKind::Bind,
                    volume: None,
                    source: "/home/user/src/web".into(),
                },
                Mount {
                    kind: MountKind::Volume,
                    volume: Some("web-data".into()),
                    source: "/home/user/.local/share/containers/storage/volumes/web-data/_data"
                        .into(),
                },
            ],
        };
        let mut stopped = running.clone();
        stopped.state = "exited".into();
        stopped.mounts[0].source = "/home/user/src/old".into();
        let mut paused = running.clone();
        paused.state = "paused".into();
        paused.mounts[0].source = "/home/user/src/paused".into();
        let inventory = Inventory {
            images: Vec::new(),
            containers: vec![running, stopped, paused],
            volumes: Vec::new(),
            image_records: PathBuf::new(),
        };
        assert_eq!(
            inventory.running_bind_sources(),
            [
                PathBuf::from("/home/user/src/paused"),
                PathBuf::from("/home/user/src/web")
            ]
        );
    }

    #[test]
    fn image_age_is_the_ctime_of_the_image_directory() {
        let store = TempDir::new().unwrap();
        let id = fake::id('a');
        fs::create_dir_all(store.path().join(&id)).unwrap();
        let inventory = Inventory {
            images: Vec::new(),
            containers: Vec::new(),
            volumes: Vec::new(),
            image_records: store.path().to_path_buf(),
        };
        let meta = fs::metadata(store.path().join(&id)).unwrap();
        assert_eq!(
            inventory.image_age(&id),
            Some(Timestamp::new(meta.ctime(), meta.ctime_nsec() as i32).unwrap())
        );
        assert_eq!(inventory.image_age(&fake::id('b')), None);
        assert_eq!(inventory.image_age("../../etc"), None);
    }

    #[test]
    fn an_image_without_the_dangling_field_is_not_dangling() {
        // Podman leaves out `Dangling` when it is false, also for an image
        // with no name that has child images.
        let read = |value: serde_json::Value| {
            Image::from(serde_json::from_value::<RawImage>(value).unwrap())
        };
        let parent = read(json!({
            "Id": fake::id('a'),
            "Names": null,
            "RepoDigests": [],
            "Containers": 0,
            "Size": 1000000,
        }));
        assert!(parent.names.is_empty());
        assert!(!parent.dangling);
        assert!(read(fake::dangling_image(&fake::id('b'))).dangling);
    }

    #[test]
    fn a_volume_with_another_driver_or_options_is_not_plain() {
        let raw = |driver: &str, options: serde_json::Value| {
            let value = json!({
                "Name": "myapp-cache",
                "Driver": driver,
                "Mountpoint": "/vol/_data",
                "CreatedAt": "2026-11-01T10:00:00Z",
                "Options": options,
            });
            Volume::from(serde_json::from_value::<RawVolume>(value).unwrap())
        };
        assert!(raw("local", json!({})).plain);
        assert!(!raw("local", json!({"type": "tmpfs"})).plain);
        assert!(!raw("example-driver", json!({})).plain);
    }

    #[test]
    fn usage_gives_the_image_and_volume_totals() {
        let podman = FakePodman::local().json(
            "system df --format json",
            json!([
                {"Type": "Images", "Total": 3, "RawSize": 45000000000_i64},
                {"Type": "Containers", "Total": 2, "RawSize": 250000000},
                {"Type": "Local Volumes", "Total": 5, "RawSize": 98000000000_i64},
            ]),
        );
        let entries = usage(&podman.runner()).unwrap();
        assert_eq!(
            entries,
            [
                UsageEntry {
                    kind: UsageKind::PodmanImages,
                    path: None,
                    bytes: 45_000_000_000
                },
                UsageEntry {
                    kind: UsageKind::PodmanVolumes,
                    path: None,
                    bytes: 98_000_000_000
                },
            ]
        );
    }
}
