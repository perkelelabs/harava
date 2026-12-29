# GNOME Shell extension

The extension `harava@repo.pet` in `extension/` shows the state of harava in the GNOME Shell top bar. Its menu opens a window with the lists (`extension/window/`, ADR 0006). They only show the output of harava commands and call `harava` commands (ADR 0001). They do not remove files and do not write `config.json`. They run each command with an asynchronous `Gio.Subprocess`, so a slow command does not block the Shell. A command that changes state (for example `clean`, `remove` or `config set`) runs to its end, also when GNOME Shell disables the extension or a window closes. Then it shows no result. A disable, or the close of a window, stops only the commands that read (`status`, `pending`, `history`, `config get`, `rule list`). Only "Quit" of the context menu or the Stop button stops a command of the window that changes state (see "Context menu" and "Window"). The window and the preferences window also read the state of `harava.timer` from systemd on the session bus. They do not start or change the timer.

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

`just install-replace` installs the binary, the units and the extension. When the extension is active, it then disables and enables the extension, so that the new menu runs in the same session. The new binary, the window with the lists and the preferences window need no such step: the extension starts `harava` for each call, and the windows have their own processes. A window that is open runs its old code until it closes.

GNOME Shell imports a module one time in a session, by its path. Thus `scripts/ext-pack.sh` puts the modules of the menu in a directory `code-<hash>`. The hash comes from the modules, and the file `code-dir` has the name of the directory. `extension.js` only imports the menu from that directory. At each enable, GNOME Shell reads `stylesheet.css` again.

- A new `extension.js` needs a new login. `install-replace` installs it and tells you to log out. It compares the time of the installed file with the start of GNOME Shell. The first update from a version with no `code-dir` also needs a new login.
- GNOME Shell reads `metadata.json` at the login. Until then, the "About" page of the preferences shows the old version of the extension.
- The disable removes the messages of the menu, as at the lock screen. A scan that runs continues to its end.
- GNOME Shell also disables, and enables again, the extensions that started after harava.
- An old version of the menu code stays in the memory of GNOME Shell until the logout.
- When the menu code has an error, the top bar shows no harava icon, and the log of GNOME Shell has the error. The extension stays active, so that the next `install-replace` can repair it.
- When the extension is not active, `install-replace` only installs the files. It does not enable the extension.

## Top bar

The top bar shows the harava icon and the free space, for example `31%`. The text is orange when free space is below the target, and red when free space is below half of the target (ADR 0003). The text is `!` when the extension cannot read the status. A blue dot at the top right of the icon shows that the menu has a message that you did not see (see "Messages").

The extension reads `harava status` when the menu opens and every 10 minutes.

The primary button of the mouse opens the menu (see "Menu"). The secondary button opens the context menu (see "Context menu").

## Menu

| Control | What it does |
|---|---|
| Window icon | Opens the window at the suggestions. See "Window". |
| Gear | Opens the preferences window. When it is open already, for example behind a different window, it comes to the front. GNOME Shell 46 does not open a second preferences window, and does not bring the open one to the front itself. |
| Messages | Below the header. See "Messages". |
| Bar | The used space. The marker shows the target. The striped part is the space that must stay free. |
| "Change" | Sets the free space target to 5, 10, 15, 20 or 25 percent: `harava config set target_free_percent N`. |
| Status card | Shows when `state` is not `ok`. It has no button. Below the target with items to remove, its text tells to examine the removal list, or, with no list, to make it with "Scan". |
| FREED TODAY, TOTAL FREED, RECLAIMABLE | Values from `harava status`. |
| Suggested removals | The sum of the suggestions. It opens the window at the suggestions. |
| Where is the rest? | The sum of the `usage` list. It opens the window at that list. |
| RECENT ACTIVITY | The last 4 removals. The usual image name shows complete. A longer name is cut in the middle with "…", so that the tag of an image shows and the menu stays narrow. Pango gives the rest of the width of the cut name to the "…", thus a small space shows after it. An image name from a pull by digest shows 8 hex characters of the digest, also when an older harava wrote the history line with the full digest. The icon of a row tells its kind: a pencil for a dry run, a check mark for a removal. The header has one "dry run" tag when a row is a dry run, and also one "removed" tag when the rows are mixed. "Show all" opens the window at the history. When all lines of `recent` are a dry run and the removal list has items, it opens the window at that list. |
| List card | Shows in the two modes when the removal list has items. It has one line, for example "Removal list: 950 items, 108 GB", and it is the first part of the button row, before "Scan" and "Pause", with the same height. The number is the count of the full list in the last status. The summary of the page "Removal list" tells the count of the selected sections, thus it can be smaller. The card opens the window at the list. The menu has no removal button: the page "Removal list" of the window removes (ADR 0008). |
| "Scan" | Runs `harava clean --dry-run`, which makes the list and removes nothing, also during a pause. The new list replaces the old one. With no list, "Scan" stays narrow next to "Pause" at the end of the row. |
| "Pause" | 1 hour, until tomorrow or until you resume: `harava pause 1h`, `until-tomorrow` or `forever`. When the automatic removal is paused, the button is "Resume" (`harava resume`). |

