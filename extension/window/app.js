// The window with the lists of harava: suggestions, removal list, usage and
// history (ADR 0006). It runs in its own process. It reads the lists with
// harava commands and calls harava commands for the decisions
// (docs/status.md). It never removes a file itself (ADR 0001).
import Adw from 'gi://Adw?version=1';
import Gdk from 'gi://Gdk?version=4.0';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Gtk from 'gi://Gtk?version=4.0';
import Pango from 'gi://Pango';

import {details, formatAgo, formatBytes, plural, tildePath} from '../format.js';
import {isCancelled, runHarava, runHaravaConfig, runHaravaJson} from '../harava.js';
import {timerState} from '../timer.js';
import {
    approveGroup, approveOne, decide, groupRuleEntry, historyRows, itemIds, itemNames, keepEntry, keepGroupQuestion,
    keepImageCommand, keepImageQuestion, listRowKey, listSections, newScanMessage, newUnselected, notRemovedRows,
    removalList, removalQuestion, removalResult, ruleCommand, ruleQuestion, sectionKey, selection,
} from './decide.js';
import {ask, askKeepImage, askRemoval, askRule} from './dialogs.js';
import {RowList, hbox, label, plainRow, planRow, sizeCss, suggestionRow, usageRow, vbox} from './rows.js';

export const APP_ID = 'pet.repo.harava';
const EXTENSION_UUID = 'harava@repo.pet';
const HISTORY_LIMIT = 2000;
// At this width or less, the header has no place for the text "Settings".
const NARROW = 880;
const HOME = GLib.get_home_dir();

const MENU_PATH = '/org/gnome/Shell/Extensions/Harava';
const MENU_IFACE = 'org.gnome.Shell.Extensions.Harava';

// Calls a method of GNOME Shell, or of the menu with MENU_PATH. It never
// starts GNOME Shell.
function callShell(path, iface, method, params = null, timeout = 2000) {
    return new Promise((resolve, reject) => {
        Gio.DBus.session.call('org.gnome.Shell', path, iface, method, params, null,
            Gio.DBusCallFlags.NO_AUTO_START, timeout, null, (connection, result) => {
                try {
                    resolve(connection.call_finish(result));
                } catch (error) {
                    reject(error);
                }
            });
    });
}

// Tells the menu to read the status, so that the top bar shows the new free
// space. When the extension is off, there is no menu, and the error means
// nothing.
function refreshMenu() {
    return callShell(MENU_PATH, MENU_IFACE, 'Refresh').catch(() => {});
}

// Adds the icon to the top bar again after "Quit" of its context menu. When
// the extension is on, the call changes nothing. When GNOME Shell does not
// run, the error means nothing.
function enableMenu() {
    callShell('/org/gnome/Shell', 'org.gnome.Shell.Extensions', 'EnableExtension',
        new GLib.Variant('(s)', [EXTENSION_UUID])).catch(() => {});
}

// Opens the preferences window of the extension, as the gear of the menu does:
// the menu brings an open preferences window to the front. When the extension
// is off, there is no menu, and GNOME Shell opens the window.
async function openPreferences() {
    try {
        await callShell(MENU_PATH, MENU_IFACE, 'OpenPreferences');
    } catch {
        await callShell('/org/gnome/Shell', 'org.gnome.Shell.Extensions', 'OpenExtensionPrefs',
            new GLib.Variant('(ssa{sv})', [EXTENSION_UUID, '', {}]), 5000);
    }
}

// A summary, an optional row of buttons, and a list, or a text in place of
// them. `identify` gives the identity of a row (RowList).
class ListPage {
    constructor(buildRow, identify = null) {
        this._summary = label('', ['title-4']);
        this._detail = label('', ['caption', 'dim-label'], {wrap: true});
        this.actions = hbox(6, [], {valign: Gtk.Align.CENTER});
        this.list = new RowList(buildRow, identify);
        this._status = new Adw.StatusPage();
        this.widget = new Gtk.Stack();
        this.widget.add_named(new Adw.StatusPage({
            child: new Gtk.Spinner({spinning: true, width_request: 32, height_request: 32}),
        }), 'loading');
        this.widget.add_named(vbox(0, [
            hbox(12, [vbox(2, [this._summary, this._detail], {hexpand: true}), this.actions],
                {margin_top: 12, margin_bottom: 12, margin_start: 12, margin_end: 12}),
            new Gtk.Separator(),
            this.list.widget,
        ]), 'list');
        this.widget.add_named(this._status, 'status');
    }

