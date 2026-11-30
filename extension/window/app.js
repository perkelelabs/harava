// The window with the lists of harava: suggestions, dry run, usage and
// history (ADR 0006). It runs in its own process. It reads the lists with
// harava commands and calls harava commands for the decisions
// (docs/status.md). It never removes a file itself (ADR 0001).
import Adw from 'gi://Adw?version=1';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Gtk from 'gi://Gtk?version=4.0';

import {details, formatAgo, formatBytes, plural, tildePath} from '../format.js';
import {isCancelled, runHarava, runHaravaJson} from '../harava.js';
import {approveDialogs, approveOne, decide, historyRows, itemIds, itemNames} from './decide.js';
import {ask} from './dialogs.js';
import {RowList, hbox, label, plainRow, planRow, suggestionRow, usageRow, vbox} from './rows.js';

export const APP_ID = 'pet.repo.harava';
const HISTORY_LIMIT = 2000;
const HOME = GLib.get_home_dir();

// Tells the menu to read the status, so that the top bar shows the new free
// space. When the extension is off, there is no menu, and the error means
// nothing.
function refreshMenu() {
    return new Promise(resolve => {
        Gio.DBus.session.call('org.gnome.Shell', '/org/gnome/Shell/Extensions/Harava',
            'org.gnome.Shell.Extensions.Harava', 'Refresh', null, null,
            Gio.DBusCallFlags.NO_AUTO_START, 2000, null, (connection, result) => {
                try {
                    connection.call_finish(result);
                } catch {
                    // No menu.
                }
                resolve();
            });
    });
}