The menu closes the choice rows of "Change" and "Pause" when it closes.

The menu removes nothing. It runs `harava clean` only with `--dry-run`, in the two modes (ADR 0007). The removal list is the pending plan of `harava status` and `harava pending`.

While a scan runs, "Scan" shows a spinner, and "Scan" and the item "Scan" of the context menu do not react. A status that the menu reads during the scan shows or hides the list card, as at other times.

### Context menu

| Item | What it does |
|---|---|
| "Scan" | Runs `harava clean --dry-run`, as the button of the menu does, with and without a list. It removes nothing. While a scan runs, the item does not react. At the end, the menu gets a message and the icon gets the blue dot. |
| "Settings" | Opens the preferences window, as the gear does. |
| "About" | Opens a part of the menu with the version of harava, the `harava_version` of the status, and "View on GitHub". The version is "dev" when the menu has no status, for example when harava is missing. "View on GitHub" opens https://github.com/pre/harava/ in the default web browser. See [building.md](building.md), "Version". |
| "Quit" | Closes the window with the lists and the preferences window, then disables the extension, as the Extensions application does. The icon stays away, also after a new login, until you start the application "Harava" or enable the extension: `gnome-extensions enable harava@repo.pet`. Each start of the window enables the extension again. When the window runs a removal, or has a removal that waits for an earlier command of the window, "Quit" first asks "Stop the removal?". It also asks when the window does not answer in 2 seconds, because then the window can remove files. The question tells that "Quit" stops the removal in the middle, that an item can stay partly removed, and that the history can miss items that the removal removed. "Cancel" (also Escape) changes nothing. "Quit" sends SIGTERM to the harava commands of the window, closes the windows and disables the extension. The window application ends when its commands end. A scan of the menu continues to its end. The timer `harava.timer` is not a part of the extension: when it is on, it stays on, and "Quit" does not stop or ask about its removal. GNOME Shell also closes each window of the application `pet.repo.harava` itself, so that "Quit" closes also a window that started before an update and runs older code with no action `quit`. A disable for a different reason, for example the lock screen or an update, closes no window. |

The extension exports the object `/org/gnome/Shell/Extensions/Harava` with the interface `org.gnome.Shell.Extensions.Harava` on the session bus. The window calls its methods. They have no arguments:

- `Refresh`: the menu reads the status. It only reads.
- `OpenPreferences`: the same as the gear. It opens the preferences window, or brings the open one to the front.

## Window

The menu starts the window with `gjs -m window/main.js PAGE`. `PAGE` is `suggestions`, `list`, `usage` or `history`. `remove` and `dry-run` are old names of `list`, which a menu of older code can send. `remove` opens no question (ADR 0008). When the window is open already, it shows the page and comes to the front. You can move the window and change its size, and it stays open when a different window gets the focus. After you close it, open it again from the top bar or with the application "Harava". `scripts/ext-install.sh` installs the desktop entry `pet.repo.harava.desktop` for its name and its icon.

