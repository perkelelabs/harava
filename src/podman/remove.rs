//! The podman removers. Each runs one `podman` command without `--force`, so
//! that podman refuses to remove an object that a container uses. Before a
//! removal, each remover makes sure that podman uses the local service
//! (`podman info`) and that the object is still the object of the plan. A
//! dry run does the same checks, with commands that only read, and removes
//! nothing.

use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use super::PodmanError;
use super::inventory::{inspect_volume, list_images, local_info, podman};
use super::keep;
use crate::fsops::{self, MountTable, Removal, RemoveOptions};
use crate::model::{Action, PlanEntry};
use crate::run::Runner;
use crate::stop::StopFlag;

const REMOVE_TIMEOUT: Duration = Duration::from_secs(600);

/// Runs the podman action of a plan entry. Returns the bytes that the entry
/// shows: podman does not tell how much a removal freed. In a dry run, the
/// unshare remover does its path checks, and no command runs. `keep_images`
/// is the value of the config now.
pub fn execute(
    runner: &Runner,
    mounts: &MountTable,
    entry: &PlanEntry,
    keep_images: &[String],
    dry_run: bool,
) -> Result<u64, PodmanError> {
    match &entry.action {
        Action::PodmanImageRm {
            id,
            names,
            repo_digests,
        } => remove_image(runner, id, names, repo_digests, keep_images, dry_run)?,
        Action::PodmanContainerRm { id } => remove_container(runner, id, dry_run)?,
        Action::PodmanVolumeRm { name, created } => remove_volume(runner, name, created, dry_run)?,
        Action::PodmanUnshareRm { path, root } => {
            remove_unshare(runner, mounts, path, root, dry_run)?;
        }
        other => return Err(PodmanError::NotPodmanAction(format!("{other:?}"))),
    }
    Ok(entry.subject.bytes)
}

/// `podman image rm -- <id>`, when the image still has the `names` and the
/// `repo_digests` of the plan. A new name does not change the ID or the age
/// of an image, thus without this check, a `podman tag` after the plan could
/// make harava remove an image that a person named to keep.
///
/// Podman refuses to remove an image with more than one name by its ID
/// without `--force`. For such an image, harava gives all names: each name
/// removes one name, and the last one removes the image. Thus harava first
/// makes sure that no container uses the image. An image that `keep_images`
/// keeps now, by its names or its ID now, is not removed. A dry run does the
/// same checks, and removes nothing.
pub fn remove_image(
    runner: &Runner,
    id: &str,
    names: &[String],
    repo_digests: &[String],
    keep_images: &[String],
    dry_run: bool,
) -> Result<(), PodmanError> {
    let refuse = |reason: String| PodmanError::Refused {
        what: format!("image {id}"),
        reason,
    };
    local_info(runner)?;
    let images = list_images(runner)?;
    let image = images
        .iter()
        .find(|image| image.id == id)
        .ok_or_else(|| refuse("podman has no image with this ID".into()))?;
    if let Some(value) = keep::keeping_value(keep_images, image) {
        return Err(refuse(format!(
            "keep_images of the config keeps it: {value}"
        )));
    }
    if !same_items(&image.names, names) {
        return Err(refuse(format!(
            "its names changed after the plan: now {:?}, before {names:?}",
            image.names
        )));
    }
    if !same_items(&image.repo_digests, repo_digests) {
        return Err(refuse(format!(
            "its repository digests changed after the plan: now {:?}, before {repo_digests:?}",
            image.repo_digests
        )));
    }
    if image.containers > 0 {
        return Err(refuse("a container uses the image".into()));
    }
    if dry_run {
        return Ok(());
    }
    let operands: Vec<&str> = if image.names.len() > 1 {
        image.names.iter().map(String::as_str).collect()
    } else {
        vec![id]
    };
    podman_rm(runner, &["image", "rm", "--"], &operands)
}

/// `podman container rm -- <id>`. Podman refuses a running container.
pub fn remove_container(runner: &Runner, id: &str, dry_run: bool) -> Result<(), PodmanError> {
    local_info(runner)?;
    if dry_run {
        return Ok(());
    }
    podman_rm(runner, &["container", "rm", "--"], &[id])
}