    showRows(summary, detail, rows) {
        this.showSummary(summary, detail);
        this.list.update(rows);
        this.widget.visible_child_name = 'list';
    }

    showSummary(summary, detail) {
        this._summary.label = summary;
        this._detail.label = detail;
        this._detail.visible = detail !== '';
    }

    // The description of a status page is markup.
    showText(icon, title, description, button = null) {
        this._status.set({
            icon_name: icon,
            title,
            description: GLib.markup_escape_text(description, -1),
            child: button,
        });
        this.widget.visible_child_name = 'status';
    }
}

// The controller of one window. `window` is the GTK window.
export class HaravaWindow {
    constructor(app) {
        this._app = app;
        // Stops the reads when the window closes.
        this._cancellable = new Gio.Cancellable();
        // The commands run one after the other, in the order of the clicks.
        this._queue = Promise.resolve();
        this._waiting = 0;
        // The question of the removal list opens or is open.
        this._asking = false;
        // The messages that show or wait.
        this._messages = [];
        // The output of the last removal and the time of its end, for the
        // items that it did not remove.
        this._lastRemoval = null;

        this._stack = new Adw.ViewStack();
        this._pages = new Map([
            ['suggestions', this._suggestionsPage()],
            ['list', this._listPage()],
            ['usage', this._usagePage()],
            ['history', this._historyPage()],
        ]);
        for (const [name, page] of this._pages) {
            page.load = 0;
            this._stack.add_titled_with_icon(page.view.widget, name, page.title, page.icon);
        }

        this._spinner = new Gtk.Spinner();
        const header = new Adw.HeaderBar({
            title_widget: new Adw.ViewSwitcher({stack: this._stack, policy: Adw.ViewSwitcherPolicy.WIDE}),
        });
        header.pack_end(this._settingsButton());
        header.pack_end(this._spinner);
        this._toasts = new Adw.ToastOverlay({child: this._stack});
        const content = new Adw.ToolbarView({content: this._toasts});
        content.add_top_bar(header);
        this.window = new Adw.ApplicationWindow({
            application: app,
            title: 'Harava disk cleaner',
            icon_name: APP_ID,
            content,
            default_width: 900,
            default_height: 720,
            width_request: 840,
            height_request: 480,
        });
        // A narrow window shows only the gear of "Settings".
        const narrow = new Adw.Breakpoint({condition: Adw.BreakpointCondition.parse(`max-width: ${NARROW}sp`)});
        narrow.add_setter(this._settingsLabel, 'visible', false);
        this.window.add_breakpoint(narrow);

        this._stack.connect('notify::visible-child-name', () => this.reload());
        // The timer and the menu change the lists while a person uses a
        // different window.
        this.window.connect('notify::is-active', () => {
            if (this.window.is_active)
                this.reload();
        });
        this.window.connect('close-request', () => {
            this._cancellable.cancel();
            return false;
        });
        this.reload();
    }

    _settingsButton() {
        this._settingsLabel = new Gtk.Label({label: 'Settings'});
        const button = new Gtk.Button({
            child: hbox(6, [new Gtk.Image({icon_name: 'emblem-system-symbolic'}), this._settingsLabel]),
            tooltip_text: 'Settings',
            css_classes: ['flat'],
        });
        button.connect('clicked', () => this._openSettings());
        return button;
    }

    async _openSettings() {
        try {
            await openPreferences();
        } catch (error) {
            this._showToast({text: `Cannot open the settings. ${error.message}`, stays: true});
        }
    }

    // A page. `remove` and `dry-run` are other names of `list`: a menu of
    // older code sends them. `remove` opens no question (ADR 0008). A name
    // that the window does not know shows the first page.
    showPage(name) {
        const page = name === 'remove' || name === 'dry-run' ? 'list' : name;
        this._stack.visible_child_name = this._pages.has(page) ? page : 'suggestions';
        this.window.present();
    }