| Page | Content |
|---|---|
| Suggestions | `harava status`: one row for each suggestion or group, the largest first, with the size, the reason, the age and the class. A row shows the `hint` of the item, or of the first 3 members of a group, as a text that you can copy. An item with no `action` gets no removal choice, because harava does not remove it (for example a worktree with a detached HEAD). A group with such a member shows how many members harava cannot remove, and offers only "Keep 7d", "Keep all" and "Open". The buttons are in four columns: removal, "Keep 7d", keep and "Open". The column of a button that a row does not have stays empty, so a button has the same place in each row. |
| Removal list | Page name `list`. `harava pending --json`. The items are in sections: one section for each pair of `class` and `reason`, the largest first. The header row of a section has a check box, then an arrow and the title in one flat button, then the number of items and the size. The check box has no label: the title is its accessible name and its tooltip. It selects the section for "Remove selected…" (see "The question of the removal list"). The size is in the size column of the rows of the section. All sections are closed when the window opens. A click on the arrow or on the title shows the rows of the section below its header, the largest row first. These rows start under the title of the section. Each row shows why a rule removes the item (`reason_text` and `evidence`). "Decisions on the removal list" tells the buttons of the rows. When 10 or more items of a section have the same parent directory, and each item is smaller than 100 MB, one group row shows them at the place of their sum. A larger item keeps its own row. A group row has an arrow before its title. A click on the arrow or on the title shows the items below the row. An open section and an open group stay open when the window reads the list again. After a click or the space bar on an arrow or on a check box, the keyboard focus stays on that control, thus a second space bar changes it back. When a new read changes the section of the control with the focus (for example the number of items), the focus goes to the same control of the new header row. When the section is gone after the read, no control has the focus, so that the space bar changes no other section. The summary at the start of the page header tells the selection, for example "Selected: 1582 items, 36 GB". Its second line tells the time of the scan that made the list: "Scanned at 13:42" for a scan of today, else for example "Scanned at 26 Nov 13:42". When a part of the sections is selected, the line starts with the full list: "Total 1585 items, 44 GB. Scanned at 26 Nov 13:42". The page header has "Scan", "Show all" and "Remove selected…". "Scan" runs `harava clean --dry-run`, which removes nothing in the two modes. The new list replaces the old one. "Show all" opens all sections. When all sections are open, its text is "Collapse", and it closes all sections. "Remove selected…" opens the question of the list. With no selected section, it is not active. When a read gives a list of a different scan (its `created` time changed), the message "A new scan at HH:MM replaced the list." shows and stays until you close it. After "Scan" of the page, only the message of the scan shows. The items that harava removed leave the list. The items that it skipped, also an item that is gone, or could not remove stay in the list until the next scan. When `plan_id` is `null`, there is no plan, and the page tells that the list is empty and shows "Scan now", which runs `harava clean --dry-run`. When the output has no `plan_id` string (an old harava), the page shows the list with no removal and no check boxes, the summary tells the full list, and the page asks for an update of harava. |
| Where is the rest? | The `usage` list of `harava status`. A directory row has "Open" and "Add…". |
| History | `harava history --json --limit 2000`, in the groups Today, Yesterday, This week (from Monday) and Older, the largest entry of each group first. An image name from a pull by digest shows 8 hex characters of the digest. Above these groups, the group "Not removed" shows the items that the last removal of the window skipped or could not remove, the failed items first, each with the reason. `history.jsonl` has only removed items, thus this group goes when the window closes, and the next removal replaces it. |

The sizes of the four lists are bold and have a color by their size: yellow from 100 MB, brown from 1 GB (gold in the dark style), orange from 10 GB, and the normal text color below 100 MB. The list in the question of the removal list has no colors.

The header has "Settings" after the page names. It opens the preferences window, or brings the open one to the front, as the gear of the menu does, with the method `OpenPreferences` of the menu. When the extension is off, there is no menu, and the window calls the method `OpenExtensionPrefs` of GNOME Shell. Then a preferences window that is open already does not come to the front, and the message shows the error of GNOME Shell. When the window is 880 sp wide or less, "Settings" shows only its gear, so that the page names stay complete. When GNOME Shell does not open the preferences window, a message shows the error.

The window application (`pet.repo.harava`) exports two actions on the session bus at `/pet/repo/harava` (interface `org.gtk.Actions`), for "Quit" of the context menu:

- `removing`: a boolean state, true from the click that starts a removal (`remove` or `approve`) of the window until the removal ends, also while the removal waits for the earlier commands of the window. Only the window changes it.
- `quit`: sends SIGTERM to the running harava commands of the window, closes the window and its question, and starts no new command. The application ends when the commands end, so that their pipes stay open until then.

The extension reads `removing` with `Describe` and calls `quit` with `Activate`. It never starts the window for these calls. When no window runs, there is no question. A window of older code has no action `removing`: there is no question, because "Quit" only closes that window, and its removal runs to its end.

The window reads the list of a page when the page shows, when the window gets the focus and after each command. Only the rows that changed are new, so the list does not scroll to the top after a decision. The lists have no row limit, because the window makes widgets only for the rows on the screen. When a read fails, the page shows the error and "Try again".

The commands run one after the other, in the order of the clicks. A spinner in the header bar shows while a command runs or waits, and its hover tooltip shows the live status (for example "Scanning…", "Keeping…", or "Removing 42 of 1585 items: myapp-cache (12 GB freed)"), plus how many commands wait behind it.

While any removal runs (`approve` or `remove`, which pass `--progress` to harava), a compact flat stop icon button (`process-stop-symbolic`, tooltip "Stop removal") shows next to the header bar spinner. Clicking it sends `SIGTERM` to that removal only (without blocking later commands) and disables the button while stopping.

On the page "Removal list":

- While a scan runs, "Scan" (and "Scan now" when the list is empty) is disabled and shows a spinner with "Scanning…" (with a hover tooltip on its wrapper box), and "Remove selected…" is disabled.
- While a bulk removal from "Remove selected…" runs, the red "Remove selected…" button changes in place into a neutral clickable button with a spinner and live counter, for example "Stop (42 / 1585)", with the full status tooltip ending in "Click to stop." Clicking it sends `SIGTERM` to stop the removal cleanly and disables the button as "Stopping…". While the bulk removal runs, "Scan", the section check boxes, and the row action buttons on the page are disabled; section and group expand arrows stay active so you can inspect the list.

