//! The rules for podman objects: which images, containers and volumes harava
//! removes automatically, and which it suggests (ADR 0002). See
//! docs/containers.md.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use jiff::Timestamp;

use super::inventory::{Container, Image, Inventory, MountKind, Volume};
use super::keep;
use crate::config::{Config, VolumeMode};
use crate::fsops::{self, DirVisit, MountTable, Visit};
use crate::model::{
    self, Action, Class, Item, ItemId, PlanEntry, Proof, Reason, Subject, Suggestion,
};

/// The content signature check of the classifier, the same table as for
/// directories. It gets the top directory of a volume and returns the
/// proof when the directory is build output or a cache. harava removes a
/// volume only as a whole, thus a signature deeper in the volume does not
/// count.
pub type SignatureCheck<'a> = &'a dyn Fn(&DirVisit<'_>) -> Option<Proof>;

/// What the podman rules need from the rest of harava.
pub struct Rules<'a> {
    pub config: &'a Config,
    pub mounts: &'a MountTable,
    pub now: Timestamp,
    pub signature: SignatureCheck<'a>,
    /// The names of the worktrees and local branches that exist, for the
    /// orphan rule. Leave out a branch whose pull request is merged. An empty
    /// set turns the orphan rule off.
    pub known_names: &'a BTreeSet<String>,
}

/// The result of [`classify`].
#[derive(Debug, Default)]
pub struct Findings {
    /// Automatic removals. Each has a proof.
    pub entries: Vec<PlanEntry>,
    /// Suggested removals, for a person to decide.
    pub suggestions: Vec<Suggestion>,
}

/// Applies the rules to all podman objects. Running containers, and the
/// images and volumes that a container uses (also a stopped one), are kept.
pub fn classify(inventory: &Inventory, rules: &Rules<'_>) -> Findings {
    let mut findings = Findings::default();
    for image in &inventory.images {
        let age = Age::of_time(inventory.image_age(&image.id));
        let subject = Subject {
            id: ItemId::for_object("podman-image", &image.id),
            name: image.display_name(),
            path: None,
            bytes: image.bytes,
            newest_change: age.known(),
        };
        let action = Action::PodmanImageRm {
            id: image.id.clone(),
            names: image.names.clone(),
            repo_digests: image.repo_digests.clone(),
        };
        let verdict = judge_image(image, inventory, age, rules);
        findings.add(subject, Class::ContainerImage, action, verdict, rules.now);
    }
    for container in &inventory.containers {
        let subject = Subject {
            id: ItemId::for_object("podman-container", &container.id),
            name: container.name.clone(),
            path: None,
            bytes: container.bytes,
            newest_change: container.newest_time,
        };
        let action = Action::PodmanContainerRm {
            id: container.id.clone(),
        };
        let verdict = judge_container(container, rules);
        findings.add(subject, Class::Container, action, verdict, rules.now);
    }
    suggest_kind_clusters(inventory, rules, &mut findings);
    let names: Vec<&str> = inventory.volumes.iter().map(|v| v.name.as_str()).collect();
    for volume in &inventory.volumes {
        let in_use = inventory
            .containers
            .iter()
            .any(|c| c.uses_volume(&volume.name));
        if in_use || !volume.plain {
            continue;
        }
        let Some(measured) = measure_volume(volume, rules) else {
            continue;
        };
        let age = Age::of_item(&measured.item);
        let subject = Subject {
            id: volume_id(volume),
            name: volume.name.clone(),
            path: None,
            bytes: measured.item.bytes,
            newest_change: age.known(),
        };
        let action = Action::PodmanVolumeRm {
            name: volume.name.clone(),
            created: volume.created.clone(),
        };
        let verdict = judge_volume(volume, &measured, age, rules, &names);
        findings.add(subject, Class::Volume, action, verdict, rules.now);
    }
    findings
}

enum Verdict {
    Keep,
    Remove(Proof),
    Suggest(Reason),
}

impl Findings {
    fn add(
        &mut self,
        subject: Subject,
        class: Class,
        action: Action,
        verdict: Verdict,
        now: Timestamp,
    ) {
        match verdict {
            Verdict::Keep => {}
            Verdict::Remove(proof) => self
                .entries
                .push(PlanEntry::automatic(subject, action, class, proof)),
            Verdict::Suggest(reason) => {
                self.suggestions
                    .push(Suggestion::item(subject, class, reason, Some(action), now))
            }
        }
    }
}