// A summary, an optional row of buttons, and a list, or a text in place of
// them.
class ListPage {
    constructor(buildRow) {
        this._summary = label('', ['title-4']);
        this._detail = label('', ['caption', 'dim-label'], {wrap: true});
        this.actions = hbox(6, [], {valign: Gtk.Align.CENTER});
        this.list = new RowList(buildRow);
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
        this._summary.label = summary;
        this._detail.label = detail;
        this._detail.visible = detail !== '';
        this.list.update(rows);
        this.widget.visible_child_name = 'list';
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
        // The dry run list that the window shows: approveDialogs().
        this._plan = null;
        // The messages that show or wait.
        this._messages = [];

        this._stack = new Adw.ViewStack();
        this._pages = new Map([
            ['suggestions', this._suggestionsPage()],
            ['dry-run', this._dryRunPage()],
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
        header.pack_end(this._spinner);
        this._toasts = new Adw.ToastOverlay({child: this._stack});
        const content = new Adw.ToolbarView({content: this._toasts});
        content.add_top_bar(header);
        this.window = new Adw.ApplicationWindow({
            application: app,
            title: 'harava disk cleaner',
            icon_name: APP_ID,
            content,
            default_width: 900,
            default_height: 720,
            width_request: 760,
            height_request: 360,
        });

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

    // A name that the window does not know shows the first page.
    showPage(name) {
        this._stack.visible_child_name = this._pages.has(name) ? name : 'suggestions';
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
            keepDays: (item, days) => this._run(['keep', '--days', String(days), ...itemIds(item)],
                `harava keeps ${itemNames(item)} for ${days} days.`),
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

    _dryRunPage() {
        const view = new ListPage(row => planRow(row, {
            remove: item => this._approveOne(item),
            open: item => this._showInFileManager(item.path, true),
        }));
        const button = (text, scope, cssClasses) => {
            const widget = new Gtk.Button({label: text, css_classes: cssClasses});
            widget.connect('clicked', () => this._approve(scope));
            view.actions.append(widget);
        };
        button('Remove all', 'approve', ['destructive-action']);
        button('Remove all and turn on automatic removal', 'apply', []);
        return {
            title: 'Dry run',
            icon: 'document-edit-symbolic',
            view,
            read: () => runHaravaJson(['pending', '--json'], this._cancellable),
            show: pending => {
                // plan_id is null when there is no plan.
                if (pending.plan_id === null || pending.count === 0) {
                    this._plan = null;
                    view.showText('object-select-symbolic', 'The dry run list is empty',
                        'In dry run mode, "Scan now" in the menu makes the list.');
                    return;
                }
                this._plan = approveDialogs(pending, new Date());
                view.actions.visible = this._plan.canApprove;
                const {canApprove} = this._plan;
                view.showRows(this._plan.summary, this._plan.detail,
                    pending.entries.map(entry => ({entry, canApprove})));
            },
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
                    'The largest places that harava does not clean.', status.usage);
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
                const count = history.entries.length;
                if (count === 0) {
                    view.showText('document-open-recent-symbolic', 'harava has removed nothing yet', '');
                    return;
                }
                view.showRows(`The newest ${plural(count, 'removal', 'removals')}`,
                    'The largest of each group first.', historyRows(history.entries, new Date(), HOME));
            },
        };
    }

    async _decide(suggestion, decision) {
        const {question, command} = decide(suggestion, decision, HOME);
        const scope = question === null ? 'once' : await ask(this.window, question);
        if (scope !== null)
            await this._run(...command(scope));
    }

    // The plan of the click, also when the window reads a new list while the
    // question is open. harava then refuses the old plan.
    async _approve(scope) {
        const plan = this._plan;
        if (plan !== null && await ask(this.window, plan.question(scope)) !== null)
            await this._run(...plan.command(scope));
    }

    // Removes one entry of the dry run list. The message is the result that
    // harava gives for it, because harava can skip it. The read has no
    // cancellable: a click counts also when the window closes after it.
    async _approveOne(entry) {
        const {question, command} = approveOne(entry, HOME);
        if (await ask(this.window, question) === null)
            return;
        await this._run(async () => command(await runHaravaJson(['pending', '--json'], null)),
            output => output.split('\n')[0]);
    }

    // harava refuses a path in the tool storage.
    async _addRoot(entry) {
        const path = tildePath(entry.path, HOME);
        const answer = await ask(this.window, {
            title: `Add ${path} as a cleaning path?`,
            body: 'The policy is suggest-only: harava shows old items there as ' +
                'suggestions and removes nothing automatically. You can change the policy ' +
                'in the preferences.',
            rows: [],
            choices: [{label: 'Add', value: 'add', destructive: false}],
        });
        if (answer !== null) {
            await this._run(['root', 'add', '--policy', 'suggest-only', '--', entry.path],
                `${path} is a cleaning path now, with the policy suggest-only.`);
        }
    }

    // Runs a command that changes state, after the commands of the earlier
    // clicks. Then it reads the list again. `args` can be a function that
    // gives the arguments at that time, and `done` a function that gives the
    // message from the output. The application stays until the
    // command ends, also when the window closes: an exit in the middle would
    // close its pipes (harava.js).
    _run(args, done) {
        // A person who starts a command saw the earlier messages.
        this._messages.forEach(toast => toast.dismiss());
        this._messages = [];
        this._app.hold();
        this._setWaiting(1);
        this._queue = this._queue.then(async () => {
            try {
                await this._runNow(args, done);
            } finally {
                this._setWaiting(-1);
                this._app.release();
            }
        });
        return this._queue;
    }

    async _runNow(args, done) {
        let failure = null;
        let output = '';
        try {
            output = await runHarava(typeof args === 'function' ? await args() : args, null);
        } catch (error) {
            failure = error;
        }
        await refreshMenu();
        // After the window closes, the end of a command touches no widget.
        if (this._cancellable.is_cancelled())
            return;
        const message = typeof done === 'function' ? done(output) : done;
        this._showToast(failure === null ? message : failure.reason ?? failure.message, failure !== null);
        await this.reload();
    }

    _setWaiting(change) {
        this._waiting += change;
        this._spinner.spinning = this._waiting > 0;
    }

    // An error stays until a person closes it or starts a command.
    _showToast(text, isError) {
        const toast = new Adw.Toast({
            title: text,
            custom_title: label(text, [], {wrap: true, lines: 4}),
            timeout: isError ? 0 : 5,
            priority: isError ? Adw.ToastPriority.HIGH : Adw.ToastPriority.NORMAL,
        });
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
                        this._showToast(`Cannot open the file manager. ${error.message}`, true);
                }
            });
    }
}

export const HaravaApplication = GObject.registerClass(
class HaravaApplication extends Adw.Application {
    constructor() {
        super({application_id: APP_ID, flags: Gio.ApplicationFlags.HANDLES_COMMAND_LINE});
        this._current = null;
    }

    // A second start gives its page to the window that is open.
    vfunc_command_line(commandLine) {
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