A message at the bottom tells the end of a command:

- After a removal, the message is the result that harava gives, for example "Removed 60 items, 101 GB. Skipped 2." When stopped early, it starts with "Stopped." and shows how many items stay in the list or remain, and stays until you close it or start a command. When one item was skipped or failed, the message has its name and the reason. The button of the message shows the history. When the removal skipped items or could not remove them, its label is "Show details", and the history starts with these items (see the page History). Else its label is "History".
- After a different command, it is a short text.
- When a command fails, it is the error text of harava.

A short text goes away after 5 seconds. A result with skipped items, failed items or notes stays until you close it or start a command, and an error text also. A long text scrolls.

When you close the window, the commands that run or wait continue to their end, and then the process ends. When a question is open, the first close only cancels the question.

A button with a text that ends in "…" always opens a question before its command.

### Decisions on suggestions

The commands are in [status.md](status.md), "Commands for decisions".

| Row button | Command |
|---|---|
| "Remove…" of an item | Only when the item has an `action`. A question comes first. Then `harava remove <ID> --json --progress`. |
| "Remove all…" of a group | Only when each member has an `action`. A question shows all members. "Remove these N" runs `harava remove <MEMBER_ID>... --json --progress` with all members of the status that the window showed. |
| "Remove now and later" | In the question of "Remove…" or "Remove all…", only when `group_decision` is `true`. `harava remove --standing <GROUP_ID> <MEMBER_ID>... --json --progress`. For a single item, the two IDs are the ID of the item. |
| "Keep" of an item | `harava keep <ID>`, with no question. With `group_decision`, a question offers "Keep this item" and "Keep now and later". |
| "Keep all" of a group | A question offers "Keep these N" (`harava keep <MEMBER_ID>...`) and "Keep now and later" (`harava keep --standing <GROUP_ID>`). |
| "Keep 7d" | `harava keep --days 7 <ID>...`. |
| "Open" | Shows the item in the file manager, or opens the directory of a group. An object with no path (an image, a container, a volume) has no "Open". |
| "Add…" of the usage page | Adds the directory as a cleaning path. A question comes first. Then `harava root add --policy suggest-only -- <PATH>`. harava refuses a path in the tool storage. |

### Decisions on the removal list

| Row button | Command |
|---|---|
| Check box of a section | No command. It selects the section for "Remove selected…" of the page header, and changes the summary of the page. All sections are selected at the start. |
| "Remove…" of an item | A short question comes first. Then `harava approve --plan <PLAN_ID> --only <ID> --json --progress`. |
| "Remove…" of a group row | A question shows all members of the row. "Remove these N" runs `harava approve --plan <PLAN_ID> --only <ID>... --json --progress`, with one `--only` for each member that the row showed. The other items of the list stay. |
| "Keep" of an item | `harava keep <ID>`, with no question and no time limit. harava takes the item out of the list. Each row that is not a container image has it, also a volume with no path. |
| "Keep" of a group row | A question comes first: "Keep N items in DIRECTORY?" It tells that harava does not remove or list these items, that the page Exceptions of the settings shows them as one decision, that "Cancel" there lists them again at the next scan, and that new items in the directory are not kept. "Keep these N" runs `harava keep --group "N items in DIRECTORY" <ID>...`, with the IDs of the members that the row showed. harava refuses the command when a member is not in the list now. |
| "Keep…" | Only on a row of a container image, at the place of "Keep". It keeps the image with a rule. See "Keep an image". |
| "Open" | Shows the item in the file manager. For a group row, it opens the directory. An item with no path (an image, a volume) has no "Open". |
| "Rule…" | Shows the setting of the rule that put the item in the list, and changes it. See "The rule question". |

The buttons of a row are in this order: "Remove…", "Keep" (or "Keep…" for an image), "Open", "Rule…". The column of a button that a row does not have stays empty, so a button has the same place in each row. The buttons are 32 px high and have less space around their text than a usual button, so that the texts of the row get the space. The second line of a group row wraps in a narrow window, so that it is complete.

After "Keep", the window reads the list again, and the row goes. The header of its section shows the new number and size, and a section with no item goes. The keyboard focus goes to the first control of the row that takes the place of the kept row, not to the top of the window. For a section header, the focus goes to its arrow, not to its check box, so that the space bar does not change a selection. This is also true after the question of a group row. After the last row of a section, this row is the header of the next section. This is also true when the kept row was the only row of its section, and the header of that section goes too. The message "Harava keeps PLACE. The removal list does not show it. You can cancel the decision on the page Exceptions of the settings. Then the next scan lists it again." stays until you close it or start a different command. For a group row, PLACE is "N items in DIRECTORY", and the message tells "them" in place of "it".