/// A dangling image, or an unused image with a registry digest, is
/// removed when it is old enough. A local-only image is a suggestion. An
/// image that `keep_images` of the config keeps is neither.
fn judge_image(image: &Image, inventory: &Inventory, age: Age, rules: &Rules<'_>) -> Verdict {
    let in_use =
        image.containers > 0 || inventory.containers.iter().any(|c| c.image_id == image.id);
    if in_use || keep::keeping_value(&rules.config.keep_images, image).is_some() {
        return Verdict::Keep;
    }
    let ages = &rules.config.age_days;
    let (proof, limit) = if image.dangling {
        let proof = Proof::new(Reason::DanglingImage, "the image has no name");
        (proof, ages.image)
    } else {
        let proof = image.registry_digest().and_then(|digest| {
            Proof::new(
                Reason::PullableImage,
                format!("podman can pull {digest} again"),
            )
        });
        (proof, ages.pullable_image)
    };
    match proof {
        Some(proof) if age.allows_removal(limit, rules.now) => Verdict::Remove(proof),
        // The proof applies later, when the image is old enough.
        Some(_) if age.known().is_some() => Verdict::Keep,
        Some(_) => suggest_if_old(age, Reason::AgeUnknown, ages.suggestion, rules.now),
        None => suggest_if_old(age, Reason::LocalOnlyImage, ages.suggestion, rules.now),
    }
}

/// A stopped container is a suggestion. A kind node is part of a cluster
/// suggestion, and an infra container goes away with its pod.
fn judge_container(container: &Container, rules: &Rules<'_>) -> Verdict {
    if !container.is_stopped() || container.infra || container.kind_cluster().is_some() {
        return Verdict::Keep;
    }
    suggest_if_old(
        Age::of_time(container.newest_time),
        Reason::StoppedContainer,
        rules.config.age_days.container,
        rules.now,
    )
}

/// One suggestion for each kind cluster with no running node. Its action is
/// `kind delete cluster`, which a person runs: a removal of the node
/// containers or volumes would leave the kind state wrong. The size and the
/// age come from the volumes of the nodes.
fn suggest_kind_clusters(inventory: &Inventory, rules: &Rules<'_>, findings: &mut Findings) {
    let mut clusters: BTreeMap<&str, Vec<&Container>> = BTreeMap::new();
    for container in &inventory.containers {
        if let Some(cluster) = container.kind_cluster() {
            clusters.entry(cluster).or_default().push(container);
        }
    }
    for (cluster, nodes) in clusters {
        if nodes.iter().any(|node| !node.is_stopped()) {
            continue;
        }
        let mut age = Age::of_time(nodes.iter().filter_map(|node| node.newest_time).max());
        let mut bytes = 0;
        let volumes: BTreeSet<&str> = nodes
            .iter()
            .flat_map(|node| &node.mounts)
            .filter(|mount| mount.kind == MountKind::Volume)
            .filter_map(|mount| mount.volume.as_deref())
            .collect();
        for name in volumes {
            let measured = inventory
                .volume(name)
                .filter(|volume| volume.plain)
                .and_then(|volume| measure_volume(volume, rules));
            if let Some(measured) = measured {
                bytes += measured.item.bytes;
                age = age.and(Age::of_item(&measured.item));
            }
        }
        if !age.allows_suggestion(rules.config.age_days.suggestion, rules.now) {
            continue;
        }
        let mut ids: Vec<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
        ids.sort_unstable();
        let subject = Subject {
            id: ItemId::for_object("kind-cluster", &format!("{cluster}\n{}", ids.join("\n"))),
            name: format!("kind cluster {cluster}"),
            path: None,
            bytes,
            newest_change: age.known(),
        };
        let mut suggestion =
            Suggestion::item(subject, Class::Volume, Reason::KindNode, None, rules.now);
        suggestion.hint = Some(format!("kind delete cluster --name {cluster}"));
        findings.suggestions.push(suggestion);
    }
}

/// The ID changes when a new volume gets the name of a removed one.
fn volume_id(volume: &Volume) -> ItemId {
    ItemId::for_object(
        "podman-volume",
        &format!("{}\n{}", volume.name, volume.created),
    )
}

struct Measured {
    item: Item,
    regular_files: u64,
    signature: Option<Proof>,
}

