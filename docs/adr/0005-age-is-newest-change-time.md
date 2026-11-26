# The age of an item is the newest change time of its files

Status: accepted.

The mtime of a directory changes only when an entry directly in it is added or removed, so a build directory that a person uses every day can look old. The access time is not reliable, because most systems mount with `relatime` or `noatime`. Podman does not record when a volume was last used. Thus harava walks the item and uses the newest mtime or ctime of all files in it as the age.

## Decision

- The age comes from the newest of the mtime and the ctime of each file and directory. `tar x`, `wget`, `cp -a` and `rsync -a` keep an old mtime, so a file that was copied today can look old. The ctime is always the time of the copy, because no program can set it.
- An item with no files uses the mtime and ctime of the directory itself.

## Consequences

- An item that a person only reads, and never writes, looks old. The `.keep` and `.keep-until` files and the exceptions in the preferences cover this case.
- `chmod`, `chown` and a rename also change the ctime. This makes an item look newer, never older, so it cannot cause a removal.
- When harava cannot read a part of an item, for example files in a container volume that a subuid owns, the age is unknown and the item is a suggestion.
- The walk reads the metadata of every file. The scan does this one time and uses the same walk for the sizes.
