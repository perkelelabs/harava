# Go binary holds all logic, the GNOME extension only shows it

Status: accepted.

The cleaner must run from a systemd timer with no desktop session, and its removal rules need tests that build real directory trees. Thus all classification and removal is in one Go binary, `harava`. The GNOME Shell extension only shows the output of `harava status` and calls `harava` commands. It never removes a file itself.

## Considered Options

- All logic in GJS in the extension: the timer needs a session, the rules cannot be tested without GNOME Shell, and an error in a long file walk can block the Shell main loop.
- Rust binary: equally possible, but Go gives a static binary with a shorter build and the standard library has all that the walk needs.

## Consequences

- The JSON of `harava status` is the contract between the two parts. Change it on purpose and update the two sides in the same commit.
- The extension calls the binary with an asynchronous `Gio.Subprocess`, so a slow scan does not block the Shell.