/// Walks the content of a volume for its size, its age and its signature.
/// A mount point in the volume makes the age unknown, as an unreadable part
/// does. `None` when the content directory does not exist.
fn measure_volume(volume: &Volume, rules: &Rules<'_>) -> Option<Measured> {
    let mut signature = None;
    let walk = fsops::walk(&volume.mount_point, rules.mounts, 0, |dir| {
        signature = (rules.signature)(dir);
        Visit::SkipBelow
    });
    match walk {
        Ok(walk) => {
            let mut item = walk.item;
            item.unreadable |= !walk.not_entered.is_empty();
            Some(Measured {
                item,
                regular_files: walk.regular_files,
                signature,
            })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some(Measured {
            item: Item {
                path: volume.mount_point.clone(),
                bytes: 0,
                newest_change: None,
                unreadable: true,
                device: 0,
                inode: 0,
            },
            regular_files: 0,
            signature: None,
        }),
    }
}

/// A volume class of the config (`volume_classes`), with the proof that
/// puts the volume in it.
struct VolumeClass {
    mode: VolumeMode,
    age_days: u32,
    proof: Proof,
}

/// ADR 0002: a volume that no container uses is removed automatically
/// only when it has a proof, its class is `auto` and its known age is over
/// the limit of the class. All other old volumes are suggestions.
fn judge_volume(
    volume: &Volume,
    measured: &Measured,
    age: Age,
    rules: &Rules<'_>,
    volume_names: &[&str],
) -> Verdict {
    let config = rules.config;
    let empty_anonymous =
        volume.is_anonymous() && !measured.item.unreadable && measured.regular_files == 0;
    let class = if empty_anonymous {
        Proof::new(
            Reason::EmptyAnonymousVolume,
            "anonymous volume with zero regular files",
        )
        .map(|proof| VolumeClass {
            mode: config.volume_classes.empty_anonymous,
            age_days: config.age_days.empty_volume,
            proof,
        })
    } else {
        measured
            .signature
            .clone()
            .and_then(|proof| volume_class(proof, config))
    };
    if let Some(class) = &class
        && class.mode == VolumeMode::Auto
    {
        if age.allows_removal(class.age_days, rules.now) {
            return Verdict::Remove(class.proof.clone());
        }
        // The class is automatic: the volume goes when it is old enough.
        if age.known().is_some() {
            return Verdict::Keep;
        }
    }
    let reason = if age.known().is_none() {
        Reason::AgeUnknown
    } else if is_orphan(&volume.name, volume_names, rules.known_names) {
        Reason::OrphanVolume
    } else if class.is_some() {
        Reason::VolumeSuggest
    } else {
        Reason::Old
    };
    suggest_if_old(age, reason, config.age_days.suggestion, rules.now)
}

/// Build output and build caches use the volume age limit, package download
/// caches their own limit. Other proofs have no volume class.
fn volume_class(proof: Proof, config: &Config) -> Option<VolumeClass> {
    let (classes, ages) = (&config.volume_classes, &config.age_days);
    let (mode, age_days) = match proof.reason() {
        Reason::CachedirTag | Reason::CargoTarget | Reason::NodeModules | Reason::PythonVenv => {
            (classes.build_output, ages.volume)
        }
        Reason::GoBuildCache => (classes.go_cache, ages.volume),
        Reason::ZigCache => (classes.zig_cache, ages.volume),
        Reason::PackageCache => (classes.package_cache, ages.package_cache),
        _ => return None,
    };
    Some(VolumeClass {
        mode,
        age_days,
        proof,
    })
}

/// The orphan rule gives only a suggestion reason. A volume is an orphan
/// when its name continues the name of another volume with `-<suffix>`, for
/// example `myapp-target-feature-x` after `myapp-target`, and no known
/// worktree or branch name is at the end of its name. A branch name also
/// matches with `/` changed to `-`, and by its last part after `/`.
fn is_orphan(name: &str, volume_names: &[&str], known_names: &BTreeSet<String>) -> bool {
    if known_names.is_empty() {
        return false;
    }
    let has_base = volume_names.iter().any(|base| {
        name.strip_prefix(base)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|suffix| !suffix.is_empty())
    });
    let ends_with = |known: &str| {
        !known.is_empty()
            && (name == known
                || name
                    .strip_suffix(known)
                    .is_some_and(|rest| rest.ends_with('-')))
    };
    let matches_known = known_names.iter().any(|known| {
        let last = known.rsplit('/').next().unwrap_or(known);
        ends_with(&known.replace('/', "-")) || ends_with(last)
    });
    has_base && !matches_known
}

fn suggest_if_old(age: Age, reason: Reason, days: u32, now: Timestamp) -> Verdict {
    if age.allows_suggestion(days, now) {
        Verdict::Suggest(reason)
    } else {
        Verdict::Keep
    }
}

/// What harava knows about the age of an object (ADR 0005).
#[derive(Debug, Clone, Copy)]
struct Age {
    /// The newest change that harava could read.
    newest_seen: Option<Timestamp>,
    /// A part could not be read, thus the real newest change can be newer
    /// than `newest_seen`.
    partial: bool,
}

impl Age {
    /// `None` is an unknown age.
    fn of_time(time: Option<Timestamp>) -> Self {
        Self {
            newest_seen: time,
            partial: time.is_none(),
        }
    }

