// The top bar button and its menu. It reads `harava status`, shows it, and
// calls harava commands for the controls (docs/status.md, docs/extension.md).
// It never removes a file and never writes config.json (ADR 0001).
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import St from 'gi://St';

import * as Animation from 'resource:///org/gnome/shell/ui/animation.js';
import * as Dialog from 'resource:///org/gnome/shell/ui/dialog.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as ModalDialog from 'resource:///org/gnome/shell/ui/modalDialog.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import {
    crossedBelowTarget, formatAgo, formatBytes, formatClock, formatDay,
    freePercent, haravaVersion, plural, recentTags, scanMessage, showAllPage, spaceLevel,
    targetBytes,
} from './format.js';
import {HaravaMissingError, isCancelled, runHarava, runHaravaJson} from './harava.js';
import {
    SpaceBar, StatColumn, button, hbox, iconButton, label, linkItem, messageRow,
    recentRow, recentTag, spacer, staticItem, vbox, wrap,
} from './rows.js';

const REFRESH_SECONDS = 10 * 60;
const TARGET_CHOICES = [5, 10, 15, 20, 25];
// The button text, the duration of `harava pause` and the message when the
// pause is set.
const PAUSE_CHOICES = [
    ['1 hour', '1h', 'The automatic removal is paused for 1 hour.'],
    ['Until tomorrow', 'until-tomorrow', 'The automatic removal is paused until tomorrow.'],
    ['Until I resume', 'forever', 'The automatic removal is paused until you resume it.'],
];
const RECENT_ROWS = 4;
// The messages of the menu, at most. A new message removes the oldest.
const MESSAGE_ROWS = 5;
const LEVEL_CLASSES = {warning: 'harava-warning', critical: 'harava-critical'};
const PROJECT_URL = 'https://github.com/pre/harava/';
// The window calls Refresh after each command that it runs, and
// OpenPreferences for its button "Settings".
const DBUS_PATH = '/org/gnome/Shell/Extensions/Harava';
const DBUS_IFACE = `<node><interface name="org.gnome.Shell.Extensions.Harava">
<method name="Refresh"/>
<method name="OpenPreferences"/>
</interface></node>`;
// GNOME Shell shows the preferences of an extension in a window of this
// application, with the name of the extension as the title.
const PREFS_APP_ID = 'org.gnome.Shell.Extensions';
// The window with the lists exports its actions `removing` and `quit` on the
// session bus.
const WINDOW_APP_ID = 'pet.repo.harava';
const WINDOW_ACTIONS_PATH = '/pet/repo/harava';

// Calls a method of org.gtk.Actions of the window. It never starts the window.
function callWindow(method, params) {
    return new Promise((resolve, reject) => {
        Gio.DBus.session.call(WINDOW_APP_ID, WINDOW_ACTIONS_PATH, 'org.gtk.Actions', method, params, null,
            Gio.DBusCallFlags.NO_AUTO_START, 2000, null, (connection, result) => {
                try {
                    resolve(connection.call_finish(result));
                } catch (error) {
                    reject(error);
                }
            });
    });
}

// 'removing' while the window runs a removal, 'idle' when it runs none or no
// window runs, and 'unknown' when the window does not answer. A window of
// older code has no action `removing`: Quit only closes it, and its removal
// runs to its end.
async function windowRemoval() {
    try {
        const reply = await callWindow('Describe', new GLib.Variant('(s)', ['removing']));
        const [[, , [state]]] = reply.recursiveUnpack();
        return state === true ? 'removing' : 'idle';
    } catch (error) {
        const noRemoval = error instanceof GLib.Error &&
            [Gio.DBusError.NAME_HAS_NO_OWNER, Gio.DBusError.INVALID_ARGS].some(code => error.matches(Gio.DBusError, code));
        return noRemoval ? 'idle' : 'unknown';
    }
}

const QUIT_QUESTIONS = {
    removing: 'The Harava window removes files now.',
    unknown: 'The Harava window does not answer. It can remove files now.',
};

