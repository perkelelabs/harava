# GNOME Shell extension

The extension `harava@repo.pet` in `extension/` shows the state of harava in the GNOME Shell top bar. It only shows the output of `harava status` and calls `harava` commands (ADR 0001). It does not remove files and it does not write `config.json`. It runs each command with an asynchronous `Gio.Subprocess`, so a slow command does not block the Shell. A command that changes state (for example `clean`, `remove` or `config set`) runs to its end, also when GNOME Shell disables the extension or the preferences window closes. Then the extension does not read the status again and shows no result. A disable, or the close of the window, stops only the commands that read (`status`, `pending`, `history`, `config get`, `rule list`).

The extension supports GNOME Shell 46.

## Installation

1. Install the `harava` binary in a directory of the `PATH` of the session, or in `~/.local/bin`. The GNOME session often has no `~/.local/bin` in its `PATH`, thus the extension also looks there. It looks for the binary at each call, so you can install the binary after the extension.
2. Install the extension:

   ```sh
   just ext-install
   ```

   The recipe installs the extension to `$XDG_DATA_HOME/gnome-shell/extensions`, or to `~/.local/share/gnome-shell/extensions` when `XDG_DATA_HOME` is not set. `just ext-install <dir>` installs it to a different directory. `just ext-pack` makes the package `target/harava@repo.pet.zip`, with no test files.
3. Log out and log in. On Wayland, GNOME Shell loads a new extension only at the start of a session.
4. Enable the extension: `gnome-extensions enable harava@repo.pet`.

### Update with no logout

`just install-replace` installs the binary, the units and the extension. When the extension is active, it then disables and enables the extension, so that the new menu runs in the same session. The new binary and the new preferences window need no such step: the extension starts `harava` for each call, and the window has its own process.

GNOME Shell imports a module one time in a session, by its path. Thus `scripts/ext-pack.sh` puts the modules of the menu in a directory `code-<hash>`. The hash comes from the modules, and the file `code-dir` has the name of the directory. `extension.js` only imports the menu from that directory. At each enable, GNOME Shell reads `stylesheet.css` again.

- A new `extension.js` needs a new login. `install-replace` installs it and tells you to log out. It compares the time of the installed file with the start of GNOME Shell. The first update from a version with no `code-dir` also needs a new login.
- GNOME Shell reads `metadata.json` at the login. Until then, the "About" page of the preferences shows the old version of the extension.
- The disable removes the messages of the menu, as at the lock screen. A `clean` that runs continues to its end.
- GNOME Shell also disables, and enables again, the extensions that started after harava.
- An old version of the menu code stays in the memory of GNOME Shell until the logout.
- When the menu code has an error, the top bar shows no harava icon, and the log of GNOME Shell has the error. The extension stays active, so that the next `install-replace` can repair it.
- When the extension is not active, `install-replace` only installs the files. It does not enable the extension.

## Top bar

The top bar shows the harava icon and the free space, for example `31%`. The text is orange when free space is below the target, and red when free space is below half of the target (ADR 0003). The text is `!` when the extension cannot read the status. A blue dot at the top right of the icon shows that the menu has a message that you did not see (see "Messages").

The extension reads `harava status` when the menu opens and every 10 minutes.

## Menu