    fn of_item(item: &Item) -> Self {
        Self {
            newest_seen: item.newest_change,
            partial: item.unreadable,
        }
    }

    fn and(self, other: Self) -> Self {
        Self {
            newest_seen: self.newest_seen.max(other.newest_seen),
            partial: self.partial || other.partial,
        }
    }

    /// The newest change, when it is known.
    fn known(self) -> Option<Timestamp> {
        if self.partial { None } else { self.newest_seen }
    }

    /// The age is known and at least `days`.
    fn allows_removal(self, days: u32, now: Timestamp) -> bool {
        model::age_days(self.known(), now).is_some_and(|age| age >= u64::from(days))
    }

    /// The age is at least `days`, or it is unknown (ADR 0005). An unknown
    /// age does not make a suggestion when a part that harava could read
    /// changed less than `days` ago.
    fn allows_suggestion(self, days: u32, now: Timestamp) -> bool {
        model::age_days(self.newest_seen, now).is_none_or(|age| age >= u64::from(days))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VolumeMode::{Auto, Suggest};
    use crate::fsops::EntryKind;
    use crate::podman::inventory::{KIND_LABEL, Mount};
    use jiff::SignedDuration;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn id(c: char) -> String {
        c.to_string().repeat(64)
    }

    /// `days` days and one hour after now. The files of a test are made now,
    /// thus at this time they are `days` days old.
    fn later(days: i64) -> Timestamp {
        Timestamp::now() + SignedDuration::from_hours(days * 24 + 1)
    }

    /// A stub of the signature table of the classifier.
    fn stub_signature(dir: &DirVisit<'_>) -> Option<Proof> {
        if dir.has("CACHEDIR.TAG", EntryKind::File) {
            Proof::new(Reason::CachedirTag, "CACHEDIR.TAG")
        } else if dir.has("registry", EntryKind::Dir) {
            Proof::new(Reason::PackageCache, "registry/")
        } else {
            None
        }
    }

    const ALPINE: &str = "docker.io/library/alpine:3.20";
    const LOCAL: &str = "localhost/myapp:dev";

    /// The digest that podman shows for a name.
    fn digest(name: &str) -> String {
        let repository = name.rsplit_once(':').map_or(name, |(repo, _)| repo);
        format!("{repository}@sha256:{}", id('f'))
    }

    struct World {
        dir: TempDir,
        inventory: Inventory,
        config: Config,
        known: BTreeSet<String>,
        mounts: MountTable,
    }

    impl World {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let records = dir.path().join("overlay-images");
            fs::create_dir(&records).unwrap();
            Self {
                inventory: Inventory {
                    images: Vec::new(),
                    containers: Vec::new(),
                    volumes: Vec::new(),
                    image_records: records,
                },
                dir,
                config: Config::default(),
                known: BTreeSet::new(),
                mounts: MountTable::default(),
            }
        }

        /// An image with its directory in the image storage. Podman does not
        /// mark it as dangling, also when it has no name.
        fn image(&mut self, c: char, names: &[&str]) -> String {
            let id = id(c);
            fs::create_dir(self.inventory.image_records.join(&id)).unwrap();
            self.inventory.images.push(Image {
                id: id.clone(),
                names: names.iter().map(|name| name.to_string()).collect(),
                repo_digests: names.iter().map(|name| digest(name)).collect(),
                dangling: false,
                containers: 0,
                bytes: 1000,
            });
            id
        }

        /// An image with no name that podman marks as dangling.
        fn dangling_image(&mut self, c: char) -> String {
            let id = self.image(c, &[]);
            self.inventory.images.last_mut().unwrap().dangling = true;
            id
        }

        /// A container that stopped now, with volume mounts.
        fn container(
            &mut self,
            c: char,
            state: &str,
            image: &str,
            volumes: &[&str],
        ) -> &mut Container {
            self.inventory.containers.push(Container {
                id: id(c),
                name: format!("myapp-{c}"),
                state: state.into(),
                image_id: image.into(),
                labels: BTreeMap::new(),
                infra: false,
                bytes: 4096,
                newest_time: Some(Timestamp::now()),
                mounts: volumes
                    .iter()
                    .map(|name| Mount {
                        kind: MountKind::Volume,
                        volume: Some(name.to_string()),
                        source: PathBuf::from("/data"),
                    })
                    .collect(),
            });
            self.inventory.containers.last_mut().unwrap()
        }

        fn kind_node(&mut self, c: char, state: &str, image: &str, volume: &str) {
            let node = self.container(c, state, image, &[volume]);
            node.labels
                .insert(KIND_LABEL.into(), "example-cluster".into());
        }

        /// A volume with files in its content directory. A path that ends
        /// with `/` is a directory.
        fn volume(&mut self, name: &str, anonymous: bool, files: &[&str]) -> PathBuf {
            let data = self.dir.path().join("volumes").join(name).join("_data");
            fs::create_dir_all(&data).unwrap();
            for file in files {
                let path = data.join(file);
                if file.ends_with('/') {
                    fs::create_dir_all(&path).unwrap();
                } else {
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(&path, b"content").unwrap();
                }
            }
            self.inventory.volumes.push(Volume {
                name: name.into(),
                mount_point: data.clone(),
                created: "2026-11-01T10:00:00Z".into(),
                anonymous,
                plain: true,
            });
            data
        }

        fn classify(&self, now: Timestamp) -> Findings {
            classify(
                &self.inventory,
                &Rules {
                    config: &self.config,
                    mounts: &self.mounts,
                    now,
                    signature: &stub_signature,
                    known_names: &self.known,
                },
            )
        }
    }