/// `podman volume rm -- <name>`, when the volume still has the creation
/// time `created` of the plan. Another time is a new volume with the same
/// name. Podman refuses a volume that a container uses. A dry run does the
/// same checks, and removes nothing.
pub fn remove_volume(
    runner: &Runner,
    name: &str,
    created: &str,
    dry_run: bool,
) -> Result<(), PodmanError> {
    let refuse = |reason: String| PodmanError::Refused {
        what: format!("volume {name}"),
        reason,
    };
    local_info(runner)?;
    let volume =
        inspect_volume(runner, name)?.ok_or_else(|| refuse("podman has no such volume".into()))?;
    if volume.created != created {
        return Err(refuse(format!(
            "it is a new volume with the same name: made at {}, before {created}",
            volume.created
        )));
    }
    if dry_run {
        return Ok(());
    }
    podman_rm(runner, &["volume", "rm", "--"], &[name])
}

/// The hidden command of harava that [`remove_unshare`] runs in the user
/// namespace of Podman: `harava internal-remove --root <ROOT> --path <PATH>
/// [--dry-run]`. Its body is [`internal_remove`].
pub const INTERNAL_REMOVE: &str = "internal-remove";

/// Removes a tree with files that a subuid owns, for example a temporary
/// `container_images_storage*` directory. The path must be absolute, below
/// the root, not a symbolic link, not a mount point or below one, and have
/// no mount point below it.
///
/// The removal runs as `podman unshare <harava> internal-remove`: the tree
/// remover of harava, in the user namespace of Podman, where the subuids are
/// mapped. Thus the same checks as for any removal run in the namespace:
/// `O_NOFOLLOW` and the inode at each step, the device, `statx` for mount
/// roots, and the mount table of the namespace, which can have mounts that
/// the mount table of harava does not show. A dry run does the checks in the
/// namespace too, and removes nothing.
pub fn remove_unshare(
    runner: &Runner,
    mounts: &MountTable,
    path: &Path,
    root: &Path,
    dry_run: bool,
) -> Result<(), PodmanError> {
    let target = unshare_target(path, root, mounts)?;
    local_info(runner)?;
    let harava = std::env::current_exe().map_err(|source| PodmanError::Io {
        path: PathBuf::from("/proc/self/exe"),
        source,
    })?;
    let mut cmd = podman(&["unshare"])
        .arg(harava)
        .args([INTERNAL_REMOVE, "--root"])
        .arg(root)
        .arg("--path")
        .arg(&target)
        .timeout(REMOVE_TIMEOUT);
    if dry_run {
        cmd = cmd.arg("--dry-run");
    }
    let stdout = runner.run_ok(&cmd)?;
    let removal: Removal = serde_json::from_str(&stdout).map_err(|source| PodmanError::Output {
        command: cmd.display(),
        source,
    })?;
    if removal.is_complete() {
        return Ok(());
    }
    let detail = match (removal.failed.first(), removal.not_entered.first()) {
        (Some(failure), _) => format!("{}: {}", failure.path.display(), failure.error),
        (None, Some(dir)) => format!("{} is a mount point", dir.display()),
        (None, None) => String::new(),
    };
    Err(PodmanError::Incomplete {
        path: target,
        detail,
    })
}

/// The body of `harava internal-remove` (see [`INTERNAL_REMOVE`]): removes
/// the tree with `fsops::remove_tree` and the mount table of the namespace
/// where it runs, and writes the [`Removal`] as JSON to `out`. A refusal is
/// an error.
pub fn internal_remove(
    root: &Path,
    path: &Path,
    dry_run: bool,
    stop: &StopFlag,
    out: &mut dyn Write,
) -> anyhow::Result<()> {
    let mounts = MountTable::from_proc()?;
    let options = RemoveOptions {
        root,
        mounts: &mounts,
        dry_run,
        stop,
    };
    let removal = fsops::remove_tree(path, &options)?;
    serde_json::to_writer(&mut *out, &removal)?;
    writeln!(out)?;
    Ok(())
}

