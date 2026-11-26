//! Rules that look only at a name: temporary names (a proof), and the names
//! of model files, work files and build output (suggestion reasons).

/// True when the full name is a name that a temporary-file program makes
/// (A2): `tmp` and 8 characters from `[a-z0-9_]` (Python `tempfile`),
/// `pytest-of-*`, `container_images_storage*` or `buildah-cache-*`. The
/// match is case-sensitive. Only a top-level item of a root can have this
/// proof.
pub fn is_temporary_name(name: &str) -> bool {
    is_python_tempfile_name(name) || name.starts_with("pytest-of-") || needs_podman_unshare(name)
}

/// True for the temporary names of Podman and Buildah. Their files can
/// belong to a subuid, so `podman unshare` removes them (B11).
pub fn needs_podman_unshare(name: &str) -> bool {
    name.starts_with("container_images_storage") || name.starts_with("buildah-cache-")
}

fn is_python_tempfile_name(name: &str) -> bool {
    name.len() == 11
        && name.starts_with("tmp")
        && name.as_bytes()[3..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The evidence text of a temporary name.
pub fn temporary_evidence(name: &str) -> String {
    if is_python_tempfile_name(name) {
        "the name matches tmp followed by 8 characters".to_owned()
    } else {
        let prefix = ["pytest-of-", "container_images_storage", "buildah-cache-"]
            .into_iter()
            .find(|prefix| name.starts_with(prefix))
            .unwrap_or_default();
        format!("the name starts with {prefix}")
    }
}

/// Model files: `*.safetensors`, `*.gguf`, `*.onnx`, `*.tar.zst`.
pub fn is_model_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [".safetensors", ".gguf", ".onnx", ".tar.zst"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

/// Logs, results or scripts: `*.log`, `*.csv`, `*.sh`, and `*.json` with
/// `result` in the name.
pub fn is_work_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [".log", ".csv", ".sh"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || (name.ends_with(".json") && name.contains("result"))
}

/// True when a part of the name, split at `-`, `_` and `.`, is a usual
/// name of build output, for example `myapp-target` or `build_debug`. A name
/// is never a proof (B1): this only gives the suggestion reason
/// `no_signature`.
pub fn looks_like_build_output(name: &str) -> bool {
    name.split(['-', '_', '.'])
        .any(|part| ["target", "build", "bin", "dist", "out"].contains(&part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_names_match_the_full_name_and_the_case() {
        for name in [
            "tmpk2j4h1x9",
            "tmp_a_b_c_d",
            "tmp12345678",
            "pytest-of-user",
            "container_images_storage",
            "container_images_storage1234",
            "buildah-cache-42",
        ] {
            assert!(is_temporary_name(name), "{name} must match");
        }
        for name in [
            "tmpK2J4H1X9",
            "tmp1234567",
            "tmp123456789",
            "xtmp1234567",
            "tmp-1234567",
            "tmp1234567.",
            "Pytest-of-user",
            "buildah-cache",
            "my-container_images_storage",
            "tmpä234567",
        ] {
            assert!(!is_temporary_name(name), "{name} must not match");
        }
    }

    #[test]
    fn podman_names_need_podman_unshare() {
        assert!(needs_podman_unshare("container_images_storage77"));
        assert!(needs_podman_unshare("buildah-cache-1"));
        assert!(!needs_podman_unshare("tmpk2j4h1x9"));
        assert!(!needs_podman_unshare("pytest-of-user"));
    }

    #[test]
    fn evidence_tells_which_pattern_matched() {
        assert_eq!(
            temporary_evidence("tmpk2j4h1x9"),
            "the name matches tmp followed by 8 characters"
        );
        assert_eq!(
            temporary_evidence("pytest-of-user"),
            "the name starts with pytest-of-"
        );
    }

    #[test]
    fn file_kinds_are_found_by_suffix() {
        assert!(is_model_file("model-q4.GGUF"));
        assert!(is_model_file("bundle.tar.zst"));
        assert!(!is_model_file("notes.tar.gz"));
        assert!(is_work_file("run.log"));
        assert!(is_work_file("bench_results.json"));
        assert!(is_work_file("setup.sh"));
        assert!(!is_work_file("package.json"));
        assert!(!is_work_file("main.rs"));
    }

    #[test]
    fn build_output_names_are_found_by_part() {
        for name in ["myapp-target", "target", "build_debug", "out", "app.bin"] {
            assert!(looks_like_build_output(name), "{name} must match");
        }
        for name in ["targets", "rebuild", "binary", "outbox", "myapp"] {
            assert!(!looks_like_build_output(name), "{name} must not match");
        }
    }
}