"Remove…" and "Keep" (of an item and of a group row) and the check boxes of the sections show only when the list has a plan ID. A list with no plan ID comes from an older harava, which keeps only suggestions. The columns of these buttons then stay empty. For "Remove…" of an item or of a group row, the window reads the plan again when the command runs, because the removal of an earlier item changes the plan ID. Each item must be in that plan exactly as the window showed it. Else no command runs, and the message tells that an item changed.

### The question of the removal list

"Remove selected…" of the page "Removal list" opens the question (ADR 0008). The question shows sums. The page is the place to examine the items and to keep or select them. Nothing is removed before a click on the red button of the question.

The window first records the scan of the list that the page shows (`created`). Then it waits for the commands of the earlier clicks, for example a "Keep" that changes the plan ID, and records the plan ID of the list that the page shows after them. Then it reads the list, the status and the timer, and the page shows the list that it read. When the read has a different scan or a different plan ID, the window opens no question, and the message "The list changed. Examine it, then remove again." stays until you close it. This occurs, for example, after a scan of the timer, or after "Scan" of the page that ends while the click waits. Only a scan changes `created`, thus a "Keep" before the click does not stop the question.

Selection of the sections: all sections are selected when the window opens. When a read gives a new section, the new section is selected when all sections of the page were selected. When one or more sections were not selected, the new section is not selected either, so that a new section does not go into a removal of some sections. "All sections are selected" means that each section of the list is selected: a section that is gone does not count. A section that you cleared stays not selected when it leaves the list and comes back in a later scan.

The question has:

- The title "Remove N items, SIZE?" with the sums of the selected sections. The line below it has the time of the scan that made the list, for example "Scanned at 26 Nov 13:42".
- One text row for each selected section: the title, the number of items and the size. The question has no check box of a section, no arrow and no item.
- When a section is not selected, the line "Not selected: K groups, M items, SIZE. They stay in the list."
- "What happens next" tells that harava examines each item again, that the removal is final, what stays, and what the automatic removal does (see the table).
- The red button "Remove N items, SIZE".
- "Cancel" has the focus at the start, thus Enter cancels. Escape, and a close of the window, also cancel. Enter does not press the red button, also when the button has the focus. A click or the space bar presses it.

With all sections selected, the command is `harava approve --plan <PLAN_ID> --json --progress`. With a part of the sections, it has `--only <ID>` for each item of the selected sections. The plan ID and the item IDs come from the list that the window read before the question. When the list changed after that, for example because of a new scan, the timer or the removal of one item, harava refuses the plan ID and removes nothing.

In the mode `dry-run`, the question has the check box "Turn on automatic removal" below "What happens next". It is off at the start of each question. harava changes the mode only together with the full list, thus the box is active only when all sections are selected. Else the text "Select all groups on the page to turn on automatic removal." shows below it. The box changes the last line of "What happens next" (see the table), but not the text of the red button. With the box on, the command is `harava approve --plan <PLAN_ID> --apply --json --progress`. In the mode `apply`, the question has no check box.

| Mode and timer | The text about the automatic removal |
|---|---|
| `dry-run` | "Automatic removal stays off." |
| `apply`, the timer is on | "Automatic removal is on: the timer makes its own list and removes it with no question." |
| `apply`, the timer is off | "Automatic removal is off: the timer does not run." |
| `apply`, the state of the timer is not known | "The mode is apply: when the timer runs, Harava removes its own list with no question." |
| `apply`, paused, the timer is not off | "Automatic removal is paused until 15:00.", or with no time |
| The box is on, the timer is on | "Automatic removal turns on: the timer makes its own list and removes it with no question." When harava is paused, the text of the pause. |
| The box is on, the timer is off or its state is not known | "The mode changes to apply. Harava removes nothing automatically until the timer runs." |

The timer is "on" when `harava.timer` is active or enabled, and "off" when it is neither or does not exist. When systemd gives no answer, its state is not known.

### The rule question

"Rule…" opens a question with the item, why it is in the list (`reason_text` and `evidence`), and the setting of its rule: the field `setting` of the entry (see "Setting" in [status.md](status.md)). A group row uses the setting of its members. Before the question, the window reads the value with `harava config get <KEY>`. For a setting of a root, it reads `harava config get roots` and takes the value of the root with the path `root`. A root that uses the default of its policy shows 0. When the read fails, or the root is not in the config, a message shows and no question opens.