    // Reads the list of the page that shows. A list that the page cannot show
    // is an error, as a failed command is. Only the newest read of a page
    // counts.
    async reload() {
        const page = this._pages.get(this._stack.visible_child_name);
        const load = ++page.load;
        try {
            const data = await page.read();
            if (load === page.load && !this._cancellable.is_cancelled())
                page.show(data);
        } catch (error) {
            if (isCancelled(error) || load !== page.load)
                return;
            const retry = new Gtk.Button({
                label: 'Try again',
                halign: Gtk.Align.CENTER,
                css_classes: ['pill'],
            });
            retry.connect('clicked', () => this.reload());
            page.view.showText('dialog-error-symbolic', 'Cannot read the list', error.message, retry);
        }
    }

    _readStatus() {
        return runHaravaJson(['status'], this._cancellable);
    }

    _suggestionsPage() {
        const view = new ListPage(suggestion => suggestionRow(suggestion, {
            remove: item => this._decide(item, 'remove'),
            keep: item => this._decide(item, 'keep'),
            keepDays: (item, days) => this._command(['keep', '--days', String(days), ...itemIds(item)],
                `Harava keeps ${itemNames(item)} for ${days} days.`),
            open: item => this._showInFileManager(item.path, item.kind === 'item'),
        }));
        return {
            title: 'Suggestions',
            icon: 'user-trash-symbolic',
            view,
            read: () => this._readStatus(),
            show: status => {
                const count = status.suggestions.length;
                if (count === 0) {
                    view.showText('object-select-symbolic', 'No suggested removals', '');
                    return;
                }
                view.showRows(`${formatBytes(status.suggested_bytes)} in ${plural(count, 'place', 'places')}`,
                    details(`${formatBytes(status.free_bytes)} free of ${formatBytes(status.total_bytes)}`,
                        status.last_scan ? `scanned ${formatAgo(status.last_scan, new Date())}` : null),
                    status.suggestions);
            },
        };
    }

