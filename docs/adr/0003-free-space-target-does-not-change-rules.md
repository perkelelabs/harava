# The free space target does not change the removal rules

Status: accepted. ADR 0007: the extra scan does not change the removal list.

Some disk cleaners remove more when the disk is full. A lower age limit under disk pressure can remove a build directory that a person uses at that time. In harava, the free space target changes only what the user sees: the color of the top bar text, the status card, a message in the menu and one extra scan. The removal rules stay the same at all times.

## Consequences

- When the disk is below the target and nothing is safe to remove, harava shows this and points to the suggested removals. It does not remove more.