    fn entries(findings: &Findings) -> Vec<(&str, Reason)> {
        let mut rows: Vec<_> = findings
            .entries
            .iter()
            .map(|entry| (entry.subject.name.as_str(), entry.reason))
            .collect();
        rows.sort();
        rows
    }

    fn suggestions(findings: &Findings) -> Vec<(&str, Reason)> {
        let mut rows: Vec<_> = findings
            .suggestions
            .iter()
            .map(|suggestion| (suggestion.subject.name.as_str(), suggestion.reason))
            .collect();
        rows.sort();
        rows
    }

    fn nothing(findings: &Findings) -> bool {
        findings.entries.is_empty() && findings.suggestions.is_empty()
    }

    #[test]
    fn an_old_dangling_image_is_removed() {
        let mut world = World::new();
        let image = world.dangling_image('a');
        let findings = world.classify(later(7));
        assert_eq!(
            entries(&findings),
            [("aaaaaaaaaaaa", Reason::DanglingImage)]
        );
        let entry = &findings.entries[0];
        assert_eq!(entry.class, Class::ContainerImage);
        assert_eq!(
            entry.action,
            Action::PodmanImageRm {
                id: image,
                names: Vec::new(),
                repo_digests: Vec::new(),
            }
        );
        assert!(findings.suggestions.is_empty());
        assert!(nothing(&world.classify(later(6))));
    }

    #[test]
    fn an_image_with_no_name_that_podman_does_not_call_dangling_is_kept() {
        let mut world = World::new();
        world.image('a', &[]);
        let findings = world.classify(later(30));
        assert!(findings.entries.is_empty(), "{:?}", findings.entries);
        assert_eq!(
            suggestions(&findings),
            [("aaaaaaaaaaaa", Reason::LocalOnlyImage)]
        );
    }

    #[test]
    fn an_unused_image_with_a_registry_digest_is_removed_after_14_days() {
        let mut world = World::new();
        world.image('a', &[ALPINE]);
        let findings = world.classify(later(14));
        assert_eq!(entries(&findings), [(ALPINE, Reason::PullableImage)]);
        let evidence = findings.entries[0].evidence.as_deref().unwrap();
        assert!(evidence.contains(&digest(ALPINE)), "{evidence}");
        assert!(nothing(&world.classify(later(13))));
    }

    #[test]
    fn a_dangling_image_and_a_pullable_image_use_their_own_age_limits() {
        let mut world = World::new();
        world.config.age_days.image = 2;
        world.config.age_days.pullable_image = 5;
        world.dangling_image('a');
        world.image('b', &[ALPINE]);
        assert!(nothing(&world.classify(later(1))));
        assert_eq!(
            entries(&world.classify(later(2))),
            [("aaaaaaaaaaaa", Reason::DanglingImage)]
        );
        assert_eq!(
            entries(&world.classify(later(5))),
            [
                ("aaaaaaaaaaaa", Reason::DanglingImage),
                (ALPINE, Reason::PullableImage)
            ]
        );
    }

    #[test]
    fn an_image_that_a_container_uses_is_kept() {
        let mut world = World::new();
        let dangling = world.dangling_image('a');
        world.container('c', "exited", &dangling, &[]);
        world.image('b', &[ALPINE]);
        // Podman counts a container that the list does not show, for
        // example a build container.
        world.inventory.images[1].containers = 1;
        let findings = world.classify(later(30));
        assert!(findings.entries.is_empty());
        assert_eq!(
            suggestions(&findings),
            [("myapp-c", Reason::StoppedContainer)]
        );
    }

