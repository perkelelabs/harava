# The lists are in a window of its own process, the menu is a summary

Status: accepted. Extends ADR-0001. ADR 0007 adds the removal from the list and renames the dry run list to the removal list.

A GNOME Shell menu holds the input grab, so it closes when a person clicks outside it, and a person cannot move it. A decision about a long list needs other windows at the same time, for example the file manager. Thus the suggestions, the dry run list, "Where is the rest?" and the history are in a GTK window (`extension/window/`), and the menu shows only the state and opens the window.

## Considered Options

- A floating panel in GNOME Shell: it can use the same widgets as the menu, but it is above all windows, is not in Alt-Tab, and its rows and its questions stay in the Shell process.
- A menu that stays open: the Shell does not let a person move it.
- The lists in the menu and also in the window: two sets of rows for the same decisions, because the Shell toolkit (St) and GTK cannot share widgets.

## Consequences

- The window continues when GNOME Shell disables the extension, for example at the lock screen, and when an update replaces the extension. An open window runs its old code until it closes.
- The window has no row limit. The Shell process has no list rows.
- On Wayland, the window cannot set or store its own position.
- After each command, the window calls `Refresh` of the extension on the session bus, so that the top bar shows the new free space.
