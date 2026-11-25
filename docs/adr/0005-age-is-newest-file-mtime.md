# The age of an item is the mtime of its newest file

Status: accepted.

The mtime of a directory changes only when an entry directly in it is added or removed, so a build directory that a person uses every day can look old. The access time is not reliable, because most systems mount with `relatime` or `noatime`. Podman does not record when a volume was last used. Thus harava walks the item and uses the newest mtime of all files in it as the age.

## Consequences

- An item that a person only reads, and never writes, looks old. The `.keep` and `.keep-until` files and the exceptions in the preferences cover this case.
- The walk reads the metadata of every file. The scan does this one time and uses the same walk for the sizes.