| Control | What it does |
|---|---|
| Gear | Opens the preferences window. |
| Messages | Below the header. See "Messages". |
| Bar | The used space. The marker shows the target. The striped part is the space that must stay free. |
| "Change" | Sets the free space target to 5, 10, 15, 20 or 25 percent: `harava config set target_free_percent N`. |
| Status card | Shows when `state` is not `ok`. Below the target with items to remove, it has a "Scan now" button in `dry-run` mode and a "Clean now" button in `apply` mode. |
| Dry run card | Shows in `dry-run` mode when the pending plan has items. It opens the list of `harava pending --json`, the largest item first. "Remove these" runs `harava approve --plan <PLAN_ID>`. "Remove and turn on automatic removal" runs `harava approve --plan <PLAN_ID> --apply`. A second dialog asks before the removal. When `plan_id` is `null`, there is no plan, and a message tells that the list is empty. When the output has no `plan_id` string (an old harava), the dialog shows the list with no approval and asks for an update of harava. |
| FREED TODAY, TOTAL FREED, RECLAIMABLE | Values from `harava status`. |
| Suggested removals | One row for each suggestion or group, with the size, the reason, the age and the class. A row shows the `hint` of the item, or of the first 3 members of a group. An item with no `action` gets no removal choice, because harava does not remove it (for example a worktree with a detached HEAD). A group with such a member shows how many members harava cannot remove, and offers only "Keep 7d", "Keep all" and "Open". The buttons are in four columns: removal, "Keep 7d", keep and "Open". The column of a button that a row does not have stays empty, and the hints come below the buttons, so a button has the same place in each row. |
| Where is the rest? | The `usage` list. A directory row has "Open" and "Add as cleaning path". |
| RECENT ACTIVITY | The last 4 removals. The icon of a row tells its kind: a pencil for a dry run, a check mark for a removal. The header has one "dry run" tag when a row is a dry run, and also one "removed" tag when the rows are mixed. "Show all" opens the history of `harava history --json --limit 2000`, in the groups Today, Yesterday, This week (from Monday) and Older, the largest entry of each group first. |
| "Scan now" | Only in `dry-run` mode, in place of "Clean now". Runs `harava clean --dry-run`, which makes the list for the dry run card and removes nothing. During a pause, the list does not change. The `--dry-run` keeps this true when the mode changed after the menu read the status. A spinner shows until the command stops. |
| "Clean now" | Only in `apply` mode. Runs `harava clean`, which removes the items that a rule proves safe to remove. A spinner shows until the command stops. |
| "Scan only" | Only in `apply` mode. Runs `harava scan`, which removes nothing. A spinner shows until the command stops. |
| "Pause" | 1 hour, until tomorrow or until you resume: `harava pause 1h`, `until-tomorrow` or `forever`. When the automatic removal is paused, the button is "Resume" (`harava resume`). |

The menu closes the choice rows of "Change" and "Pause" when it closes.

The lists have a limit, so that a long list does not make thousands of widgets in the Shell. "Suggested removals" and "Where is the rest?" show at most 20 rows, and a dialog shows at most 100 rows. Then a line tells how many more there are. The title of a dialog and the sums of the history groups count all items. The menu builds the rows of a submenu again only when its list changed, not at each read of the status.

### Decisions on suggestions

The commands are in [status.md](status.md), "Commands for decisions".

| Row button | Command |
|---|---|
| "Remove" of an item | Only when the item has an `action`. A dialog asks. Then `harava remove <ID>`. |
| "Remove all" of a group | Only when each member has an `action`. A dialog shows the members and asks. "Remove these N" runs `harava remove <MEMBER_ID>...` with all members of the status that the menu showed, also the members after the limit of the dialog. |
| "Remove now and later" | In the dialog of "Remove" or "Remove all", only when `group_decision` is `true`. `harava remove --standing <GROUP_ID> <MEMBER_ID>...`. For a single item, the two IDs are the ID of the item. |
| "Keep" of an item | `harava keep <ID>`, with no dialog. With `group_decision`, a dialog offers "Keep this item" and "Keep now and later". |
| "Keep all" of a group | A dialog offers "Keep these N" (`harava keep <MEMBER_ID>...`) and "Keep now and later" (`harava keep --standing <GROUP_ID>`). |
| "Keep 7d" | `harava keep --days 7 <ID>...`. |
| "Open" | Shows the item in the file manager, or opens the directory of a group. An object with no path (an image, a container, a volume) has no "Open". |
| "Add as cleaning path" | A dialog asks. Then `harava root add --policy suggest-only -- <PATH>`. harava refuses a path in the tool storage. |

The plan ID of `approve` comes from the `pending --json` output that the dialog showed. When a later dry run replaced the plan, harava refuses the approval and removes nothing.

## Messages

The extension sends no desktop notifications. The menu is the user interface of harava, and all messages show in the message area of the menu, below the header. The area shows the newest 5 messages, the newest first. Each message has an icon for its kind (information, done or error), the text, the time (for example `14:05`) and a close button that removes the message.