    _listPage() {
        // The keys of the open sections and of the open directory groups
        // stay when the window reads the list again. All sections are closed
        // when the window opens. `unselected` has the keys of the sections
        // that are not selected (newUnselected). `shown` is the list that the
        // page shows.
        const openSections = new Set();
        const openGroups = new Set();
        let unselected = new Set();
        let shown = null;
        // The keys of the sections that the page shows.
        let sectionKeys = [];
        // While "Scan" of the page runs, a list of a new scan gives no
        // message: the scan has its own message.
        let scanning = 0;
        // A click on an arrow keeps its widget: the open state is not in the
        // row data (RowList.update).
        const toggle = (keys, key) => {
            if (!keys.delete(key))
                keys.add(key);
            showList(shown);
        };
        const view = new ListPage(row => planRow(row, {
            isSelected: key => !unselected.has(key),
            // A click on a check box changes only the summary and the red
            // button, not the rows: the check box keeps the keyboard focus.
            select: (key, selected) => {
                if (selected)
                    unselected.delete(key);
                else
                    unselected.add(key);
                showSummary();
            },
            isOpen: key => openSections.has(key),
            toggleSection: key => toggle(openSections, key),
            remove: item => this._removeListed(item),
            keep: item => keepRow(row => row.entry?.id === item.id, sectionKey(item), () => this._keepListed(item)),
            open: item => this._showInFileManager(item.path, true),
            rule: item => this._askRule(item),
            keepImage: item => this._keepImage(item),
            removeGroup: group => this._removeGroup(group),
            keepGroup: group => keepRow(row => row.group?.key === group.key, sectionKey(group.entries[0]),
                () => this._keepGroup(group)),
            openGroup: group => this._showInFileManager(group.directory, false),
            ruleGroup: group => this._askRule(groupRuleEntry(group, HOME)),
            isGroupOpen: key => openGroups.has(key),
            toggle: group => toggle(openGroups, group.key),
        }), listRowKey);
        // The button of a row is not sensitive while its command runs, thus
        // it loses the keyboard focus, and its row can go. A question gives
        // the focus to the first control of the window when it closes. Then
        // the focus goes to the row at the same place, not to the top of the
        // window. When the kept row was the only row of its section, the
        // header of the section goes too, thus that place is one row higher.
        const keepRow = async (isRow, section, keep) => {
            const position = view.list.find(isRow);
            await keep();
            if (this.window.get_focus() === null || view.list.find(isRow) === -1)
                view.list.focus(sectionKeys.includes(section) ? position : position - 1);
        };
        // The summary tells the selection (removalList), and the red button
        // is active only with a selection.
        const showSummary = () => {
            const {summary, detail, canApprove, selection: chosen} = removalList(shown, unselected, new Date());
            view.showSummary(summary, detail);
            removeSelected.visible = canApprove;
            removeSelected.sensitive = canApprove && chosen.sections.length > 0;
        };
        const showList = pending => {
            const message = scanning === 0 ? newScanMessage(shown, pending, new Date()) : null;
            if (message !== null)
                this._showToast({text: message, stays: true});
            const rows = listSections(pending, openSections, openGroups);
            const keys = rows.filter(row => row.section).map(row => row.section.key);
            unselected = newUnselected(unselected, sectionKeys, keys);
            sectionKeys = keys;
            shown = pending;
            // plan_id is null when there is no plan.
            if (pending.plan_id === null || pending.count === 0) {
                view.showText('object-select-symbolic', 'The removal list is empty',
                    '"Scan" in the menu makes the list. The scan removes nothing.');
                return;
            }
            showAll.label = sectionKeys.every(key => openSections.has(key)) ? 'Collapse' : 'Show all';
            view.list.update(rows);
            showSummary();
            view.widget.visible_child_name = 'list';
        };
        // A new list replaces the list that the page shows. The scan removes
        // nothing in any mode (ADR 0007).
        const scan = new Gtk.Button({label: 'Scan'});
        scan.connect('clicked', async () => {
            scanning++;
            try {
                await this._command(['clean', '--dry-run'], 'The scan is done. Nothing was removed.');
            } finally {
                scanning--;
            }
        });
        view.actions.append(scan);
        const showAll = new Gtk.Button({label: 'Show all'});
        showAll.connect('clicked', () => {
            if (sectionKeys.every(key => openSections.has(key)))
                openSections.clear();
            else
                sectionKeys.forEach(key => openSections.add(key));
            showList(shown);
        });
        view.actions.append(showAll);
        const removeSelected = new Gtk.Button({label: 'Remove selected…', css_classes: ['destructive-action']});
        removeSelected.connect('clicked', () => this._removeList());
        view.actions.append(removeSelected);
        return {
            title: 'Removal list',
            icon: 'document-edit-symbolic',
            view,
            read: async () => {
                const [pending, status] = await Promise.all([
                    runHaravaJson(['pending', '--json'], this._cancellable),
                    this._readStatus(),
                ]);
                return {pending, status};
            },
            show: ({pending}) => showList(pending),
            // The list that the page shows, and its selection.
            shown: () => shown,
            selection: () => selection(shown, unselected),
        };
    }

    _usagePage() {
        const view = new ListPage(entry => usageRow(entry, {
            open: item => this._showInFileManager(item.path, false),
            addRoot: item => this._addRoot(item),
        }));
        return {
            title: 'Where is the rest?',
            icon: 'drive-harddisk-symbolic',
            view,
            read: () => this._readStatus(),
            show: status => {
                const count = status.usage.length;
                if (count === 0) {
                    view.showText('drive-harddisk-symbolic', 'No scan yet', 'A scan finds the largest places.');
                    return;
                }
                const bytes = status.usage.reduce((sum, entry) => sum + entry.bytes, 0);
                view.showRows(`${formatBytes(bytes)} in ${plural(count, 'place', 'places')}`,
                    'The largest places that Harava does not clean.', status.usage);
            },
        };
    }

    _historyPage() {
        const view = new ListPage(plainRow);
        return {
            title: 'History',
            icon: 'document-open-recent-symbolic',
            view,
            read: () => runHaravaJson(['history', '--json', '--limit', String(HISTORY_LIMIT)], this._cancellable),
            show: history => {
                const now = new Date();
                const count = history.entries.length;
                const notRemoved = this._lastRemoval === null ? []
                    : notRemovedRows(this._lastRemoval.report, this._lastRemoval.time, now, HOME);
                if (count === 0 && notRemoved.length === 0) {
                    view.showText('document-open-recent-symbolic', 'Harava has removed nothing yet', '');
                    return;
                }
                const title = count === 0 ? 'Harava has removed nothing yet'
                    : `The newest ${plural(count, 'removal', 'removals')}`;
                view.showRows(title, 'The largest of each group first.',
                    [...notRemoved, ...historyRows(history.entries, now, HOME)]);
            },
        };
    }