    #[test]
    fn a_local_only_image_is_only_a_suggestion() {
        let mut world = World::new();
        let image = world.image('a', &[LOCAL]);
        let findings = world.classify(later(30));
        assert!(findings.entries.is_empty());
        assert_eq!(suggestions(&findings), [(LOCAL, Reason::LocalOnlyImage)]);
        assert_eq!(
            findings.suggestions[0].action,
            Some(Action::PodmanImageRm {
                id: image,
                names: vec![LOCAL.to_owned()],
                repo_digests: vec![digest(LOCAL)],
            })
        );
        assert!(nothing(&world.classify(later(6))));
    }

    #[test]
    fn an_image_with_no_storage_directory_has_an_unknown_age() {
        let mut world = World::new();
        let image = world.image('a', &[ALPINE]);
        fs::remove_dir(world.inventory.image_records.join(image)).unwrap();
        let findings = world.classify(later(30));
        assert!(findings.entries.is_empty());
        assert_eq!(suggestions(&findings), [(ALPINE, Reason::AgeUnknown)]);
        assert_eq!(findings.suggestions[0].age_days, None);
    }

    #[test]
    fn a_kept_image_gives_no_entry_and_no_suggestion() {
        let mut world = World::new();
        let dangling = world.dangling_image('a');
        world.image('b', &[ALPINE]);
        world.image('c', &[LOCAL]);
        let unknown_age = world.image('d', &["registry.fedoraproject.org/fedora:44"]);
        fs::remove_dir(world.inventory.image_records.join(unknown_age)).unwrap();
        assert_eq!(world.classify(later(30)).entries.len(), 2);
        assert_eq!(world.classify(later(30)).suggestions.len(), 2);

        world.config.keep_images = vec![
            format!("sha256:{dangling}"),
            "alpine".into(),
            "myapp:dev".into(),
            "fedora:44".into(),
        ];
        assert!(nothing(&world.classify(later(30))));
    }

    #[test]
    fn a_dangling_image_is_kept_by_a_prefix_of_its_id_of_12_characters() {
        let mut world = World::new();
        let dangling = world.dangling_image('a');
        world.config.keep_images = vec![dangling[..11].to_owned()];
        assert_eq!(world.classify(later(7)).entries.len(), 1);
        world.config.keep_images = vec![dangling[..12].to_owned()];
        assert!(nothing(&world.classify(later(7))));
    }

    #[test]
    fn a_stopped_container_is_a_suggestion_and_a_running_one_is_not_touched() {
        let mut world = World::new();
        let image = world.image('a', &[LOCAL]);
        world.container('1', "exited", &image, &[]);
        world.container('2', "created", &image, &[]);
        world.container('3', "running", &image, &[]);
        world.container('4', "paused", &image, &[]);
        world.container('5', "exited", &image, &[]).infra = true;
        let findings = world.classify(later(7));
        assert!(findings.entries.is_empty());
        assert_eq!(
            suggestions(&findings),
            [
                ("myapp-1", Reason::StoppedContainer),
                ("myapp-2", Reason::StoppedContainer)
            ]
        );
        let first = &findings.suggestions[0];
        assert_eq!(first.class, Class::Container);
        assert_eq!(
            first.action,
            Some(Action::PodmanContainerRm { id: id('1') })
        );
        assert!(nothing(&world.classify(later(6))));
    }

    #[test]
    fn a_stopped_kind_cluster_is_one_suggestion_with_the_kind_command() {
        let mut world = World::new();
        world.config.volume_classes.empty_anonymous = Auto;
        let image = world.image('a', &["docker.io/kindest/node:v1.31.0"]);
        let (control, worker) = (id('1'), id('2'));
        world.volume(&control, true, &["lib/etcd/member/snap/db"]);
        // Empty, anonymous and its class is auto: a node uses it, thus kept.
        world.volume(&worker, true, &[]);
        world.kind_node('c', "created", &image, &control);
        world.kind_node('d', "exited", &image, &worker);

        let findings = world.classify(later(7));
        assert!(findings.entries.is_empty());
        assert_eq!(
            suggestions(&findings),
            [("kind cluster example-cluster", Reason::KindNode)]
        );
        let cluster = &findings.suggestions[0];
        assert_eq!(cluster.class, Class::Volume);
        assert_eq!(cluster.action, None);
        assert_eq!(
            cluster.hint.as_deref(),
            Some("kind delete cluster --name example-cluster")
        );
        assert!(cluster.subject.bytes > 0);
        assert!(nothing(&world.classify(later(6))));
    }

    #[test]
    fn a_kind_cluster_with_a_running_node_is_not_suggested() {
        let mut world = World::new();
        let image = world.image('a', &["docker.io/kindest/node:v1.31.0"]);
        world.volume(&id('1'), true, &["lib/etcd/db"]);
        world.volume(&id('2'), true, &["lib/etcd/db"]);
        world.kind_node('c', "exited", &image, &id('1'));
        world.kind_node('d', "running", &image, &id('2'));
        assert!(nothing(&world.classify(later(30))));
    }