/// The canonical path to remove, after the checks of [`remove_unshare`].
fn unshare_target(path: &Path, root: &Path, mounts: &MountTable) -> Result<PathBuf, PodmanError> {
    let refuse = |reason: String| PodmanError::Refused {
        what: path.display().to_string(),
        reason,
    };
    let io_error = |at: &Path| {
        let at = at.to_path_buf();
        move |source| PodmanError::Io { path: at, source }
    };
    if !path.is_absolute() {
        return Err(refuse("the path is not absolute".into()));
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(refuse("the path has a '..' component".into()));
    }
    let resolved_root = fs::canonicalize(root).map_err(io_error(root))?;
    if resolved_root != root {
        return Err(refuse(format!(
            "the root {} resolves to {}: a symbolic link changed after the plan",
            root.display(),
            resolved_root.display()
        )));
    }
    let target = fsops::canonical_parent(path).map_err(io_error(path))?;
    if target == root || !target.starts_with(root) {
        return Err(refuse(format!(
            "it is not below the root {}",
            root.display()
        )));
    }
    if target != path {
        return Err(refuse(format!(
            "it resolves to {}: a symbolic link changed after the plan",
            target.display()
        )));
    }
    let meta = fs::symlink_metadata(&target).map_err(io_error(&target))?;
    if meta.file_type().is_symlink() {
        return Err(refuse("it is a symbolic link".into()));
    }
    if meta.dev() != fs::metadata(root).map_err(io_error(root))?.dev() {
        return Err(refuse("it is on another file system than its root".into()));
    }
    let below_a_mount = target
        .ancestors()
        .take_while(|dir| *dir != root)
        .any(|dir| mounts.is_mount_point(dir));
    if below_a_mount {
        return Err(refuse("it is a mount point or below one".into()));
    }
    if mounts.has_points_below(&target) {
        return Err(refuse("a mount point is below it".into()));
    }
    Ok(target)
}

/// True when the two lists have the same items, in any order.
fn same_items(now: &[String], planned: &[String]) -> bool {
    let sorted = |items: &[String]| {
        let mut items = items.to_vec();
        items.sort_unstable();
        items
    };
    sorted(now) == sorted(planned)
}