    async _decide(suggestion, decision) {
        const {question, command} = decide(suggestion, decision, HOME);
        const scope = question === null ? 'once' : await ask(this.window, question);
        if (scope === null)
            return;
        const [args, done] = command(scope);
        await (decision === 'remove' ? this._remove(args) : this._command(args, done));
    }

    // Asks about the selection of the page, and removes only that list:
    // harava refuses the plan ID of the question when the list changed
    // meanwhile. The read waits for the commands of the earlier clicks, for
    // example a "Keep", which change the plan ID. The page shows the new list,
    // and no question opens when the person did not see the list of the
    // read: when its scan is not the scan that the page showed at the click
    // (only a scan changes `created`), or its plan ID is not the ID that the
    // page showed after the earlier commands.
    async _removeList() {
        if (this._asking || this.window.visible_dialog !== null)
            return;
        this._asking = true;
        try {
            const page = this._pages.get('list');
            const created = page.shown()?.created;
            await this._queue;
            const planId = page.shown()?.plan_id;
            const [list, timer] = await Promise.all([page.read(), timerState(this._cancellable)]);
            page.load++;
            page.show(list);
            if (list.pending.created !== created || list.pending.plan_id !== planId) {
                this._showToast({text: 'The list changed. Examine it, then remove again.', stays: true});
                return;
            }
            const question = removalQuestion(list.pending, page.selection(),
                {status: list.status, timer, now: new Date()});
            if (question === null || this.window.visible_dialog !== null)
                return;
            const answer = await askRemoval(this.window, question);
            if (answer !== null)
                this._remove(question.command(answer.turnOn), true);
        } catch (error) {
            if (!isCancelled(error))
                this._showToast({text: `Cannot read the list. ${error.reason ?? error.message}`, stays: true});
        } finally {
            this._asking = false;
        }
    }

    // Removes one entry of the removal list. The read has no cancellable: a
    // click counts also when the window closes after it.
    async _removeListed(entry) {
        const {question, command} = approveOne(entry, HOME);
        if (await ask(this.window, question) !== null)
            await this._remove(async () => command(await runHaravaJson(['pending', '--json'], null)), true);
    }

    // Removes the members of a group row that the window showed.
    async _removeGroup(group) {
        const {question, command} = approveGroup(group, HOME);
        if (await ask(this.window, question) !== null)
            await this._remove(async () => command(await runHaravaJson(['pending', '--json'], null)), true);
    }

    // "Keep" of an entry of the removal list asks nothing. The message stays
    // until a person closes it.
    _keepListed(entry) {
        const {args, message} = keepEntry(entry, HOME);
        return this._command(args, message, true);
    }

    // "Keep" of a group row asks, because it keeps many items.
    async _keepGroup(group) {
        const {question, args, message} = keepGroupQuestion(group, HOME);
        if (await ask(this.window, question) !== null)
            await this._command(args, message, true);
    }

    // "Rule…" of a row: the question shows the value of the setting in the
    // config, and "Save" changes it with harava config set.
    async _askRule(entry) {
        const question = ruleQuestion(entry, HOME);
        let value = null;
        if (question.setting !== null) {
            try {
                value = await this._readSetting(question.setting);
            } catch (error) {
                if (!isCancelled(error))
                    this._showToast({text: `Cannot read the setting. ${error.reason ?? error.message}`, stays: true});
                return;
            }
        }
        const answer = await askRule(this.window, question, value);
        if (answer === 'settings')
            await this._openSettings();
        else if (answer !== null)
            await this._setRule(question.setting, answer);
    }

