# An uncertain item is a suggestion, not an automatic removal

Status: accepted.

A removal is final, and a developer directory can contain work that exists nowhere else. harava removes an item automatically only when a rule proves that the content is temporary or can be built again. All other old items go to the list of suggested removals, where a person decides.

## Decision

- An item is removed automatically only when its content matches a known signature, for example `CACHEDIR.TAG`, `pyvenv.cfg` or a Go build cache, and it is older than the age limit of its class.
- A name pattern alone, for example `*-target`, makes an item a suggestion, not a removal.
- A large item with no known class, a git repository with no remote or with a local remote, and an item with logs, results or scripts are suggestions.
- A container volume is a suggestion until the user changes its class to automatic in the preferences.

## Consequences

- A large and clearly old item can stay on the disk until a person examines the list. This is intentional.
- A new kind of build output is a suggestion until a content signature for it is added.
