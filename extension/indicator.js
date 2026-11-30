// The top bar button and its menu. It reads `harava status`, shows it, and
// calls harava commands for the controls (docs/status.md, docs/extension.md).
// It never removes a file and never writes config.json (ADR 0001).
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import St from 'gi://St';

import * as Animation from 'resource:///org/gnome/shell/ui/animation.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import {openDialog} from './dialogs.js';
import {
    classLabel, crossedBelowTarget, formatAgeDays, formatAgo, formatBytes,
    formatClock, formatDay, freePercent, groupHistory, scanMessage,
    spaceLevel, targetBytes, tildePath,
} from './format.js';
import {HaravaMissingError, isCancelled, runHarava, runHaravaJson} from './harava.js';
import {
    SpaceBar, StatColumn, button, hbox, iconButton, label, messageRow, moreRow,
    recentRow, spacer, staticItem, suggestionRow, usageRow, vbox, wrap,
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
// The rows of a submenu, at most. The lists are the largest first.
const MENU_ROWS = 20;
const HISTORY_LIMIT = 500;
const LEVEL_CLASSES = {warning: 'harava-warning', critical: 'harava-critical'};
const HOME = GLib.get_home_dir();

function details(...parts) {
    return parts.filter(part => part).join(' · ');
}

function plural(count, one, many) {
    return `${count} ${count === 1 ? one : many}`;
}

export const HaravaIndicator = GObject.registerClass(
class HaravaIndicator extends PanelMenu.Button {
    _init(extension) {
        super._init(0.0, 'harava');
        this._extension = extension;
        this._cancellable = new Gio.Cancellable();
        // The last status that harava gave without an error.
        this._status = null;
        this._refreshing = null;
        this._refreshAgain = false;
        this._cleaning = false;
        // True until a status tells the mode, so that the default is safe.
        this._dryRun = true;
        this._dialog = null;
        // The messages of the menu, the newest first: {kind, text, time}.
        this._messages = [];
        // For each submenu, the JSON of the list that its rows show.
        this._submenuKeys = new Map();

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

        this.menu.connect('open-state-changed', (_menu, open) => {
            if (open) {
                // The person sees the messages now.
                this._marker.visible = false;
                this._showMessages();
                this.refresh();
            } else {
                // The menu opens again with no choice row open.
                this._moreSection.actor.visible = false;
                this._targetChoices.visible = false;
                this._pauseChoices.visible = false;
            }
        });
        this._timeoutId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, REFRESH_SECONDS, () => {
            this.refresh();
            return GLib.SOURCE_CONTINUE;
        });
        this.refresh();
    }

    _onDestroy() {
        this._cancellable.cancel();
        GLib.source_remove(this._timeoutId);
        this._dialog?.close();
        super._onDestroy();
    }

    _buildHeader() {
        this._modeTag = label('dry run', 'harava-tag');
        const header = staticItem('harava-header');
        header.add_child(hbox('harava-header-box', [
            label('harava', 'harava-title'),
            this._modeTag,
            spacer(),
            iconButton('emblem-system-symbolic', 'Preferences', () => {
                this.menu.close();
                this._extension.openPreferences();
            }),
            iconButton('view-more-symbolic', 'More', () => {
                this._moreSection.actor.visible = !this._moreSection.actor.visible;
            }),
        ]));
        this.menu.addMenuItem(header);

        this._moreSection = new PopupMenu.PopupMenuSection();
        this._scanItem = this._moreSection.addAction('Scan now (no removal)', () =>
            this._run(['scan'], 'The scan is done. Nothing was removed.'));
        this._moreSection.addAction('Open history file', () => this._openHistoryFile());
        this._moreSection.addAction('About', () => this._showAbout());
        this._moreSection.actor.visible = false;
        this.menu.addMenuItem(this._moreSection);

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

        this._buildCards(section);

        this._freedToday = new StatColumn('FREED TODAY');
        this._freedTotal = new StatColumn('TOTAL FREED');
        this._reclaimable = new StatColumn('RECLAIMABLE');
        const stats = staticItem('harava-stats');
        stats.add_child(hbox('harava-stats-box',
            [this._freedToday.actor, this._freedTotal.actor, this._reclaimable.actor]));
        section.addMenuItem(stats);

        this._suggestionsItem = new PopupMenu.PopupSubMenuMenuItem('', false);
        this._suggestionsItem.add_style_class_name('harava-submenu');
        section.addMenuItem(this._suggestionsItem);
        this._usageItem = new PopupMenu.PopupSubMenuMenuItem('', false);
        this._usageItem.add_style_class_name('harava-submenu');
        section.addMenuItem(this._usageItem);

        const recentHeader = staticItem('harava-recent-header');
        recentHeader.add_child(hbox('harava-row-line', [
            label('RECENT ACTIVITY', 'harava-stat-title', {x_expand: true}),
            button('Show all', () => this._showHistory(), 'flat'),
        ]));
        section.addMenuItem(recentHeader);
        this._recentSection = new PopupMenu.PopupMenuSection();
        section.addMenuItem(this._recentSection);

        this._buildActions(section);
    }

    _buildCards(section) {
        this._cardIcon = new St.Icon({style_class: 'harava-card-icon'});
        this._cardTitle = wrap(label('', 'harava-card-title'));
        this._cardBody = wrap(label('', 'harava-card-body'));
        this._cardCleanButton = button('', () => this._clean());
        this._cardItem = staticItem('harava-card');
        this._cardItem.add_child(hbox('harava-card-box', [
            this._cardIcon,
            vbox('harava-card-text', [this._cardTitle, this._cardBody]),
            this._cardCleanButton,
        ]));
        section.addMenuItem(this._cardItem);

        this._dryRunLabel = wrap(label('', 'harava-card-title'));
        this._dryRunItem = new PopupMenu.PopupBaseMenuItem({style_class: 'harava-card harava-dry-run'});
        this._dryRunItem.add_child(hbox('harava-card-box', [
            new St.Icon({icon_name: 'document-edit-symbolic', style_class: 'harava-card-icon'}),
            vbox('harava-card-text', [
                this._dryRunLabel,
                label('Examine the list, then approve it.', 'harava-card-body'),
            ]),
        ]));
        this._dryRunItem.connect('activate', () => this._showPending());
        section.addMenuItem(this._dryRunItem);
    }

    _buildActions(section) {
        this._spinner = new Animation.Spinner(16, {hideOnStop: true});
        this._cleanLabel = label('', 'harava-clean-label');
        this._cleanButton = new St.Button({
            style_class: 'button harava-button harava-clean-button',
            can_focus: true,
            x_expand: true,
            child: hbox('harava-clean-box', [this._spinner, this._cleanLabel]),
        });
        this._cleanButton.connect('clicked', () => this._clean());

        this._pauseButton = button('Pause', () => {
            if (this._status?.state === 'paused')
                this._run(['resume'], 'The automatic removal is on again.');
            else
                this._pauseChoices.visible = !this._pauseChoices.visible;
        });
        const actions = staticItem('harava-actions');
        actions.add_child(hbox('harava-actions-box', [this._cleanButton, this._pauseButton]));
        section.addMenuItem(actions);

        this._pauseChoices = staticItem('harava-choices');
        this._pauseChoices.add_child(hbox('harava-row-buttons', PAUSE_CHOICES.map(
            ([text, duration, done]) => button(text, () => this._pause(duration, done)))));
        this._pauseChoices.visible = false;
        section.addMenuItem(this._pauseChoices);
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
        this._scanItem.visible = true;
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
        this._dryRun = status.mode === 'dry-run';
        this._modeTag.visible = this._dryRun;
        this._scanItem.visible = !this._dryRun;
        this._showCleanButtons();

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
        this._dryRunItem.visible = this._dryRun && status.pending_count > 0;
        this._dryRunLabel.text = `Dry run: ${plural(status.pending_count, 'item', 'items')}, ` +
            `${formatBytes(status.pending_bytes)} would be removed`;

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
                body: this._dryRun
                    ? 'Dry run is on: Scan now lists the items and removes nothing.'
                    : 'Clean now removes the items that are safe to remove.',
                clean: true,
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
        this._cardCleanButton.visible = card.clean === true;
    }

    _showSuggestions(status) {
        const item = this._suggestionsItem;
        const count = status.suggestions.length;
        item.label.text = count > 0
            ? `Suggested removals: ${formatBytes(status.suggested_bytes)} in ` +
              `${plural(count, 'place', 'places')}`
            : 'No suggested removals';
        item.setSensitive(count > 0);
        const handlers = {
            remove: suggestion => this._decide(suggestion, 'remove'),
            keep: suggestion => this._decide(suggestion, 'keep'),
            keepDays: (suggestion, days) => this._run(['keep', '--days', String(days),
                ...this._itemIds(suggestion)], `harava keeps ${this._itemNames(suggestion)} for ${days} days.`),
            open: suggestion => this._showInFileManager(suggestion.path,
                suggestion.kind === 'item'),
        };
        this._fillSubmenu(item, status.suggestions, suggestion => suggestionRow(suggestion, handlers));
    }

    _showUsage(status) {
        const item = this._usageItem;
        const count = status.usage.length;
        const bytes = status.usage.reduce((sum, entry) => sum + entry.bytes, 0);
        item.label.text = count > 0
            ? `Where is the rest? ${formatBytes(bytes)} in ${plural(count, 'place', 'places')}`
            : 'Where is the rest? Scan to find out';
        item.setSensitive(count > 0);
        const handlers = {
            open: entry => this._showInFileManager(entry.path, false),
            addRoot: entry => this._addRoot(entry),
        };
        this._fillSubmenu(item, status.usage, entry => usageRow(entry, handlers));
    }

    // Builds the rows of a submenu again only when its list changed, not at
    // each read of the status. The rows hold no text that depends on the
    // time. A long list ends with "and N more".
    _fillSubmenu(item, list, buildRow) {
        const key = JSON.stringify(list);
        if (this._submenuKeys.get(item) === key)
            return;
        this._submenuKeys.delete(item);
        item.menu.removeAll();
        for (const entry of list.slice(0, MENU_ROWS))
            item.menu.addMenuItem(buildRow(entry));
        if (list.length > MENU_ROWS)
            item.menu.addMenuItem(moreRow(list.length - MENU_ROWS));
        this._submenuKeys.set(item, key);
    }

    _showRecent(status, now) {
        this._recentSection.removeAll();
        for (const entry of status.recent.slice(0, RECENT_ROWS))
            this._recentSection.addMenuItem(recentRow(entry, now));
        if (status.recent.length === 0) {
            const empty = staticItem('harava-recent');
            empty.add_child(label('No removals yet', 'harava-row-detail'));
            this._recentSection.addMenuItem(empty);
        }
    }

    _itemIds(suggestion) {
        return suggestion.kind === 'group'
            ? suggestion.members.map(member => member.id)
            : [suggestion.id];
    }

    // The name of an item, or "N items" for a group, for a message.
    _itemNames(suggestion) {
        return suggestion.kind === 'group'
            ? plural(suggestion.members.length, 'item', 'items')
            : suggestion.name;
    }

    // In dry run mode the buttons are "Scan now". The command then has
    // --dry-run, so that it removes nothing, also when the mode in the config
    // changed after the menu read the status.
    async _clean() {
        if (this._cleaning)
            return;
        const [args, running, done] = this._dryRun
            ? [['clean', '--dry-run'], 'Scanning', 'The scan is done. Nothing was removed.']
            : [['clean'], 'Cleaning', 'Clean is done.'];
        this._setCleaning(true);
        this._cleanLabel.text = running;
        await this._run(args, done);
        if (!this._cancellable.is_cancelled())
            this._setCleaning(false);
    }

    _setCleaning(cleaning) {
        this._cleaning = cleaning;
        this._cleanButton.reactive = !cleaning;
        this._cardCleanButton.reactive = !cleaning;
        this._showCleanButtons();
        if (cleaning)
            this._spinner.play();
        else
            this._spinner.stop();
    }

    // While the command runs, a new status does not change the texts.
    _showCleanButtons() {
        if (this._cleaning)
            return;
        const text = this._dryRun ? 'Scan now' : 'Clean now';
        this._cleanLabel.text = text;
        this._cardCleanButton.label = text;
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

    // Opens a dialog (dialogs.js) and gives the selected value, or null.
    // After a disable, it opens nothing and gives null.
    _ask(params) {
        if (this._cancellable.is_cancelled())
            return Promise.resolve(null);
        this.menu.close();
        this._dialog?.close();
        const {dialog, answer} = openDialog(params);
        this._dialog = dialog;
        dialog?.connect('destroy', () => {
            if (this._dialog === dialog)
                this._dialog = null;
        });
        return answer;
    }

    // "Remove" or "Keep" for an item, or "Remove all N" or "Keep all N" for
    // a group: one time for the items that the menu shows. With
    // group_decision, "now and later" also makes a standing rule for similar
    // items, with the ID of the group or of the item (docs/status.md). A
    // removal always asks, a keep asks only for this scope.
    async _decide(suggestion, decision) {
        const ids = this._itemIds(suggestion);
        const names = this._itemNames(suggestion);
        const remove = decision === 'remove';
        const scoped = suggestion.group_decision;
        if (!remove && !scoped) {
            await this._run(['keep', ...ids], `harava keeps ${names}.`);
            return;
        }
        const verb = remove ? 'Remove' : 'Keep';
        const isGroup = suggestion.kind === 'group';
        const size = formatBytes(suggestion.bytes);
        const where = suggestion.path ? tildePath(suggestion.path, HOME) : classLabel(suggestion.class);
        const directory = isGroup ? suggestion.path : suggestion.path && GLib.path_get_dirname(suggestion.path);
        const similar = directory ? `similar items in ${tildePath(directory, HOME)}` : 'similar items';
        const text = [
            isGroup ? `${plural(ids.length, 'item', 'items')} in ${where}.` : `${where}.`,
            remove
                ? 'The removal is final. harava examines each item again before it removes it.'
                : `harava keeps ${isGroup ? 'these items' : 'this item'}.`,
        ];
        if (scoped) {
            text.push(`"${verb} now and later" also makes a standing rule for ${similar}` +
                (remove ? ': it removes them when they are older than the age limit of their class.' : '.') +
                ' You can cancel the rule in the preferences.');
        }
        const choices = [{label: isGroup ? `${verb} these ${ids.length}` : `${verb} this item`, value: 'once'}];
        if (scoped)
            choices.push({label: `${verb} now and later`, value: 'standing'});
        const scope = await this._ask({
            title: isGroup
                ? `${verb} ${ids.length} similar items, ${size}?`
                : `${verb} ${suggestion.name}, ${size}?`,
            description: text.join(' '),
            lists: isGroup ? [{
                rows: suggestion.members.map(member => ({
                    title: member.name,
                    size: formatBytes(member.bytes),
                    detail: details(member.reason_text, formatAgeDays(member.age_days)),
                })),
            }] : [],
            choices,
        });
        if (scope === null)
            return;
        const standing = scope === 'standing';
        if (remove) {
            await this._run(['remove', ...standing ? ['--standing', suggestion.id] : [], ...ids],
                `The removal of ${names} is done.` +
                (standing ? ` A standing rule removes ${similar} later.` : ''));
        } else if (standing) {
            await this._run(['keep', '--standing', suggestion.id],
                `harava keeps ${names} and ${similar} now and later.`);
        } else {
            await this._run(['keep', ...ids], `harava keeps ${names}.`);
        }
    }

    async _showPending() {
        this.menu.close();
        let pending;
        try {
            pending = await runHaravaJson(['pending', '--json'], this._cancellable);
        } catch (error) {
            if (!isCancelled(error))
                this._addMessage('error', error.message);
            return;
        }
        // plan_id is null when there is no plan.
        if (pending.plan_id === null || pending.count === 0) {
            this._addMessage('info', 'The dry run list is empty.');
            this.refresh();
            return;
        }
        // harava approves only the plan with this ID. With no ID, an approval
        // can remove a plan of a later dry run that the person did not see.
        const canApprove = typeof pending.plan_id === 'string';
        const now = new Date();
        const items = plural(pending.count, 'item', 'items');
        const size = formatBytes(pending.bytes);
        const choice = await this._ask({
            title: `Dry run: ${items}, ${size} would be removed`,
            description: `The dry run of ${formatClock(pending.created, now)} removed nothing.` +
                (canApprove ? '' : ' The list has no plan ID, thus the menu cannot approve it. ' +
                    'Update harava.'),
            lists: [{
                rows: pending.entries.map(entry => ({
                    title: entry.path ? tildePath(entry.path, HOME) : entry.name,
                    size: formatBytes(entry.bytes),
                    detail: details(classLabel(entry.class), entry.reason_text),
                })),
            }],
            choices: canApprove ? [
                {label: 'Remove these', value: 'approve'},
                {label: 'Remove and turn on automatic removal', value: 'apply'},
            ] : [],
            cancelLabel: 'Close',
        });
        if (choice === null)
            return;
        const apply = choice === 'apply';
        const confirmed = await this._ask({
            title: `Remove ${items}, ${size}?`,
            description: 'The removal is final. harava examines each item again and ' +
                'skips an item that changed. ' + (apply
                ? 'Then the mode changes to apply: the automatic removal removes items with no question.'
                : 'The mode stays dry run.'),
            choices: [{label: `Remove ${size}`, value: true}],
        });
        // With the plan ID, harava refuses a plan that a later dry run made
        // after this dialog showed the list.
        if (confirmed) {
            await this._run(['approve', '--plan', pending.plan_id, ...apply ? ['--apply'] : []],
                'The removal of the dry run list is done.' +
                (apply ? ' The mode is apply now: the automatic removal is on.' : ''));
        }
    }

    async _showHistory() {
        this.menu.close();
        let history;
        try {
            history = await runHaravaJson(['history', '--json', '--limit', String(HISTORY_LIMIT)],
                this._cancellable);
        } catch (error) {
            if (!isCancelled(error))
                this._addMessage('error', error.message);
            return;
        }
        const now = new Date();
        const lists = groupHistory(history.entries, now).map(group => ({
            title: group.title,
            note: details(`${formatBytes(group.freedBytes)} freed`,
                group.dryRunBytes > 0 ? `${formatBytes(group.dryRunBytes)} in dry run` : null),
            rows: group.entries.map(entry => ({
                title: entry.path ? tildePath(entry.path, HOME) : entry.name,
                size: formatBytes(entry.bytes),
                detail: details(formatClock(entry.time, now), classLabel(entry.class),
                    entry.trigger === 'auto' ? 'automatic' : 'manual',
                    entry.dry_run ? 'dry run, nothing removed' : null),
            })),
        }));
        this._ask({
            title: 'Removal history',
            description: lists.length > 0
                ? `The newest ${plural(history.entries.length, 'removal', 'removals')}.`
                : 'harava has removed nothing yet.',
            lists,
            cancelLabel: 'Close',
        });
    }

    _showAbout() {
        const metadata = this._extension.metadata;
        this._ask({
            title: 'harava',
            description: [
                'Disk cleaner for developer machines.',
                `Extension version ${metadata['version-name'] ?? metadata.version ?? 'unknown'}`,
                this._status ? `harava version ${this._status.harava_version}` : null,
            ].filter(line => line).join('\n'),
            cancelLabel: 'Close',
        });
    }

    // "Add as cleaning path" with the policy suggest-only. harava refuses a
    // path in the tool storage.
    async _addRoot(entry) {
        const path = tildePath(entry.path, HOME);
        const confirmed = await this._ask({
            title: `Add ${path} as a cleaning path?`,
            description: 'The policy is suggest-only: harava shows old items there as ' +
                'suggestions and removes nothing automatically. You can change the policy ' +
                'in the preferences.',
            choices: [{label: 'Add', value: true}],
        });
        if (confirmed) {
            await this._run(['root', 'add', '--policy', 'suggest-only', '--', entry.path],
                `${path} is a cleaning path now, with the policy suggest-only.`);
        }
    }

    _openHistoryFile() {
        const path = GLib.build_filenamev([GLib.get_user_state_dir(), 'harava', 'history.jsonl']);
        const uri = Gio.File.new_for_path(path).get_uri();
        const context = global.create_app_launch_context(0, -1);
        Gio.AppInfo.launch_default_for_uri_async(uri, context, this._cancellable, (_source, result) => {
            try {
                Gio.AppInfo.launch_default_for_uri_finish(result);
            } catch (error) {
                if (!isCancelled(error))
                    this._addMessage('error', `Cannot open the history file. ${error.message}`);
            }
        });
    }

    // An item shows in its folder, a directory opens.
    _showInFileManager(path, isItem) {
        this.menu.close();
        const uri = Gio.File.new_for_path(path).get_uri();
        Gio.DBus.session.call('org.freedesktop.FileManager1', '/org/freedesktop/FileManager1',
            'org.freedesktop.FileManager1', isItem ? 'ShowItems' : 'ShowFolders',
            new GLib.Variant('(ass)', [[uri], '']), null, Gio.DBusCallFlags.NONE, -1,
            this._cancellable, (connection, result) => {
                try {
                    connection.call_finish(result);
                } catch (error) {
                    if (!isCancelled(error))
                        this._addMessage('error', `Cannot open the file manager. ${error.message}`);
                }
            });
    }
});