    // For a root, null is the default of its policy, which the question
    // shows as 0.
    async _readSetting(setting) {
        if (setting.root === null)
            return runHaravaConfig(['config', 'get', setting.key], this._cancellable);
        const roots = await runHaravaConfig(['config', 'get', 'roots'], this._cancellable);
        const root = roots.find(other => other.path === setting.root);
        if (root === undefined)
            throw new Error(`${setting.root} is not a cleaning path now.`);
        return root[setting.key] ?? 0;
    }

    // The index of a root comes from the config at the time of the command,
    // because the list of roots can change after the question opened.
    _setRule(setting, value) {
        return this._run(async () => {
            const roots = setting.root === null ? null : await runHaravaConfig(['config', 'get', 'roots'], null);
            const {args, message} = ruleCommand(setting, value, roots);
            await runHarava(args, null, this._app.terminate);
            return {text: message, stays: false};
        });
    }

    // "Keep…" of an image row. The kept images come from the config at the
    // time of the command, so that a change after the question stays. The
    // message stays until a person closes it.
    async _keepImage(entry) {
        const question = keepImageQuestion(entry);
        if (!await askKeepImage(this.window, question))
            return;
        await this._run(async () => {
            const current = await runHaravaConfig(['config', 'get', 'keep_images'], null);
            await runHarava(keepImageCommand(question.value, current), null, this._app.terminate);
            return {text: current.includes(question.value) ? question.already : question.added, stays: true};
        });
    }

    // harava refuses a path in the tool storage.
    async _addRoot(entry) {
        const path = tildePath(entry.path, HOME);
        const answer = await ask(this.window, {
            title: `Add ${path} as a cleaning path?`,
            body: 'The policy is suggest-only: Harava shows old items there as ' +
                'suggestions and removes nothing automatically. You can change the policy ' +
                'in the preferences.',
            rows: [],
            choices: [{label: 'Add', value: 'add', destructive: false}],
        });
        if (answer !== null) {
            await this._command(['root', 'add', '--policy', 'suggest-only', '--', entry.path],
                `${path} is a cleaning path now, with the policy suggest-only.`);
        }
    }

    // A command that changes state, and the message for its end.
    _command(args, done, stays = false) {
        return this._run(async () => {
            await runHarava(args, null, this._app.terminate);
            return {text: done, stays};
        });
    }

    // A removal of suggestions, or of the removal list with `isList`. Its
    // message is the result that harava gives. `args` can be a function that
    // gives the arguments at the time of the command. The removal counts from
    // the click, also while it waits for the commands of the earlier clicks,
    // so that "Quit" asks before it drops the removal.
    _remove(args, isList = false) {
        this._app.countRemoval(1);
        return this._run(async () => {
            try {
                const command = typeof args === 'function' ? await args() : args;
                const report = await runHaravaJson(command, null, this._app.terminate);
                this._lastRemoval = {report, time: new Date()};
                return removalResult(report, isList);
            } finally {
                this._app.countRemoval(-1);
            }
        });
    }

    // Runs a task after the tasks of the earlier clicks, shows the message
    // that it gives, and reads the list again. The application stays until
    // the task ends, also when the window closes: an exit in the middle would
    // close the pipes of its command (harava.js). Only the action `quit` stops
    // the command.
    _run(task) {
        // A person who starts a command saw the earlier messages.
        this._messages.forEach(toast => toast.dismiss());
        this._messages = [];
        this._app.hold();
        this._setWaiting(1);
        this._queue = this._queue.then(async () => {
            try {
                await this._runNow(task);
            } finally {
                this._setWaiting(-1);
                this._app.release();
            }
        });
        return this._queue;
    }

    async _runNow(task) {
        let message;
        try {
            message = await task();
        } catch (error) {
            message = {text: error.reason ?? error.message, stays: true};
        }
        await refreshMenu();
        // After the window closes, the end of a command touches no widget.
        if (this._cancellable.is_cancelled())
            return;
        this._showToast(message);
        await this.reload();
    }

    _setWaiting(change) {
        this._waiting += change;
        this._spinner.spinning = this._waiting > 0;
    }