- The editor is a number of days, 1 or more, or for a root 0 or more. For a size, it is a text with `K`, `M`, `G` or `T`, for example `15G`.
- "Save" runs `harava config set <KEY> <VALUE>`. For a root, the window reads `config get roots` again at the time of the command and uses the key `roots.<INDEX>.build_output_age_days`, because the list of roots can change. 0 saves `null`, the default of the policy. When the root is gone, or the value is not correct, no `config set` runs and the message tells why.
- After "Save", the message is, for example, "Go build cache limit is 20G now. The list is from the scan before this change." The window does not scan again. "Scan" makes a list with the new value. `approve` examines each item with the config of its time, thus a larger age limit protects an item at once. A larger Go build cache limit does not: "Remove…" removes the cache also below the limit.
- When `setting` is `null`, the question has no editor and offers "Open Settings", which opens the preferences window. For `standing_remove`, the text tells to cancel the standing rule on the page Exceptions. For `merged_pull_request`, it tells that only the policy of the path decides, on the page Paths. For a different reason, for example from an older harava, it tells that the window does not know the setting.
- "Cancel" is the default. Escape also cancels.

### Keep an image

"Keep…" adds the image to `keep_images` (see "Kept images" in [containers.md](containers.md)). The question has:

- The title "Keep NAME?", with the first name of the image (`names[0]` of the action). A name from a pull by digest shows 8 hex characters of the digest. A dangling image has no name: the title is "Keep image ID?", with the first 12 hex characters of the image ID.
- The text "Harava never removes or suggests this image. The rule follows the name: a new pull of the name moves the rule to the new image. You can remove the rule on the page Exceptions of the settings." For a dangling image, the sentence about the name is not there.
- The value that "Keep" adds: the name, or the full ID of a dangling image.
- "Cancel" is the default. Escape also cancels.

"Keep" runs `harava config get keep_images` at the time of the command, so that a change after the question stays. Then it runs `harava config set keep_images <JSON list>` with the value added. `config set` takes the kept images out of the removal list (see "Kept images" in [containers.md](containers.md)), and the window reads the list again: the row goes. The message is "Harava keeps NAME now. The removal list does not show it." It stays until you close it or start a different command. When the list has the value already, `config set` runs with the same list, so that a list from before the rule also loses the image. Then the message is "Harava keeps NAME already. The removal list does not show it now."

## Messages

The extension sends no desktop notifications. The results of the window show in the window. All other messages show in the message area of the menu, below the header. The area shows the newest 5 messages, the newest first. Each message has an icon for its kind (information, done or error), the text, the time (for example `14:05`, or `26 Nov 14:05` on a different day) and a close button that removes the message.

- A new scan: when `last_scan` changes and the scan found new suggestions or free space is below the target, for example "1 new suggested removal, 5.0 GB." and "Free space is 12%, below the target of 15%." The first status after the start of the extension is the base line. It gives no message.
- A command that you start from the menu ("Scan" of the two menus, "Pause", "Resume" and "Change"): a short text when the command is done, for example "The scan is done. Nothing was removed." or "The automatic removal is paused until tomorrow." When the command fails, the message is the error text of harava, for example "another harava run is active" while the timer runs `clean`.
- The start of the window: a message only when it fails.
- Each time free space goes from the target or more to below the target, the extension runs one `harava scan`. The scan removes nothing. It updates the suggestions, RECLAIMABLE and the status card, and its new `last_scan` gives the message about the free space. It does not change the removal list, because a person can have it open in the window (ADR 0007). Thus RECLAIMABLE and the status card can show a different sum than the list card until the next "Scan". This scan gives no "done" message, only a message when it fails. A change of the target is not a crossing: the extension compares only two statuses with the same target.

While the menu has a message that you did not see, the top bar shows a blue dot on the harava icon. When you open the menu, the dot goes away. A message that comes while the menu is open gives no dot.

An error of `harava status` is not a message. The menu shows it in place of the status (see "Errors"), and the top bar text is `!`.

At the lock screen, GNOME Shell disables the extension, and after the unlock it enables the extension again. The disable removes the menu and its messages. Thus after the unlock, the message list is empty again, also when it had messages that you did not see, and the icon has no dot. The extension starts a new base line. Thus a scan that ends while the screen is locked gives no message, and a crossing below the target during the lock gives no extra scan. A command that runs at the lock runs to its end, but gives no message. The status card and the top bar show the correct state after the unlock.

## Errors

The menu shows the error in place of the status:

- No `harava` binary: "Harava is not installed. Put the harava binary in PATH or in ~/.local/bin."
- `harava status` fails: "Cannot read the status." and the message of harava.
- The output is not a JSON object with a `version`, or the menu cannot show it (for example, a list is missing): "Cannot read the status." and the reason. The next read shows the status again when it is correct.
- The JSON has a higher `version` than the extension knows: the message asks for an update of the extension.

## Preferences window

The preferences window reads the config with `harava config get` and `harava rule list --json`, and the state of the timer from systemd. It changes the config only with harava commands. It never writes `config.json`. [config.md](config.md) describes each key. When harava fails, or the window cannot show the config, the window shows the error and "Try again".