    #[test]
    fn a_volume_that_a_stopped_container_uses_is_kept() {
        let mut world = World::new();
        world.config.volume_classes.build_output = Auto;
        world.volume("myapp-target", false, &["CACHEDIR.TAG", "debug/app"]);
        let image = world.image('a', &[LOCAL]);
        world.container('c', "exited", &image, &["myapp-target"]);
        let findings = world.classify(later(30));
        assert!(findings.entries.is_empty());
        assert_eq!(
            suggestions(&findings),
            [("myapp-c", Reason::StoppedContainer)]
        );
    }

    #[test]
    fn an_old_volume_with_a_signature_is_removed_when_its_class_is_auto() {
        let mut world = World::new();
        world.config.volume_classes.build_output = Auto;
        world.volume("myapp-target", false, &["CACHEDIR.TAG", "debug/app"]);
        let findings = world.classify(later(7));
        assert_eq!(entries(&findings), [("myapp-target", Reason::CachedirTag)]);
        let entry = &findings.entries[0];
        assert_eq!(entry.class, Class::Volume);
        assert_eq!(
            entry.action,
            Action::PodmanVolumeRm {
                name: "myapp-target".into(),
                created: "2026-11-01T10:00:00Z".into(),
            }
        );
        assert!(entry.subject.bytes > 0);
        assert!(entry.subject.newest_change.is_some());
        assert_eq!(entry.subject.path, None);
        assert!(findings.suggestions.is_empty());
        assert!(nothing(&world.classify(later(6))));
    }

    #[test]
    fn a_volume_with_a_signature_is_a_suggestion_while_its_class_is_suggest() {
        let mut world = World::new();
        world.volume("myapp-target", false, &["CACHEDIR.TAG", "debug/app"]);
        let findings = world.classify(later(7));
        assert!(findings.entries.is_empty());
        assert_eq!(
            suggestions(&findings),
            [("myapp-target", Reason::VolumeSuggest)]
        );
        assert_eq!(
            findings.suggestions[0].action,
            Some(Action::PodmanVolumeRm {
                name: "myapp-target".into(),
                created: "2026-11-01T10:00:00Z".into(),
            })
        );
        assert!(!findings.suggestions[0].group_decision);
        assert!(nothing(&world.classify(later(6))));
    }

    #[test]
    fn a_package_cache_volume_uses_the_package_cache_age() {
        let mut world = World::new();
        world.config.volume_classes.package_cache = Auto;
        world.volume("myapp-cargo", false, &["registry/index/crate"]);
        assert!(nothing(&world.classify(later(13))));
        let findings = world.classify(later(14));
        assert_eq!(entries(&findings), [("myapp-cargo", Reason::PackageCache)]);
    }

    #[test]
    fn a_volume_without_a_signature_at_its_top_is_only_a_suggestion() {
        let mut world = World::new();
        world.config.volume_classes.build_output = Auto;
        world.config.volume_classes.package_cache = Auto;
        world.volume("myapp-db", false, &["pgdata/base/1"]);
        // Source code with build output below it: not removed as a whole.
        world.volume("myapp-work", false, &["src/main.rs", "target/CACHEDIR.TAG"]);
        let findings = world.classify(later(30));
        assert!(findings.entries.is_empty());
        assert_eq!(
            suggestions(&findings),
            [("myapp-db", Reason::Old), ("myapp-work", Reason::Old)]
        );
        assert!(nothing(&world.classify(later(6))));
    }

    #[test]
    fn an_empty_anonymous_volume_is_removed_after_one_day_when_its_class_is_auto() {
        let mut world = World::new();
        world.config.volume_classes.empty_anonymous = Auto;
        let name = id('e');
        world.volume(&name, true, &["empty/dir/"]);
        let findings = world.classify(later(1));
        assert_eq!(
            entries(&findings),
            [(
                "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                Reason::EmptyAnonymousVolume
            )]
        );
        assert_eq!(
            findings.entries[0].action,
            Action::PodmanVolumeRm {
                name,
                created: "2026-11-01T10:00:00Z".into(),
            }
        );
        assert!(nothing(&world.classify(later(0))));
    }

    #[test]
    fn a_volume_with_a_file_or_a_name_is_not_an_empty_anonymous_volume() {
        let mut world = World::new();
        world.config.volume_classes.empty_anonymous = Auto;
        world.volume(&id('1'), true, &["file"]);
        world.volume("myapp-empty", false, &[]);
        // A hex name that podman does not mark as anonymous.
        world.volume(&id('2'), false, &[]);
        assert!(nothing(&world.classify(later(2))));
        let findings = world.classify(later(7));
        assert!(findings.entries.is_empty());
        assert_eq!(findings.suggestions.len(), 3);
        assert!(findings.suggestions.iter().all(|s| s.reason == Reason::Old));
    }

