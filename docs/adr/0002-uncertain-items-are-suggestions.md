# An uncertain item is a suggestion, not an automatic removal

Status: accepted.

A removal is final, and a developer directory can contain work that exists nowhere else. harava removes an item automatically only when a rule proves that the content is temporary, or that it can be built or downloaded again. All other old items go to the list of suggested removals, where a person decides.

## Decision

- Only these proofs allow an automatic removal, and only when the item is older than the age limit of its class (the Go build cache has a size limit instead):
  - A content signature of build output or a cache, for example a `CACHEDIR.TAG` file with the correct header, a `pyvenv.cfg` with the venv layout, or the `README` of the Go build cache. harava removes only the directory that has the signature, not the item that contains it. A signature does not apply when the directory, or a directory below it, holds a git repository, a bare repository or a linked worktree.
  - A name that a temporary-file program makes: `tmp` followed by 8 characters from `[a-z0-9_]` (Python `tempfile`), `pytest-of-*`, `container_images_storage*` or `buildah-cache-*`. The pattern must match the full name of a top-level item. The proof does not apply when the item holds a git repository, a bare repository or a linked worktree: then the item is a suggestion.
  - The layout of a model download cache: a Hugging Face cache directory `models--*` with `snapshots/`, or a hauler store next to the hauler manifest that can fill it again. harava removes only the cache directory.
  - A merged pull request of a worktree (ADR 0004).
  - A container image that is dangling, or that no container uses and that has a registry digest, so that it can be pulled again.
  - The Go build cache of the user, when it is larger than its size limit. harava removes it only with `go clean -cache`.
- Any other name pattern, for example `*-target`, makes an item a suggestion, not a removal.
- These are suggestions: an item with no known class (of any size), model files outside a download cache, a git repository with no remote or with a local remote, an item with logs, results or scripts, a container image that exists only locally, and a stopped container.
- A container volume is a suggestion until the user changes its class to automatic in the preferences. Then harava removes a volume automatically only when no container uses it, and its content has a signature or it is an anonymous volume with zero regular files.
- A person can apply a decision on a suggestion, "remove" or "keep", to all similar suggestions: the same parent directory, the same class and the same reason. Git repositories and worktrees have no group decision: a person decides about each one. The person selects the scope: one time (only the suggestions shown now) or a standing rule. A standing rule is in the config, the preferences show it, and the person can cancel it. A standing "remove" rule uses the age limit of the class.

## Consequences

- A large and clearly old item can stay on the disk until a person examines the list. This is intentional.
- A new kind of build output is a suggestion until a content signature for it is added. Go output in a `bin/` directory and CMake output have no signature, so they are always suggestions.
- A model that a person downloads to a directory of their choice, not to a cache, is a suggestion.
- A standing "remove" rule is the only automatic removal without a proof. A person makes it, not the classifier.