    // A message with `stays`, for example an error, stays until a person
    // closes it or starts a command. `button` is the label of a button that
    // shows the history. A long text scrolls.
    _showToast({text, stays, button = null}) {
        const toast = new Adw.Toast({
            title: text,
            custom_title: new Gtk.ScrolledWindow({
                child: label(text, [], {
                    ellipsize: Pango.EllipsizeMode.NONE,
                    wrap: true,
                    wrap_mode: Pango.WrapMode.WORD_CHAR,
                }),
                hscrollbar_policy: Gtk.PolicyType.NEVER,
                propagate_natural_height: true,
                propagate_natural_width: true,
                max_content_height: 120,
            }),
            timeout: stays ? 0 : 5,
            priority: stays ? Adw.ToastPriority.HIGH : Adw.ToastPriority.NORMAL,
        });
        if (button !== null) {
            toast.button_label = button;
            toast.connect('button-clicked', () => this.showPage('history'));
        }
        this._messages.push(toast);
        this._toasts.add_toast(toast);
    }

    // An item shows in its folder, a directory opens.
    _showInFileManager(path, isItem) {
        const uri = Gio.File.new_for_path(path).get_uri();
        Gio.DBus.session.call('org.freedesktop.FileManager1', '/org/freedesktop/FileManager1',
            'org.freedesktop.FileManager1', isItem ? 'ShowItems' : 'ShowFolders',
            new GLib.Variant('(ass)', [[uri], '']), null, Gio.DBusCallFlags.NONE, -1,
            this._cancellable, (connection, result) => {
                try {
                    connection.call_finish(result);
                } catch (error) {
                    if (!isCancelled(error))
                        this._showToast({text: `Cannot open the file manager. ${error.message}`, stays: true});
                }
            });
    }
}

export const HaravaApplication = GObject.registerClass(
class HaravaApplication extends Adw.Application {
    constructor() {
        super({application_id: APP_ID, flags: Gio.ApplicationFlags.HANDLES_COMMAND_LINE});
        this._current = null;
        // Its cancel sends SIGTERM to the commands of the windows, and no new
        // command starts after it (harava.js).
        this.terminate = new Gio.Cancellable();
        this._removals = 0;
    }

    // The round ends of a toast cut a text that has many lines. A button of a
    // list row is 32 px high, 2 px less than a usual button, and has less
    // space at the start and the end of its text.
    vfunc_startup() {
        super.vfunc_startup();
        const style = new Gtk.CssProvider();
        style.load_from_string('toast { border-radius: 24px; }\n' +
            'button.harava-row-button { min-height: 24px; padding: 4px 6px; }');
        Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), style,
            Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION);
        this._installSizeColors();
        this._addQuitActions();
    }

    // For "Quit" of the menu (docs/extension.md). The application exports its
    // actions on the session bus. `removing` is true while a removal runs.
    _addQuitActions() {
        this._removing = new Gio.SimpleAction({name: 'removing', state: GLib.Variant.new_boolean(false)});
        // Only countRemoval changes the state.
        this._removing.connect('change-state', () => {});
        this.add_action(this._removing);
        const quit = new Gio.SimpleAction({name: 'quit'});
        quit.connect('activate', () => this._quit());
        this.add_action(quit);
    }

    // A removal starts (1) or ends (-1).
    countRemoval(change) {
        this._removals += change;
        this._removing.set_state(GLib.Variant.new_boolean(this._removals > 0));
    }

    // Stops the commands with SIGTERM and closes the window. The application
    // ends when the commands end: an exit before would close their pipes.
    _quit() {
        this.terminate.cancel();
        const window = this._current?.window;
        window?.visible_dialog?.force_close();
        window?.close();
    }

    // GTK 4.14 has no prefers-color-scheme: load the CSS again when the style changes.
    _installSizeColors() {
        const colors = new Gtk.CssProvider();
        const styleManager = Adw.StyleManager.get_default();
        const load = () => colors.load_from_string(sizeCss(styleManager.dark));
        styleManager.connect('notify::dark', load);
        load();
        Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), colors,
            Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    // A second start gives its page to the window that is open. Each start
    // also adds the icon to the top bar again.
    vfunc_command_line(commandLine) {
        enableMenu();
        if (this._current === null) {
            const current = this._current = new HaravaWindow(this);
            current.window.connect('close-request', () => {
                if (this._current === current)
                    this._current = null;
                return false;
            });
        }
        this._current.showPage(commandLine.get_arguments()[1]);
        return 0;
    }
});
