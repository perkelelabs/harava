//! `keep_images` of the config: the images that harava never removes or
//! suggests. A value is an image name or an image ID. See
//! docs/containers.md, "Kept images".

use super::inventory::Image;

/// The value of `keep_images` that keeps the image, if a value does.
pub fn keeping_value<'a>(keep_images: &'a [String], image: &Image) -> Option<&'a str> {
    keep_images
        .iter()
        .map(String::as_str)
        .find(|value| keeps(value, &image.id, &image.names))
}

/// Whether a value of `keep_images` keeps the image with this ID and these
/// names, for example the image of a plan entry.
pub fn keeps_image(keep_images: &[String], id: &str, names: &[String]) -> bool {
    keep_images.iter().any(|value| keeps(value, id, names))
}

fn keeps(value: &str, id: &str, names: &[String]) -> bool {
    matches_id(value, id) || names.iter().any(|name| matches_name(value, name))
}

/// `sha256:<hex>` or `<hex>`: the start of the ID, 12 hex characters or
/// more, as the short ID of podman. Podman writes the ID in lowercase.
fn matches_id(value: &str, id: &str) -> bool {
    let hex = value.strip_prefix("sha256:").unwrap_or(value);
    hex.len() >= 12
        && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        && id.starts_with(&hex.to_ascii_lowercase())
}

/// Podman names are complete: `registry/path:tag`. A value with a registry
/// must name the same registry. A value with no registry is compared with
/// the path. For Docker Hub, `library/` can be left out. A value with no tag
/// matches all tags.
fn matches_name(value: &str, name: &str) -> bool {
    let (registry, path) = match name.split_once('/') {
        Some((registry, path)) if has_registry(name) => (registry, path),
        _ => ("", name),
    };
    let official = path
        .strip_prefix("library/")
        .filter(|_| registry == "docker.io");
    let forms = if has_registry(value) {
        [
            Some(name.to_owned()),
            official.map(|rest| format!("docker.io/{rest}")),
        ]
    } else {
        [Some(path.to_owned()), official.map(str::to_owned)]
    };
    forms
        .iter()
        .flatten()
        .any(|form| value == form || value == repository(form))
}

/// The rule of Docker and Podman: the first part of a name is a registry
/// when the name has a `/`, and the part has a `.` or a `:`, or is
/// `localhost`.
fn has_registry(reference: &str) -> bool {
    reference
        .split_once('/')
        .is_some_and(|(first, _)| first.contains(['.', ':']) || first == "localhost")
}