    #[test]
    fn an_empty_anonymous_volume_is_a_suggestion_while_its_class_is_suggest() {
        let mut world = World::new();
        assert_eq!(world.config.volume_classes.empty_anonymous, Suggest);
        world.volume(&id('e'), true, &[]);
        assert!(nothing(&world.classify(later(2))));
        let findings = world.classify(later(7));
        assert!(findings.entries.is_empty());
        assert_eq!(findings.suggestions[0].reason, Reason::VolumeSuggest);
    }

    #[test]
    fn an_unreadable_volume_has_an_unknown_age_and_is_only_a_suggestion() {
        let mut world = World::new();
        world.config.volume_classes.build_output = Auto;
        let data = world.volume("myapp-target", false, &["CACHEDIR.TAG", "locked/file"]);
        let locked = data.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable_anyway = fs::read_dir(&locked).is_ok();
        let old = world.classify(later(30));
        let young = world.classify(later(6));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if readable_anyway {
            return; // root can read the directory: nothing to test
        }
        assert!(old.entries.is_empty());
        assert_eq!(suggestions(&old), [("myapp-target", Reason::AgeUnknown)]);
        assert_eq!(old.suggestions[0].subject.newest_change, None);
        // The part that harava could read changed 6 days ago: not old.
        assert!(nothing(&young));
    }

    #[test]
    fn a_mount_point_in_a_volume_makes_its_age_unknown() {
        let mut world = World::new();
        world.config.volume_classes.build_output = Auto;
        let data = world.volume("myapp-target", false, &["CACHEDIR.TAG", "mnt/"]);
        world.mounts = MountTable::from_points([data.join("mnt")]);
        let findings = world.classify(later(30));
        assert!(findings.entries.is_empty());
        assert_eq!(
            suggestions(&findings),
            [("myapp-target", Reason::AgeUnknown)]
        );
    }

    #[test]
    fn a_volume_that_is_not_plain_is_kept() {
        let mut world = World::new();
        world.volume("myapp-tmpfs", false, &["file"]);
        world.inventory.volumes[0].plain = false;
        assert!(nothing(&world.classify(later(30))));
    }

    #[test]
    fn the_orphan_rule_changes_only_the_reason() {
        let mut world = World::new();
        world.config.volume_classes.build_output = Auto;
        for name in [
            "myapp-target",
            "myapp-target-feature-x",
            "myapp-target-old-idea",
        ] {
            world.volume(name, false, &["file"]);
        }
        world.known = ["main".to_string(), "user/feature-x".to_string()].into();
        let findings = world.classify(later(7));
        assert!(findings.entries.is_empty());
        assert_eq!(
            suggestions(&findings),
            [
                ("myapp-target", Reason::Old),
                ("myapp-target-feature-x", Reason::Old),
                ("myapp-target-old-idea", Reason::OrphanVolume),
            ]
        );
        assert!(nothing(&world.classify(later(6))));
        world.known.clear();
        let findings = world.classify(later(7));
        assert!(findings.suggestions.iter().all(|s| s.reason == Reason::Old));
    }

    #[test]
    fn orphan_names_compare_by_suffix() {
        let names = ["myapp-target", "myapp-target-a-b", "other"];
        let known = |names: &[&str]| -> BTreeSet<String> {
            names.iter().map(|name| name.to_string()).collect()
        };
        assert!(is_orphan("myapp-target-a-b", &names, &known(&["c"])));
        assert!(!is_orphan("myapp-target-a-b", &names, &known(&["a/b"])));
        assert!(!is_orphan("myapp-target-a-b", &names, &known(&["feat/b"])));
        assert!(!is_orphan("myapp-target-a-b", &names, &known(&["a-b"])));
        // No other volume is a prefix: not a name with a suffix.
        assert!(!is_orphan("myapp-target", &names, &known(&["c"])));
        assert!(!is_orphan("other", &names, &known(&["c"])));
        // A known name must match whole parts of the name.
        assert!(is_orphan(
            "myapp-target-a-b",
            &names,
            &known(&["-b", "x-b"])
        ));
    }

    #[test]
    fn a_volume_id_changes_when_a_new_volume_gets_the_name() {
        let mut world = World::new();
        world.volume("myapp-target", false, &[]);
        let old = world.inventory.volumes[0].clone();
        let mut new = old.clone();
        new.created = "2026-11-20T10:00:00Z".into();
        assert_eq!(volume_id(&old), volume_id(&old.clone()));
        assert_ne!(volume_id(&old), volume_id(&new));
    }
}