- A new scan: when `last_scan` changes and the scan found new suggestions or free space is below the target, for example "1 new suggested removal, 5.0 GB." and "Free space is 12%, below the target of 15%." The first status after the start of the extension is the base line. It gives no message.
- A command that you start from the menu ("Clean now", "Remove", "Keep", "Keep 7d", the approval of the dry run list, "Pause", "Resume", "Change", "Scan now", "Scan only" and "Add as cleaning path"): a short text when the command is done, for example "The automatic removal is paused until tomorrow." When the command fails, the message is the error text of harava, for example "another harava run is active" while the timer runs `clean`.
- "Open", "Show all" and the dry run card: a message only when they fail, or when the dry run list is empty.
- Each time free space goes from the target or more to below the target, the extension runs one `harava scan`. The scan removes nothing. It updates the suggestions and the status card, and its new `last_scan` gives the message about the free space. This scan gives no "done" message, only a message when it fails. A change of the target is not a crossing: the extension compares only two statuses with the same target.

While the menu has a message that you did not see, the top bar shows a blue dot on the harava icon. When you open the menu, the dot goes away. A message that comes while the menu is open gives no dot.

An error of `harava status` is not a message. The menu shows it in place of the status (see "Errors"), and the top bar text is `!`.

At the lock screen, GNOME Shell disables the extension, and after the unlock it enables the extension again. The disable removes the menu and its messages. Thus after the unlock, the message list is empty again, also when it had messages that you did not see, and the icon has no dot. The extension starts a new base line. Thus a scan that ends while the screen is locked gives no message, and a crossing below the target during the lock gives no extra scan. A command that runs at the lock runs to its end, but gives no message. The status card and the top bar show the correct state after the unlock.

## Errors

The menu shows the error in place of the status:

- No `harava` binary: "harava is not installed. Put the harava binary in PATH or in ~/.local/bin."
- `harava status` fails: "Cannot read the status." and the message of harava.
- The output is not a JSON object with a `version`, or the menu cannot show it (for example, a list is missing): "Cannot read the status." and the reason. The next read shows the status again when it is correct.
- The JSON has a higher `version` than the extension knows: the message asks for an update of the extension.

## Preferences window

The preferences window reads the config with `harava config get` and `harava rule list --json`. It changes the config only with harava commands. It never writes `config.json`. [config.md](config.md) describes each key. When harava fails, or the window cannot show the config, the window shows the error and "Try again".

| Page | Content and commands |
|---|---|
| Paths | The roots. For each root: the policy (`config set roots.N.policy`), the build output age (`config set roots.N.build_output_age_days`, 0 is the default of the policy) and "Remove" (`harava root remove <PATH>`, with the path as the config has it). Before a change of the policy or the age, the window reads `config get roots` and finds `N` from the path, because the list can change after the window read it. When the path is gone, a message shows and the window reads the config again. "Add a path" runs `harava root add --policy suggest-only -- <PATH>`. The `--` ends the options, so that harava reads a typed path that starts with `-` as a path and refuses it. |
| Exceptions | The glob patterns (`config set exceptions`), the standing rules with "Cancel" (`harava rule cancel <ID>`), and the keep decisions with "Cancel" (`harava unkeep <ID>`). |
| Limits | One age limit for each key of `age_days`, the size limits, and the free space target. |
| Volumes | "suggest" or "auto" for each class of container volume. |
| Mode | `dry-run` or `apply`. |
| About | The version of the extension and of harava (`harava --version`), and "Show history file", which opens the history file in its default application. This page also shows when harava fails. |

The changes run one after the other, in the order of the clicks. When harava refuses a change, a message shows the reason and the window reads the config again. For example, during a long `clean` harava refuses each change of the config with "another harava run is active". The newest message shows first. After a change of a list (paths, exceptions, rules, keep decisions), the window reads the config again.

## Tests

| Recipe | Function |
|---|---|
| `just ext-unit` | Runs `extension/test/unit.js` with `gjs`: the text formats, the levels, the crossing and the message text of a new scan in `format.js`. It needs no GNOME Shell. |
| `just ext-test` | Runs `ext-unit`, makes the package, and runs `extension/test/run-shell-test.sh`: the tests in an isolated headless GNOME Shell and the check of the preferences window. |
| `just ext-test <TEXT>` | Runs only the shell tests whose names contain `<TEXT>`, and no preferences check. |

`HARAVA_KEEP_SANDBOX=1 just ext-test` keeps the logs, the screenshots and `report.json`. After a failure, the script always keeps them and prints the directory.