export const HaravaIndicator = GObject.registerClass(
class HaravaIndicator extends PanelMenu.Button {
    _init(extension) {
        super._init(0.0, 'Harava');
        this._extension = extension;
        this._cancellable = new Gio.Cancellable();
        // The last status that harava gave without an error.
        this._status = null;
        this._refreshing = null;
        this._refreshAgain = false;
        this._scanning = false;
        this._pendingCount = 0;
        // The messages of the menu, the newest first: {kind, text, time}.
        this._messages = [];

        this._panelLabel = new St.Label({
            text: '',
            style_class: 'harava-panel-label',
            y_align: Clutter.ActorAlign.CENTER,
        });
        // A dot on the top right corner of the icon while the menu has a
        // message that the person did not see. BinLayout uses the alignment
        // of a child only when the child expands.
        this._marker = new St.Widget({
            style_class: 'harava-panel-marker',
            x_expand: true,
            y_expand: true,
            x_align: Clutter.ActorAlign.END,
            y_align: Clutter.ActorAlign.START,
            visible: false,
        });
        const icon = new St.Widget({
            layout_manager: new Clutter.BinLayout(),
            x_expand: false,
            y_expand: false,
            y_align: Clutter.ActorAlign.CENTER,
        });
        icon.add_child(new St.Icon({
            gicon: Gio.icon_new_for_string(`${extension.path}/icons/harava-symbolic.svg`),
            style_class: 'system-status-icon',
        }));
        icon.add_child(this._marker);
        const panelBox = new St.BoxLayout({style_class: 'panel-status-menu-box'});
        panelBox.add_child(icon);
        panelBox.add_child(this._panelLabel);
        this.add_child(panelBox);

        this.menu.box.add_style_class_name('harava-menu');
        this._buildHeader();
        this._buildStatusSection();
        this._buildContextMenu();

        this.menu.connect('open-state-changed', (_menu, open) => {
            if (open) {
                // The person sees the messages now.
                this._marker.visible = false;
                this._showMessages();
                this.refresh();
            } else {
                // The menu opens again with no choice row open.
                this._targetChoices.visible = false;
                this._pauseChoices.visible = false;
            }
        });
        this._dbus = Gio.DBusExportedObject.wrapJSObject(DBUS_IFACE, {
            Refresh: () => {
                this.refresh();
            },
            OpenPreferences: () => {
                this._openPreferences();
            },
        });
        this._dbus.export(Gio.DBus.session, DBUS_PATH);
        this._timeoutId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, REFRESH_SECONDS, () => {
            this.refresh();
            return GLib.SOURCE_CONTINUE;
        });
        this.refresh();
    }

    _onDestroy() {
        this._cancellable.cancel();
        GLib.source_remove(this._timeoutId);
        // A close gives the grab back. A destroy would keep it.
        this._quitDialog?.close();
        this._dbus.unexport();
        this._contextMenu.destroy();
        super._onDestroy();
    }

    _buildHeader() {
        this._modeTag = label('dry run', 'harava-tag');
        const header = staticItem('harava-header');
        header.add_child(hbox('harava-header-box', [
            label('Harava', 'harava-title'),
            this._modeTag,
            spacer(),
            iconButton('window-new-symbolic', 'Open the window', () => this._openWindow('suggestions')),
            iconButton('emblem-system-symbolic', 'Preferences', () => {
                this.menu.close();
                this._openPreferences();
            }),
        ]));
        this.menu.addMenuItem(header);

        this._messageSection = new PopupMenu.PopupMenuSection();
        this._messageSection.actor.visible = false;
        this.menu.addMenuItem(this._messageSection);

        this._errorLabel = wrap(label('', 'harava-error-text'));
        this._errorItem = staticItem('harava-error');
        this._errorItem.add_child(this._errorLabel);
        this._errorItem.visible = false;
        this.menu.addMenuItem(this._errorItem);
    }

    _buildStatusSection() {
        const section = new PopupMenu.PopupMenuSection();
        this._statusSection = section;
        section.actor.visible = false;
        this.menu.addMenuItem(section);

        this._freeLabel = label('', 'harava-free', {x_expand: true});
        this._percentLabel = label('', 'harava-percent');
        this._bar = new SpaceBar();
        const space = staticItem('harava-space');
        space.add_child(vbox('harava-space-box', [
            hbox('harava-row-line', [this._freeLabel, this._percentLabel]),
            this._bar,
        ]));
        section.addMenuItem(space);

        this._targetLabel = label('', 'harava-target', {x_expand: true});
        const target = staticItem('harava-target-row');
        target.add_child(hbox('harava-row-line', [
            this._targetLabel,
            button('Change', () => {
                this._targetChoices.visible = !this._targetChoices.visible;
            }, 'flat'),
        ]));
        section.addMenuItem(target);

        this._targetButtons = new Map(TARGET_CHOICES.map(percent =>
            [percent, button(`${percent}%`, () => this._setTarget(percent))]));
        this._targetChoices = staticItem('harava-choices');
        this._targetChoices.add_child(hbox('harava-row-buttons', [...this._targetButtons.values()]));
        this._targetChoices.visible = false;
        section.addMenuItem(this._targetChoices);

        this._buildStatusCard(section);

        this._freedToday = new StatColumn('FREED TODAY');
        this._freedTotal = new StatColumn('TOTAL FREED');
        this._reclaimable = new StatColumn('RECLAIMABLE');
        const stats = staticItem('harava-stats');
        stats.add_child(hbox('harava-stats-box',
            [this._freedToday.actor, this._freedTotal.actor, this._reclaimable.actor]));
        section.addMenuItem(stats);

        this._suggestionsItem = linkItem(() => this._openWindow('suggestions'));
        section.addMenuItem(this._suggestionsItem);
        this._usageItem = linkItem(() => this._openWindow('usage'));
        section.addMenuItem(this._usageItem);

        const recentHeader = staticItem('harava-recent-header');
        recentHeader.add_child(hbox('harava-row-line', [
            label('RECENT ACTIVITY', 'harava-stat-title'),
            this._recentDryRunTag = recentTag(true),
            this._recentRemovedTag = recentTag(false),
            spacer(),
            button('Show all', () => this._openWindow(showAllPage(this._status)), 'flat'),
        ]));
        section.addMenuItem(recentHeader);
        this._recentSection = new PopupMenu.PopupMenuSection();
        section.addMenuItem(this._recentSection);

        this._buildListCard(section);
        this._buildActions(section);
    }

    _buildStatusCard(section) {
        this._cardIcon = new St.Icon({style_class: 'harava-card-icon'});
        this._cardTitle = wrap(label('', 'harava-card-title'));
        this._cardBody = wrap(label('', 'harava-card-body'));
        this._cardItem = staticItem('harava-card');
        this._cardItem.add_child(hbox('harava-card-box', [
            this._cardIcon,
            vbox('harava-card-text', [this._cardTitle, this._cardBody]),
        ]));
        section.addMenuItem(this._cardItem);
    }

    // Directly above the button row: the card opens the list, the main
    // button opens the question that removes it.
    _buildListCard(section) {
        this._listLabel = wrap(label('', 'harava-card-title', {x_expand: true}));
        this._listItem = new PopupMenu.PopupBaseMenuItem({style_class: 'harava-card harava-list'});
        this._listItem.add_child(hbox('harava-card-box', [
            new St.Icon({icon_name: 'document-edit-symbolic', style_class: 'harava-card-icon'}),
            this._listLabel,
        ]));
        this._listItem.connect('activate', () => this._openWindow('list'));
        section.addMenuItem(this._listItem);
    }

    _buildActions(section) {
        this._spinner = new Animation.Spinner(16, {hideOnStop: true});
        this._mainLabel = label('', 'harava-main-label');
        this._mainButton = new St.Button({
            style_class: 'button harava-button harava-main-button',
            can_focus: true,
            x_expand: true,
            child: hbox('harava-main-box', [this._spinner, this._mainLabel]),
        });
        this._mainButton.connect('clicked', () => this._mainAction());

        // Only with a list: else the main button starts the scan.
        this._scanAgainButton = button('Scan again', () => this._scan());
        this._pauseButton = button('Pause', () => {
            if (this._status?.state === 'paused')
                this._run(['resume'], 'The automatic removal is on again.');
            else
                this._pauseChoices.visible = !this._pauseChoices.visible;
        });
        const actions = staticItem('harava-actions');
        actions.add_child(hbox('harava-actions-box',
            [this._mainButton, this._scanAgainButton, this._pauseButton]));
        section.addMenuItem(actions);

        this._pauseChoices = staticItem('harava-choices');
        this._pauseChoices.add_child(hbox('harava-row-buttons', PAUSE_CHOICES.map(
            ([text, duration, done]) => button(text, () => this._pause(duration, done)))));
        this._pauseChoices.visible = false;
        section.addMenuItem(this._pauseChoices);
    }

    // The menu of the secondary button. It has its own manager: the manager of
    // the panel finds one menu for each button, and would open this one when
    // the pointer comes from the open menu of a different button.
    _buildContextMenu() {
        const menu = new PopupMenu.PopupMenu(this, 0.5, St.Side.TOP);
        menu.actor.add_style_class_name('panel-menu');
        menu.actor.hide();
        Main.uiGroup.add_child(menu.actor);
        this._contextMenu = menu;
        this._contextMenuManager = new PopupMenu.PopupMenuManager(this);
        this._contextMenuManager.addMenu(menu);
        menu.connect('open-state-changed', (_menu, open) => {
            if (open) {
                this.add_style_pseudo_class('active');
                this._versionItem.label.text = `Version ${haravaVersion(this._status)}`;
            } else {
                this.remove_style_pseudo_class('active');
            }
        });

        this._contextScanItem = menu.addAction('Scan again', () => this._scan());
        menu.addAction('Settings', () => this._openPreferences());

        const about = new PopupMenu.PopupSubMenuMenuItem('About');
        this._versionItem = new PopupMenu.PopupMenuItem('', {reactive: false, can_focus: false});
        about.menu.addMenuItem(this._versionItem);
        about.menu.addAction('View on GitHub', () => this._openProjectPage());
        menu.addMenuItem(about);

        menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        menu.addAction('Quit', () => this._quit());
    }

    vfunc_event(event) {
        if (event.type() === Clutter.EventType.BUTTON_PRESS &&
            event.get_button() === Clutter.BUTTON_SECONDARY) {
            this._contextMenu.toggle();
            return Clutter.EVENT_STOP;
        }
        return super.vfunc_event(event);
    }

    // Closes the window with the lists and the preferences window, then
    // disables the extension, as the Extensions application does: the icon
    // stays away until the person enables the extension again or starts the
    // window. When the window runs a removal or does not answer, it asks
    // first, and the window stops the removal. The timer of harava is not a
    // part of the extension. A disable for a different reason closes no
    // window.
    async _quit() {
        const removal = await windowRemoval();
        if (this._cancellable.is_cancelled() || (removal !== 'idle' && !await this._askQuit(removal)))
            return;
        callWindow('Activate', new GLib.Variant('(sava{sv})', ['quit', [], {}])).catch(() => {
            // No window.
        });
        // Also a window that runs older code, with no action quit, closes.
        for (const window of this._haravaWindows())
            window.delete(global.get_current_time());
        Main.extensionManager.disableExtension(this._extension.uuid);
    }

    // Gives true for "Quit". A disable during the question gives false.
    _askQuit(removal) {
        return new Promise(resolve => {
            let quit = false;
            const dialog = new ModalDialog.ModalDialog({destroyOnClose: true});
            dialog.contentLayout.add_child(new Dialog.MessageDialogContent({
                title: 'Stop the removal?',
                description: `${QUIT_QUESTIONS[removal]} Quit stops the removal in the middle. ` +
                    'An item can stay partly removed, and the history can miss items that the removal removed.',
            }));
            dialog.addButton({label: 'Cancel', action: () => dialog.close(), key: Clutter.KEY_Escape, default: true});
            dialog.addButton({
                label: 'Quit',
                action: () => {
                    quit = true;
                    dialog.close();
                },
            }).add_style_class_name('harava-destructive');
            dialog.connect('destroy', () => {
                this._quitDialog = null;
                resolve(quit);
            });
            this._quitDialog = dialog;
            if (!dialog.open())
                dialog.destroy();
        });
    }

    // Reads `harava status` and shows it. A call during a read makes one more
    // read after it, so that the result is never older than the call.
    refresh() {
        if (this._refreshing !== null) {
            this._refreshAgain = true;
            return this._refreshing;
        }
        this._refreshing = (async () => {
            try {
                do {
                    this._refreshAgain = false;
                    await this._readStatus();
                } while (this._refreshAgain && !this._cancellable.is_cancelled());
            } finally {
                this._refreshing = null;
            }
        })();
        return this._refreshing;
    }

    // A status that the menu cannot show is an error, as a failed command
    // is. The last good status stays the base line for the messages.
    async _readStatus() {
        let status;
        try {
            status = await runHaravaJson(['status'], this._cancellable);
            this._showStatus(status);
        } catch (error) {
            if (!isCancelled(error))
                this._showError(error);
            return;
        }
        const previous = this._status;
        this._status = status;

        const message = scanMessage(previous, status);
        if (message !== null)
            this._addMessage('info', message);
        // One scan for each crossing below the target (C7, ADR 0003). It
        // removes nothing.
        if (crossedBelowTarget(previous, status))
            this._run(['scan']);
    }

    // Runs a command that changes state, then reads the status again. The
    // menu shows the text `done` when the command is done, or the message of
    // harava when it fails. The command has no cancellable, so that a
    // disable does not cut its pipes: it runs to its end. After a disable,
    // no new command starts, and the end of a command touches no widget.
    async _run(args, done = null) {
        if (this._cancellable.is_cancelled())
            return false;
        try {
            await runHarava(args, null);
        } catch (error) {
            this._addMessage('error', error.message);
            return false;
        }
        if (this._cancellable.is_cancelled())
            return false;
        if (done !== null)
            this._addMessage('done', done);
        await this.refresh();
        return true;
    }

    // kind: 'info', 'done' or 'error'. When the menu is closed, the dot on
    // the icon shows until the menu opens. After a disable, it does nothing.
    _addMessage(kind, text) {
        if (this._cancellable.is_cancelled())
            return;
        this._messages.unshift({kind, text, time: new Date()});
        this._messages.splice(MESSAGE_ROWS);
        if (!this.menu.isOpen)
            this._marker.visible = true;
        this._showMessages();
    }

    _closeMessage(message) {
        this._messages = this._messages.filter(other => other !== message);
        this._showMessages();
    }

    // At most MESSAGE_ROWS rows, so the rows are built again at each change
    // and when the menu opens, for the format of the time.
    _showMessages() {
        const now = new Date();
        this._messageSection.removeAll();
        for (const message of this._messages)
            this._messageSection.addMenuItem(messageRow(message, now, () => this._closeMessage(message)));
        this._messageSection.actor.visible = this._messages.length > 0;
    }

    _showError(error) {
        this._panelLabel.text = '!';
        this._setLevel(this._panelLabel, 'normal');
        this._modeTag.visible = false;
        this._errorLabel.text = error instanceof HaravaMissingError
            ? error.message
            : `Cannot read the status. ${error.message}`;
        this._errorItem.visible = true;
        this._statusSection.actor.visible = false;
    }

    _setLevel(widget, level) {
        for (const styleClass of Object.values(LEVEL_CLASSES))
            widget.remove_style_class_name(styleClass);
        if (level in LEVEL_CLASSES)
            widget.add_style_class_name(LEVEL_CLASSES[level]);
    }

    _showStatus(status) {
        const now = new Date();
        const level = spaceLevel(status);
        const percent = `${freePercent(status)}%`;
        this._panelLabel.text = percent;
        this._setLevel(this._panelLabel, level);
        this._errorItem.visible = false;
        this._statusSection.actor.visible = true;
        this._modeTag.visible = status.mode === 'dry-run';
        this._pendingCount = status.pending_count;
        this._showScanButtons();

        this._freeLabel.text =
            `${formatBytes(status.free_bytes)} free of ${formatBytes(status.total_bytes)}`;
        this._percentLabel.text = percent;
        this._setLevel(this._percentLabel, level);
        this._bar.update(1 - status.free_bytes / status.total_bytes,
            status.target_free_percent / 100, level);
        this._targetLabel.text =
            `Keep ${status.target_free_percent}% free · ${formatBytes(targetBytes(status))}`;
        for (const [choice, widget] of this._targetButtons)
            widget.checked = choice === status.target_free_percent;

        this._showCard(status, now);
        this._listItem.visible = status.pending_count > 0;
        this._listLabel.text = `Removal list: ${plural(status.pending_count, 'item', 'items')}, ` +
            formatBytes(status.pending_bytes);

        this._freedToday.set(formatBytes(status.freed_today_bytes), '');
        this._freedTotal.set(formatBytes(status.freed_total_bytes),
            status.freed_since ? `since ${formatDay(status.freed_since)}` : '');
        this._reclaimable.set(formatBytes(status.reclaimable_bytes),
            status.last_scan ? `scanned ${formatAgo(status.last_scan, now)}` : 'not scanned yet');

        this._showSuggestions(status);
        this._showUsage(status);
        this._showRecent(status, now);

        const paused = status.state === 'paused';
        this._pauseButton.label = paused ? 'Resume' : 'Pause';
        if (paused)
            this._pauseChoices.visible = false;
    }

    _showCard(status, now) {
        const cards = {
            below_target_reclaimable: {
                icon: 'dialog-warning-symbolic',
                title: `Below target, ${formatBytes(status.reclaimable_bytes)} can be removed now`,
                body: status.pending_count > 0
                    ? 'Examine the removal list, then remove the listed items.'
                    : 'Scan now makes the removal list. It removes nothing.',
            },
            below_target_nothing_safe: {
                icon: 'dialog-warning-symbolic',
                title: 'Below target, nothing safe to remove right now',
                body: 'Lower the target, or examine the suggestions.',
            },
            paused: {
                icon: 'media-playback-pause-symbolic',
                title: status.paused_until
                    ? `Paused until ${formatClock(status.paused_until, now)}`
                    : 'Paused',
                body: 'The automatic removal is paused.',
            },
        };
        const card = cards[status.state];
        this._cardItem.visible = card !== undefined;
        if (card === undefined)
            return;
        this._cardIcon.icon_name = card.icon;
        this._cardTitle.text = card.title;
        this._cardBody.text = card.body;
    }

    _showSuggestions(status) {
        const item = this._suggestionsItem;
        const count = status.suggestions.length;
        item.label.text = count > 0
            ? `Suggested removals: ${formatBytes(status.suggested_bytes)} in ` +
              `${plural(count, 'place', 'places')}`
            : 'No suggested removals';
        item.setSensitive(count > 0);
    }

    _showUsage(status) {
        const item = this._usageItem;
        const count = status.usage.length;
        const bytes = status.usage.reduce((sum, entry) => sum + entry.bytes, 0);
        item.label.text = count > 0
            ? `Where is the rest? ${formatBytes(bytes)} in ${plural(count, 'place', 'places')}`
            : 'Where is the rest? Scan to find out';
        item.setSensitive(count > 0);
    }

    _showRecent(status, now) {
        this._recentSection.removeAll();
        const recent = status.recent.slice(0, RECENT_ROWS);
        const tags = recentTags(recent);
        this._recentDryRunTag.visible = tags.dryRun;
        this._recentRemovedTag.visible = tags.removed;
        for (const entry of recent)
            this._recentSection.addMenuItem(recentRow(entry, now));
        if (status.recent.length === 0) {
            const empty = staticItem('harava-recent');
            empty.add_child(label('No removals yet', 'harava-row-detail'));
            this._recentSection.addMenuItem(empty);
        }
    }

    // With a list, the window shows it and asks before the removal. The menu
    // removes nothing.
    _mainAction() {
        if (this._scanning)
            return;
        if (this._pendingCount > 0)
            this._openWindow('remove');
        else
            this._scan();
    }

    // Makes a new list. The --dry-run is for the two modes: the scan removes
    // nothing, also when the mode in the config changed after the menu read
    // the status.
    async _scan() {
        if (this._scanning)
            return;
        this._setScanning(true);
        await this._run(['clean', '--dry-run'], 'The scan is done. Nothing was removed.');
        if (!this._cancellable.is_cancelled())
            this._setScanning(false);
    }

    _setScanning(scanning) {
        this._scanning = scanning;
        this._mainButton.reactive = !scanning;
        this._scanAgainButton.reactive = !scanning;
        this._contextScanItem.setSensitive(!scanning);
        if (scanning) {
            this._mainLabel.text = 'Scanning';
            this._spinner.play();
        } else {
            this._showScanButtons();
            this._spinner.stop();
        }
    }

    // While the scan runs, a new status does not change the buttons.
    _showScanButtons() {
        if (this._scanning)
            return;
        const count = this._pendingCount;
        this._mainLabel.text = count > 0
            ? `Remove ${plural(count, 'listed item', 'listed items')}…`
            : 'Scan now';
        this._scanAgainButton.visible = count > 0;
    }

    _setTarget(percent) {
        this._targetChoices.visible = false;
        this._run(['config', 'set', 'target_free_percent', String(percent)],
            `The free space target is ${percent}% now.`);
    }

    _pause(duration, done) {
        this._pauseChoices.visible = false;
        this._run(['pause', duration], done);
    }

    _openProjectPage() {
        Gio.AppInfo.launch_default_for_uri_async(PROJECT_URL, global.create_app_launch_context(0, -1),
            this._cancellable, (_source, result) => {
                try {
                    Gio.AppInfo.launch_default_for_uri_finish(result);
                } catch (error) {
                    if (!isCancelled(error))
                        this._addMessage('error', `Cannot open ${PROJECT_URL}. ${error.message}`);
                }
            });
    }

    // GNOME Shell 46 opens no second preferences window while one is open, and
    // does not bring the open one to the front. Thus a preferences window
    // behind other windows comes to the front here.
    _openPreferences() {
        const window = this._prefsWindow();
        if (window)
            Main.activateWindow(window);
        else
            this._extension.openPreferences();
    }

    _prefsWindow() {
        return this._haravaWindows().find(window => window.get_wm_class() === PREFS_APP_ID) ?? null;
    }

    // The windows with the lists and the preferences window.
    _haravaWindows() {
        return global.get_window_actors().map(actor => actor.meta_window)
            .filter(window => window.get_wm_class() === WINDOW_APP_ID ||
                (window.get_wm_class() === PREFS_APP_ID && window.get_title() === this._extension.metadata.name));
    }

    // The lists are in a window of its own process (ADR 0006). When it is open
    // already, it shows the page and comes to the front.
    _openWindow(page) {
        this.menu.close();
        const main = GLib.build_filenamev([this._extension.path, 'window', 'main.js']);
        // A "%" is a field code in a command line.
        const command = `gjs -m ${GLib.shell_quote(main)} ${page}`.replaceAll('%', '%%');
        try {
            Gio.AppInfo.create_from_commandline(command, 'harava', Gio.AppInfoCreateFlags.SUPPORTS_STARTUP_NOTIFICATION)
                .launch([], global.create_app_launch_context(0, -1));
        } catch (error) {
            this._addMessage('error', `Cannot open the window. ${error.message}`);
        }
    }
});