| Page | Content and commands |
|---|---|
| Paths | The roots. For each root: the policy (`config set roots.N.policy`), the build output age (`config set roots.N.build_output_age_days`, 0 is the default of the policy) and "Remove" (`harava root remove <PATH>`, with the path as the config has it). Before a change of the policy or the age, the window reads `config get roots` and finds `N` from the path, because the list can change after the window read it. When the path is gone, a message shows and the window reads the config again. "Add a path" runs `harava root add --policy suggest-only -- <PATH>`. The `--` ends the options, so that harava reads a typed path that starts with `-` as a path and refuses it. |
| Exceptions | The glob patterns (`config set exceptions`), the kept container images with "Remove" and "Add" (`config set keep_images`), the standing rules with "Cancel" (`harava rule cancel <ID>`), and the keep decisions with "Cancel" (`harava unkeep <ID>`). A group decision from "Keep" of a group row of the removal list is one row, with the number of its members (`members` of `harava rule list --json`). Its "Cancel" runs `harava unkeep <GROUP_ID>`, and the next scan lists all its members again. |
| Limits | One age limit for each key of `age_days`, the size limits, and the free space target. |
| Volumes | "suggest" or "auto" for each class of container volume. |
| Mode | "Automatic removal": "Off (dry run)" is the mode `dry-run`, "On (apply)" is the mode `apply`. The page tells what the timer does in each mode, and that the buttons of the menu and the window work in the same way in the two modes. The row "Timer" shows if the timer is on or off. When it is off, the row has the command that starts it. The window does not start the timer. |
| About | The version of the extension and of harava (`harava --version`), and "Show history file", which opens the history file in its default application. This page also shows when harava fails. |

The changes run one after the other, in the order of the clicks. When harava refuses a change, a message shows the reason and the window reads the config again. For example, during a long `clean` harava refuses each change of the config with "another harava run is active". The newest message shows first. After a change of a list (paths, exceptions, kept images, rules, keep decisions), the window reads the config again.

## Tests

| Recipe | Function |
|---|---|
| `just ext-unit` | Runs `extension/test/unit.js` with `gjs`: the text formats, the levels, the crossing and the message text of a new scan in `format.js`, the page of "Show all", and the questions, the commands, the groups, the selection of the sections, the result messages and the rows of the window in `window/decide.js`. It needs no GNOME Shell. |
| `just ext-test` | Runs `ext-unit`, makes the package, and runs `extension/test/run-shell-test.sh`: the tests in an isolated headless GNOME Shell, the check of the preferences window, the window check and the window quit check. |
| `just ext-test <TEXT>` | Runs only the shell tests whose names contain `<TEXT>`, and no preferences check and no window checks. |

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

`PATH` of the sandbox has `extension/test/fake-harava` as `harava`, and links to the other programs of `/usr/bin` and `/bin`. It has no other `harava`, so the test of a missing binary is correct also when harava is installed. The fake answers with `extension/test/fixtures/`, writes each call to a log and removes nothing. A file `scenario` selects a fixture variant: `ok`, `below-target`, `critical`, `dry-run`, `paused`, `paused-forever`, `future-version`, `worktree-group`, `many` (long lists), `layout` (rows with different buttons), `error`, or a status that is not correct: `not-an-object`, `no-version` or `no-fields`. A file `plan_id` replaces the plan ID, as a new dry run does. The value `null` gives no plan, and `missing` gives an output with no `plan_id`. A file `pending.json` replaces the removal list of the fixtures. The files `skipped` and `failed` have the IDs of the items that a removal with `--json` does not remove, and `notes` has its notes. A file `busy` makes the commands that take the run lock fail: the scans, the removals, the decisions, `config set` and `root add|remove`. A file `slow` makes `remove` take 1 second.

Each test clicks with a virtual pointer, as a person does. Before each click, a pick of the stage makes sure that the point is on the widget. Then the test compares the log of the fake with the expected commands, and examines the widgets and the messages of the menu. The tests cover each control of the menu (also each pause length), the levels and the cards of each scenario, the scan button in the two modes with and without a list, also with a status that changes during the scan, the menu with no removal button, the messages, their limit and their close button, the dot on the icon, the one scan for each crossing, the error rows, a status that the menu cannot show, a missing binary, each link that opens the real window, its focus and that it stays open, the place, the height and the text color of the list card, the gear that opens the real preferences window and brings it to the front when it is behind a different window, each item of the context menu, "Quit" with no window, with the window and the preferences window open (the two windows close and the window process ends), with a window that does not answer (a stopped process: "Quit" asks, and "Cancel" keeps the window and the extension), and with a window of older code that has no action `quit`, a start of the window that adds the icon again after "Quit" and after a disable, the windows that stay open after a disable, and disable and enable, also during a scan. They also run the scripts of `just install-replace` in the sandbox: new code and a new style, a version with an error and its repair, a disabled extension, and a new `extension.js`. The fake `clean` writes output after its sleep and records in `output.log` if the write failed, so that a test finds the pipes that a disable closed. One test shows lists of different lengths, and makes sure that each button text is complete and that the menu stays narrow. After each test, the driver makes sure that GNOME Shell has no notification source and no notification of harava, and that the log of the fake has no removal: no `approve`, no `remove`, and no `clean` without `--dry-run`.