fn podman_rm(runner: &Runner, command: &[&str], operands: &[&str]) -> Result<(), PodmanError> {
    let cmd = podman(command).args(operands).timeout(REMOVE_TIMEOUT);
    runner.run_ok(&cmd)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Class, ItemId, Reason, Subject};
    use crate::podman::fake::{self, FakePodman};
    use serde_json::json;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    fn entry(action: Action) -> PlanEntry {
        let subject = Subject {
            id: ItemId::for_object("test", "x"),
            name: "x".into(),
            path: None,
            bytes: 1234,
            newest_change: None,
        };
        PlanEntry::manual(subject, action, Class::Volume, Reason::VolumeSuggest)
    }

    /// A canonical temporary directory with `root/` (the cleaning root) and
    /// `outside/`.
    struct Tree {
        _dir: TempDir,
        base: PathBuf,
    }

    impl Tree {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let base = fs::canonicalize(dir.path()).unwrap();
            fs::create_dir(base.join("root")).unwrap();
            fs::create_dir(base.join("outside")).unwrap();
            Self { _dir: dir, base }
        }

        fn path(&self, relative: &str) -> PathBuf {
            self.base.join(relative)
        }

        fn file(&self, relative: &str) -> PathBuf {
            let path = self.path(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"x").unwrap();
            path
        }
    }

    /// The creation time of `fake::volume`.
    const VOLUME_CREATED: &str = "2026-11-01T10:00:00.5+02:00";

    /// The commands that only read, and the dry run of the remover of harava
    /// in the namespace.
    fn reads_only(line: &str) -> bool {
        ["info ", "image ls ", "volume inspect "]
            .iter()
            .any(|start| line.starts_with(start))
            || (line.starts_with("unshare ") && line.ends_with(" --dry-run"))
    }

    #[test]
    fn dry_run_runs_no_removal_command_for_any_action() {
        let tree = Tree::new();
        let file = tree.file("root/container_images_storage1/overlay/layer");
        let image = fake::dangling_image(&fake::id('a'));
        // The fake answers only the commands that read: a removal command
        // fails, and the log shows it.
        let volume = fake::volume("myapp-target", Path::new("/var/empty/_data"), false);
        let unshare = removal_json(
            &tree.path("root/container_images_storage1"),
            true,
            json!([]),
        );
        let podman = FakePodman::local()
            .json("image ls --format json", json!([image]))
            .json(
                "volume inspect --format json -- myapp-target",
                json!([volume]),
            )
            .json("unshare *", unshare);
        let actions = [
            planned(&image),
            Action::PodmanContainerRm { id: fake::id('c') },
            Action::PodmanVolumeRm {
                name: "myapp-target".into(),
                created: VOLUME_CREATED.into(),
            },
            Action::PodmanUnshareRm {
                path: tree.path("root/container_images_storage1"),
                root: tree.path("root"),
            },
        ];
        for action in actions {
            let bytes = execute(
                &podman.runner(),
                &MountTable::default(),
                &entry(action),
                &[],
                true,
            );
            assert_eq!(bytes.unwrap(), 1234);
        }
        let log = podman.log();
        assert!(log.iter().all(|line| reads_only(line)), "{log:?}");
        assert!(file.exists());
    }

    #[test]
    fn a_volume_is_removed_with_volume_rm_and_no_force() {
        let podman = FakePodman::local()
            .json(
                "volume inspect --format json -- myapp-target",
                json!([fake::volume(
                    "myapp-target",
                    Path::new("/var/empty/_data"),
                    false
                )]),
            )
            .ok("volume rm -- myapp-target");
        let action = Action::PodmanVolumeRm {
            name: "myapp-target".into(),
            created: VOLUME_CREATED.into(),
        };
        let bytes = execute(
            &podman.runner(),
            &MountTable::default(),
            &entry(action),
            &[],
            false,
        );
        assert_eq!(bytes.unwrap(), 1234);
        assert_eq!(
            podman.log(),
            [
                "info --format json",
                "volume inspect --format json -- myapp-target",
                "volume rm -- myapp-target"
            ]
        );
    }

    #[test]
    fn a_new_volume_with_the_name_of_the_plan_is_not_removed() {
        let mut newer = fake::volume("myapp-target", Path::new("/var/empty/_data"), false);
        newer["CreatedAt"] = json!("2026-11-20T08:00:00+02:00");
        let action = Action::PodmanVolumeRm {
            name: "myapp-target".into(),
            created: VOLUME_CREATED.into(),
        };
        for dry_run in [false, true] {
            let podman = FakePodman::local()
                .json(
                    "volume inspect --format json -- myapp-target",
                    json!([newer]),
                )
                .ok("volume rm -- myapp-target");
            let result = execute(
                &podman.runner(),
                &MountTable::default(),
                &entry(action.clone()),
                &[],
                dry_run,
            );
            let error = result.unwrap_err();
            assert!(matches!(error, PodmanError::Refused { .. }), "{error}");
            let log = podman.log();
            assert!(log.iter().all(|line| reads_only(line)), "{log:?}");
        }
        // A volume that is gone.
        let podman = FakePodman::local()
            .fail(
                "volume inspect --format json -- myapp-target",
                125,
                "Error: no such volume myapp-target",
            )
            .ok("volume rm -- myapp-target");
        let result = execute(
            &podman.runner(),
            &MountTable::default(),
            &entry(action),
            &[],
            false,
        );
        assert!(result.is_err());
        let log = podman.log();
        assert!(log.iter().all(|line| reads_only(line)), "{log:?}");
    }

    #[test]
    fn a_container_is_removed_with_container_rm() {
        let id = fake::id('c');
        let podman = FakePodman::local().ok(&format!("container rm -- {id}"));
        remove_container(&podman.runner(), &id, false).unwrap();
        assert_eq!(podman.log().last(), Some(&format!("container rm -- {id}")));
    }

    #[test]
    fn a_refusal_of_podman_is_an_error_with_its_text() {
        let podman = FakePodman::local()
            .json(
                "volume inspect --format json -- myapp-db",
                json!([fake::volume(
                    "myapp-db",
                    Path::new("/var/empty/_data"),
                    false
                )]),
            )
            .fail(
                "volume rm -- myapp-db",
                2,
                "Error: volume myapp-db is being used by the following container(s)",
            );
        let error = remove_volume(&podman.runner(), "myapp-db", VOLUME_CREATED, false).unwrap_err();
        assert!(error.to_string().contains("is being used"), "{error}");
    }

    #[test]
    fn no_removal_runs_when_podman_uses_a_remote_service() {
        let tree = Tree::new();
        tree.file("root/buildah-cache-1000/layer/file");
        let mut info = fake::info(&tree.path("store"));
        info["host"]["serviceIsRemote"] = json!(true);
        let podman = FakePodman::new()
            .json("info --format json", info)
            .ok("volume rm -- myapp-target")
            .ok(&format!("container rm -- {}", fake::id('c')))
            .ok("unshare *");
        let runner = podman.runner();
        let results = [
            remove_volume(&runner, "myapp-target", VOLUME_CREATED, false),
            remove_container(&runner, &fake::id('c'), false),
            remove_unshare(
                &runner,
                &MountTable::default(),
                &tree.path("root/buildah-cache-1000"),
                &tree.path("root"),
                false,
            ),
        ];
        for result in results {
            let error = result.unwrap_err();
            assert!(matches!(error, PodmanError::Remote), "{error}");
        }
        assert!(
            podman.log().iter().all(|line| line == "info --format json"),
            "{:?}",
            podman.log()
        );
    }

    #[test]
    fn an_image_with_one_name_is_removed_by_its_id() {
        let id = fake::id('a');
        let podman = FakePodman::local()
            .json(
                "image ls --format json",
                json!([fake::image(&id, &["docker.io/library/alpine:3.20"], 0)]),
            )
            .ok(&format!("image rm -- {id}"));
        let names = ["docker.io/library/alpine:3.20".to_owned()];
        let digests = [format!("docker.io/library/alpine@sha256:{}", fake::id('f'))];
        remove_image(&podman.runner(), &id, &names, &digests, &[], false).unwrap();
        assert_eq!(
            podman.log()[1..],
            [
                "image ls --format json".to_string(),
                format!("image rm -- {id}")
            ]
        );
    }

    #[test]
    fn an_image_with_more_names_is_removed_by_all_its_names() {
        let id = fake::id('a');
        let names = [
            "docker.io/library/postgres:16",
            "docker.io/library/postgres:latest",
        ];
        let line = format!("image rm -- {} {}", names[0], names[1]);
        let image = fake::image(&id, &names, 0);
        let podman = FakePodman::local()
            .json("image ls --format json", json!([image]))
            .ok(&line);
        execute(
            &podman.runner(),
            &MountTable::default(),
            &entry(planned(&image)),
            &[],
            false,
        )
        .unwrap();
        assert_eq!(podman.log().last(), Some(&line));
    }

    #[test]
    fn an_image_that_a_container_uses_now_or_that_is_gone_is_not_removed() {
        let id = fake::id('a');
        let names = ["docker.io/library/postgres:16", "example.org/postgres:16"];
        let image = fake::image(&id, &names, 1);
        let podman = FakePodman::local().json("image ls --format json", json!([image]));
        let mut gone = planned(&image);
        if let Action::PodmanImageRm { id, .. } = &mut gone {
            *id = fake::id('b');
        }
        for action in [planned(&image), gone] {
            let error = execute(
                &podman.runner(),
                &MountTable::default(),
                &entry(action),
                &[],
                false,
            )
            .unwrap_err();
            assert!(matches!(error, PodmanError::Refused { .. }), "{error}");
        }
        assert!(podman.log().iter().all(|line| !line.contains(" rm ")));
    }

    /// The image action of a plan for an image in the JSON of `podman image
    /// ls`.
    fn planned(image: &serde_json::Value) -> Action {
        let strings = |key: &str| -> Vec<String> {
            image[key]
                .as_array()
                .map(|items| {
                    let text = |item: &serde_json::Value| item.as_str().unwrap().to_owned();
                    items.iter().map(text).collect()
                })
                .unwrap_or_default()
        };
        Action::PodmanImageRm {
            id: image["Id"].as_str().unwrap().to_owned(),
            names: strings("Names"),
            repo_digests: strings("RepoDigests"),
        }
    }

    #[test]
    fn an_image_whose_names_changed_after_the_plan_is_not_removed() {
        let id = fake::id('a');
        let postgres = "docker.io/library/postgres:16";
        let tagged = fake::image(&id, &[postgres, "localhost/mine:1"], 0);
        let mut moved = fake::image(&id, &[postgres], 0);
        moved["RepoDigests"] = json!([format!("example.org/postgres@sha256:{}", fake::id('9'))]);
        let cases = [
            // A dangling image that got a name with `podman tag`.
            (planned(&fake::dangling_image(&id)), tagged.clone()),
            // An image that got one more name.
            (planned(&fake::image(&id, &[postgres], 0)), tagged),
            // An image whose repository digest is different.
            (planned(&fake::image(&id, &[postgres], 0)), moved),
        ];
        for (action, now) in cases {
            for dry_run in [false, true] {
                let podman = FakePodman::local()
                    .json("image ls --format json", json!([now]))
                    .ok(&format!("image rm -- {id}"))
                    .ok("image rm -- *");
                let result = execute(
                    &podman.runner(),
                    &MountTable::default(),
                    &entry(action.clone()),
                    &[],
                    dry_run,
                );
                let error = result.expect_err(&format!("{action:?}"));
                assert!(matches!(error, PodmanError::Refused { .. }), "{error}");
                assert!(error.to_string().contains("changed"), "{error}");
                let log = podman.log();
                assert!(log.iter().all(|line| !line.contains(" rm ")), "{log:?}");
            }
        }
    }

    #[test]
    fn an_image_that_the_config_keeps_now_is_not_removed_also_in_a_dry_run() {
        let id = fake::id('a');
        let fedora = fake::image(&id, &["registry.fedoraproject.org/fedora:44"], 0);
        let dangling = fake::dangling_image(&id);
        let cases = [
            (fedora.clone(), "fedora:44".to_owned()),
            (fedora, "fedora".to_owned()),
            (dangling.clone(), format!("sha256:{id}")),
            (dangling, id[..12].to_owned()),
        ];
        for (image, value) in cases {
            for dry_run in [false, true] {
                let podman = FakePodman::local()
                    .json("image ls --format json", json!([image]))
                    .ok("image rm -- *");
                let error = execute(
                    &podman.runner(),
                    &MountTable::default(),
                    &entry(planned(&image)),
                    std::slice::from_ref(&value),
                    dry_run,
                )
                .expect_err(&value);
                assert!(matches!(error, PodmanError::Refused { .. }), "{error}");
                assert!(error.to_string().contains("keep_images"), "{error}");
                let log = podman.log();
                assert!(log.iter().all(|line| reads_only(line)), "{log:?}");
            }
        }
    }

    #[test]
    fn a_dry_run_examines_the_image_and_removes_nothing() {
        let id = fake::id('a');
        let image = fake::image(&id, &["docker.io/library/alpine:3.20"], 0);
        let podman = FakePodman::local().json("image ls --format json", json!([image]));
        let bytes = execute(
            &podman.runner(),
            &MountTable::default(),
            &entry(planned(&image)),
            &[],
            true,
        );
        assert_eq!(bytes.unwrap(), 1234);
        assert_eq!(
            podman.log(),
            ["info --format json", "image ls --format json"]
        );
    }

    #[test]
    fn a_non_podman_action_is_refused() {
        let podman = FakePodman::new();
        let error = execute(
            &podman.runner(),
            &MountTable::default(),
            &entry(Action::GoCleanCache),
            &[],
            false,
        )
        .unwrap_err();
        assert!(matches!(error, PodmanError::NotPodmanAction(_)), "{error}");
        assert!(podman.log().is_empty());
    }

    /// The JSON that `harava internal-remove` writes.
    fn removal_json(path: &Path, dry_run: bool, failed: serde_json::Value) -> serde_json::Value {
        json!({
            "path": path,
            "dry_run": dry_run,
            "bytes": 8192,
            "not_entered": [],
            "failed": failed,
        })
    }

    #[test]
    fn unshare_runs_the_remover_of_harava_in_the_namespace() {
        let tree = Tree::new();
        tree.file("root/buildah-cache-1000/layer/file");
        let target = tree.path("root/buildah-cache-1000");
        let exe = std::env::current_exe().unwrap();
        for dry_run in [false, true] {
            let mut line = format!(
                "unshare {} internal-remove --root {} --path {}",
                exe.display(),
                tree.path("root").display(),
                target.display()
            );
            if dry_run {
                line.push_str(" --dry-run");
            }
            let podman = FakePodman::local().json(&line, removal_json(&target, dry_run, json!([])));
            remove_unshare(
                &podman.runner(),
                &MountTable::default(),
                &target,
                &tree.path("root"),
                dry_run,
            )
            .unwrap();
            assert_eq!(podman.log().last(), Some(&line));
        }
        assert!(target.exists(), "the fake removes nothing");
    }

    #[test]
    fn unshare_reports_the_parts_that_stayed() {
        let tree = Tree::new();
        tree.file("root/buildah-cache-1000/layer/file");
        let target = tree.path("root/buildah-cache-1000");
        let failed = json!([{
            "path": target.join("layer"),
            "error": "Operation not permitted (os error 1)",
            "permission_denied": true,
        }]);
        let podman = FakePodman::local().json("unshare *", removal_json(&target, false, failed));
        let error = remove_unshare(
            &podman.runner(),
            &MountTable::default(),
            &target,
            &tree.path("root"),
            false,
        )
        .unwrap_err();
        assert!(matches!(error, PodmanError::Incomplete { .. }), "{error}");
        assert!(error.to_string().contains("not permitted"), "{error}");
    }

    #[test]
    fn internal_remove_removes_the_tree_and_writes_the_result() {
        let tree = Tree::new();
        tree.file("root/buildah-cache-1000/layer/file");
        let target = tree.path("root/buildah-cache-1000");
        let stop = StopFlag::never();
        let mut out = Vec::new();
        internal_remove(&tree.path("root"), &target, true, &stop, &mut out).unwrap();
        let removal: fsops::Removal = serde_json::from_slice(&out).unwrap();
        assert!(removal.dry_run && removal.is_complete(), "{removal:?}");
        assert!(target.exists());
        let mut out = Vec::new();
        internal_remove(&tree.path("root"), &target, false, &stop, &mut out).unwrap();
        let removal: fsops::Removal = serde_json::from_slice(&out).unwrap();
        assert!(removal.is_complete() && removal.bytes > 0, "{removal:?}");
        assert!(!target.exists());
        let error = internal_remove(
            &tree.path("root"),
            &tree.path("outside"),
            false,
            &stop,
            &mut out,
        );
        assert!(error.is_err());
        assert!(tree.path("outside").exists());
    }

    #[test]
    fn unshare_refuses_a_root_or_a_path_that_resolves_to_another_place() {
        let tree = Tree::new();
        let podman = FakePodman::local().ok("unshare *");
        // A parent of the path became a link to another directory.
        tree.file("root/b/buildah-cache-1/file");
        symlink(tree.path("root/b"), tree.path("root/a")).unwrap();
        let path = tree.path("root/a/buildah-cache-1");
        let root = tree.path("root");
        let error = remove_unshare(
            &podman.runner(),
            &MountTable::default(),
            &path,
            &root,
            false,
        );
        assert!(
            matches!(error, Err(PodmanError::Refused { .. })),
            "{error:?}"
        );
        // The root became a link to another directory.
        tree.file("outside/buildah-cache-1/file");
        fs::rename(tree.path("root"), tree.path("old-root")).unwrap();
        symlink(tree.path("outside"), tree.path("root")).unwrap();
        let path = tree.path("root/buildah-cache-1");
        let error = remove_unshare(
            &podman.runner(),
            &MountTable::default(),
            &path,
            &root,
            false,
        );
        assert!(
            matches!(error, Err(PodmanError::Refused { .. })),
            "{error:?}"
        );
        let log = podman.log();
        assert!(
            log.iter().all(|line| !line.starts_with("unshare")),
            "{log:?}"
        );
    }

    #[test]
    fn unshare_refuses_paths_that_are_not_safe() {
        let tree = Tree::new();
        let root = tree.path("root");
        let outside = tree.file("outside/victim/file");
        tree.file("root2/item/file");
        tree.file("root/item/mnt/file");
        tree.file("root/mnt/item/file");
        symlink(tree.path("outside/victim"), tree.path("root/link")).unwrap();
        symlink(tree.path("outside"), tree.path("root/linkdir")).unwrap();
        let mounts = MountTable::from_points([tree.path("root/mnt"), tree.path("root/item/mnt")]);
        let podman = FakePodman::new();
        let refused = [
            PathBuf::from("root/item"),
            root.join("item/../../outside/victim"),
            tree.path("outside/victim"),
            root.clone(),
            tree.path("root2/item"),
            tree.path("root/link"),
            tree.path("root/linkdir/victim"),
            tree.path("root/mnt"),
            tree.path("root/mnt/item"),
            tree.path("root/item"),
        ];
        for path in refused {
            let result = remove_unshare(&podman.runner(), &mounts, &path, &root, false);
            let error = result.expect_err(&path.display().to_string());
            assert!(
                matches!(error, PodmanError::Refused { .. }),
                "{}: {error}",
                path.display()
            );
        }
        assert!(podman.log().is_empty(), "{:?}", podman.log());
        assert!(outside.exists());
    }
}