/// The name without its tag or digest. A `:` before the last `/` is the
/// port of the registry, not a tag.
fn repository(name: &str) -> &str {
    let name = name
        .split_once('@')
        .map_or(name, |(repository, _)| repository);
    let last = name.rfind('/').map_or(0, |slash| slash + 1);
    match name[last..].rfind(':') {
        Some(colon) => &name[..last + colon],
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn image(names: &[&str]) -> Image {
        Image {
            id: ID.into(),
            names: names.iter().map(|name| name.to_string()).collect(),
            repo_digests: Vec::new(),
            dangling: names.is_empty(),
            containers: 0,
            bytes: 1000,
        }
    }

    fn keeps(value: &str, names: &[&str]) -> bool {
        keeping_value(&[value.to_owned()], &image(names)).is_some()
    }

    #[test]
    fn a_value_matches_the_full_name() {
        assert!(keeps(
            "docker.io/library/fedora:44",
            &["docker.io/library/fedora:44"]
        ));
        assert!(keeps("localhost/myapp:dev", &["localhost/myapp:dev"]));
        assert!(keeps(
            "registry.example.org:5000/team/app:1",
            &["registry.example.org:5000/team/app:1"]
        ));
    }

    #[test]
    fn a_value_with_no_registry_matches_the_name_without_its_registry() {
        assert!(keeps(
            "fedora:44",
            &["registry.fedoraproject.org/fedora:44"]
        ));
        assert!(keeps("myapp:dev", &["localhost/myapp:dev"]));
        assert!(keeps("team/app:1", &["quay.io/team/app:1"]));
    }

    #[test]
    fn a_docker_hub_name_also_matches_without_library() {
        let names = ["docker.io/library/fedora:44"];
        assert!(keeps("fedora:44", &names));
        assert!(keeps("library/fedora:44", &names));
        assert!(keeps("docker.io/fedora:44", &names));
        // Only Docker Hub has the `library/` repositories.
        assert!(!keeps("fedora:44", &["quay.io/library/fedora:44"]));
    }

    #[test]
    fn a_value_with_no_tag_matches_all_tags() {
        assert!(keeps("fedora", &["docker.io/library/fedora:44"]));
        assert!(keeps("fedora", &["registry.fedoraproject.org/fedora:43"]));
        assert!(keeps(
            "docker.io/library/fedora",
            &["docker.io/library/fedora:latest"]
        ));
        assert!(keeps(
            "registry.example.org:5000/team/app",
            &["registry.example.org:5000/team/app:1"]
        ));
        // An image that was pulled by its digest has a name with the digest.
        let pinned = format!("quay.io/team/app@sha256:{ID}");
        assert!(keeps("team/app", &[&pinned]));
        assert!(keeps("quay.io/team/app", &[&pinned]));
        assert!(!keeps("team/app:1", &[&pinned]));
    }

    #[test]
    fn a_value_matches_any_name_of_the_image() {
        let names = ["localhost/mine:1", "registry.fedoraproject.org/fedora:44"];
        assert!(keeps("fedora:44", &names));
        assert!(keeps("mine", &names));
    }

    #[test]
    fn a_different_tag_repository_or_registry_does_not_match() {
        let names = ["registry.fedoraproject.org/fedora:44"];
        assert!(!keeps("fedora:43", &names));
        assert!(!keeps("fedora:4", &names));
        assert!(!keeps("fedora-toolbox:44", &names));
        assert!(!keeps("ora:44", &names));
        assert!(!keeps("fedora/fedora:44", &names));
        assert!(!keeps("quay.io/fedora:44", &names));
        assert!(!keeps("quay.io/fedora", &names));
        assert!(!keeps("registry.fedoraproject.org", &names));
        assert!(!keeps("44", &names));
        // A glob is not a pattern: it matches only the same text.
        assert!(!keeps("fedora:*", &names));
        assert!(!keeps("*", &names));
        // A value with a registry must have the same registry.
        assert!(!keeps("localhost/fedora:44", &names));
    }

    #[test]
    fn a_full_id_or_a_prefix_of_12_characters_matches_the_id() {
        assert!(keeps(&format!("sha256:{ID}"), &[]));
        assert!(keeps(ID, &[]));
        assert!(keeps(&ID[..12], &[]));
        assert!(keeps(&format!("sha256:{}", &ID[..12]), &[]));
        assert!(keeps(&ID[..12], &["docker.io/library/fedora:44"]));
        assert!(!keeps(&ID[..11], &[]));
        assert!(!keeps(&format!("sha256:{}", &ID[..11]), &[]));
        // Podman writes the ID in lowercase, a person can type it in uppercase.
        assert!(keeps(&ID[..12].to_ascii_uppercase(), &[]));
        assert!(!keeps("123456789abc", &[]), "not the start of the ID");
        assert!(!keeps(&format!("{ID}0"), &[]));
    }

    #[test]
    fn the_first_value_that_keeps_the_image_is_given() {
        let values = ["quay.io/other".to_owned(), "fedora".to_owned()];
        let image = image(&["docker.io/library/fedora:44"]);
        assert_eq!(keeping_value(&values, &image), Some("fedora"));
        assert_eq!(keeping_value(&values[..1], &image), None);
        assert_eq!(keeping_value(&[], &image), None);
    }
}