After the tests, the script searches the log of the shell for `JS ERROR`, critical GJS messages and unhandled promise rejections. The stack of a critical GJS message, for example "has been already disposed" after a use of a destroyed widget, is a part of the error. An error with `harava` in its message or stack is a failure. Errors of other Shell components show only as information.

### The preferences check

`extension/test/prefs-launcher.js --check` opens the preferences window with the window class of the GNOME Shell 46 extension service, on the display of the sandbox shell. It starts with a fake that fails, then with a config that the pages cannot show, clicks "Try again", and then examines the "About" page, opens the history file with a test application, and changes settings: a volume switch, an age limit, a policy, the mode, a new path, the removal of a path, and the cancel of a standing rule, of a keep decision and of a group decision, which is one row. It also examines the page "Mode" with a systemd that does not answer. It changes the roots in the config of the fake, as a change from outside the window does, and then changes a policy and an age in the window. It compares the log of the fake with the expected commands. The launcher refuses to run without `HARAVA_SANDBOX=1`, because it calls the `harava` in `PATH`.

### The window check

`extension/test/window-check.js` runs the application of `window/app.js` in the sandbox, on the display of the sandbox shell, and clicks its buttons: each decision and each answer of its question, the place of the buttons in rows with different buttons, a refused command, the order of two clicks, long lists, the start arguments, "Settings" in a narrow and a wide window, the preferences window that it opens or brings to the front, also when the extension is off, the removal of one listed item, the selection of the sections (the check box with its accessible name and tooltip, the summary and its second line, "Remove selected…" not active with no selection, a new section after a new read), the question of the removal list (its text rows, the line of the sections that are not selected, its command with all and with a part of the sections, the smallest window, and a close of the window), a plan that changed before the click, "Scan" and then at once "Remove selected…", "Keep" and then at once "Remove selected…" (the file `slow-keep`), the message of a new scan and its absence after "Scan" of the page, the result messages, a refused plan, a list that the timer cleared, a plan with no ID (no check boxes), no plan, the check box that turns on the automatic removal (not active with a cleared section), the sections of the removal list (all closed at the start, the arrow and the title in one button, the count at the left of the size, the size in the size column of the rows, the rows under the title of the section, "Show all" and "Collapse", open sections after a new read, and complete titles in a window 900 and 840 pixels wide), the keyboard focus after the space bar on the check box and the arrow of a section and on the arrow of a group row, the keyboard focus after a new read that changes the section of the focused control or that has no such section, the group rows of the removal list (closed, open, and the removal of a group), "Rule…" (a setting, a setting of a root, and a rule with no setting), "Keep…" of an image, the order and the height of the row buttons of each row kind, "Keep" of an item and of a volume (no question, the row goes, the message stays, the keyboard focus in an open section), "Keep" of a group row (the question, "Cancel", and `keep --group` with exactly the members), a refused "Keep", the complete second line of a group row in a window 840 and 1000 pixels wide, "Scan", a new path, the error page, "Open", and the close of the window during a removal. A virtual keyboard of the test shell presses Enter and Escape. A fake `org.freedesktop.systemd1` on the sandbox bus gives the state of the timer. The check compares the log of the fake with the expected commands, and makes sure that the menu reads the status after a command. It saves screenshots of the question, of the result, and of the sections of a long list in a window 900 and 840 pixels wide: all closed (`list-sections-closed-WIDTH.png`), one open (`list-sections-open-WIDTH.png`), one not selected (`list-not-selected-WIDTH.png`) and the question (`list-question-WIDTH.png`). It also shows each list with one size of each color (scenario `colors`) and saves the screenshots `colors-PAGE-light.png` and `colors-PAGE-dark.png`, so that a person can compare all size colors of a style in one picture. Each error in its log is a failure. It refuses to run without `HARAVA_SANDBOX=1`.

`window-check.js EXTENSION_DIR quit` runs in a second process, because "Quit" ends the application. It starts a slow keep (the file `slow-keep`) and, during the keep, a slow removal (the file `slow` of the fake gives its length in seconds). It makes sure that `removing` is true while the removal waits for the keep. Then it calls "Quit" of the menu. It makes sure that the question of GNOME Shell shows, that Escape ("Cancel") keeps the window, the removal and the extension, and that "Quit", clicked with the virtual pointer of the shell, closes the window, disables the extension, and stops the fake removal with SIGTERM. The fake records the signal in `output.log`.

### Not automated

- The 10-minute timer.
- The lock screen.
- The look of the menu, of the question and of the size colors. The tests save screenshots in the `shots` directory of the sandbox for a person to examine.