### The isolated shell

The tests never use the session of the person who runs them. A nested shell opens a window in that session, so the tests use a headless shell:

- The script makes a temporary directory below `~/tmp`. `HOME`, all XDG directories, `XDG_RUNTIME_DIR` and `TMPDIR` are in it.
- `env -i` gives the shell only the variables of the sandbox. GSettings use the keyfile backend in the sandbox, not dconf.
- `dbus-run-session` starts a new session bus. The script stops before the first call when the address is empty or is the address of the bus of the user. It calls the shell only with `gdbus call --address <sandbox bus>`.
- `gnome-shell --headless --wayland --no-x11 --virtual-monitor 1600x1400` has its own Wayland display, seat and keyboard map, and no access to real input devices.
- At the end, also after a failure or an interrupt, the script stops the shell and every process that has the sandbox directory in its environment. Then it makes sure that none of these processes is still running.

### What the shell tests do

The sandbox has two extensions: `harava@repo.pet` from the package, and the test driver `harava-test-driver@repo.pet` from `extension/test/driver/`. The driver starts only when `HARAVA_SANDBOX=1`. It exports `RunTests` and `Eval` on the sandbox bus. It also owns `org.freedesktop.FileManager1` on that bus and records the calls, so "Open" starts no file manager.

`PATH` of the sandbox has `extension/test/fake-harava` as `harava`, and links to the other programs of `/usr/bin` and `/bin`. It has no other `harava`, so the test of a missing binary is correct also when harava is installed. The fake answers with `extension/test/fixtures/`, writes each call to a log and removes nothing. A file `scenario` selects a fixture variant: `ok`, `below-target`, `critical`, `dry-run`, `paused`, `paused-forever`, `future-version`, `worktree-group`, `many` (long lists), `layout` (rows with different buttons), `error`, or a status that is not correct: `not-an-object`, `no-version` or `no-fields`. A file `plan_id` replaces the plan ID, as a new dry run does. The value `null` gives no plan, and `missing` gives an output with no `plan_id`. A file `busy` makes the commands that take the run lock fail: the removals, the decisions, `config set` and `root add|remove`.

Each test clicks with a virtual pointer, as a person does. Before each click, a pick of the stage makes sure that the point is on the widget. Then the test compares the log of the fake with the expected commands, and examines the widgets, the dialogs and the messages of the menu. The tests cover each control of the menu (also each pause length, each choice of the decision dialogs and "Open" of a usage row), the levels and the cards of each scenario, the messages, their limit and their close button, the dot on the icon, the one scan for each crossing, the refused plan, a plan with no ID, the long lists, the error rows, a status that the menu cannot show, a missing binary, the gear that opens the real preferences window, a dialog that cannot get the input, and disable and enable, also during `clean` and with an open dialog. They also run the scripts of `just install-replace` in the sandbox: new code and a new style, a version with an error and its repair, a disabled extension, and a new `extension.js`. The fake `clean` writes output after its sleep and records in `output.log` if the write failed, so that a test finds the pipes that a disable closed. After each test, the driver makes sure that GNOME Shell has no notification source and no notification of harava.

After the tests, the script searches the log of the shell for `JS ERROR`, critical GJS messages and unhandled promise rejections. The stack of a critical GJS message, for example "has been already disposed" after a use of a destroyed widget, is a part of the error. An error with `harava` in its message or stack is a failure. Errors of other Shell components show only as information.

### The preferences check

`extension/test/prefs-launcher.js --check` opens the preferences window with the window class of the GNOME Shell 46 extension service, on the display of the sandbox shell. It starts with a fake that fails, then with a config that the pages cannot show, clicks "Try again", and then examines the "About" page, opens the history file with a test application, and changes settings: a volume switch, an age limit, a policy, the mode, a new path, the removal of a path, and the cancel of a standing rule and of a keep decision. It changes the roots in the config of the fake, as a change from outside the window does, and then changes a policy and an age in the window. It compares the log of the fake with the expected commands. The launcher refuses to run without `HARAVA_SANDBOX=1`, because it calls the `harava` in `PATH`.

### Not automated

- The 10-minute timer.
- The lock screen.
- The look of the menu. The tests save screenshots in the `shots` directory of the sandbox for a person to examine.
