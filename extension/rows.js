// Widgets of the menu. They show data and call the handlers that the
// indicator gives. They do not call harava.
import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Pango from 'gi://Pango';
import St from 'gi://St';

import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import {
    classLabel, formatAgeDays, formatAgo, formatBytes, formatClock, tildePath,
} from './format.js';

const HOME = GLib.get_home_dir();
// The hints of the members that a group row shows, at most.
const MEMBER_HINTS = 3;

export function label(text, styleClass, params = {}) {
    const widget = new St.Label({
        text,
        style_class: styleClass,
        y_align: Clutter.ActorAlign.CENTER,
        ...params,
    });
    widget.clutter_text.ellipsize = Pango.EllipsizeMode.END;
    return widget;
}

// A label that shows all of its text on more lines, also a long path.
export function wrap(widget) {
    widget.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
    widget.clutter_text.line_wrap = true;
    widget.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
    return widget;
}

export function button(text, onClick, styleClass = '') {
    const widget = new St.Button({
        label: text,
        style_class: `button harava-button ${styleClass}`,
        can_focus: true,
        y_align: Clutter.ActorAlign.CENTER,
    });
    widget.connect('clicked', () => onClick());
    return widget;
}

export function iconButton(iconName, accessibleName, onClick) {
    const widget = new St.Button({
        style_class: 'button harava-icon-button',
        can_focus: true,
        accessible_name: accessibleName,
        child: new St.Icon({icon_name: iconName, style_class: 'popup-menu-icon'}),
    });
    widget.connect('clicked', () => onClick());
    return widget;
}

// A menu item that holds other widgets and does not activate.
export function staticItem(styleClass) {
    return new PopupMenu.PopupBaseMenuItem({
        reactive: false,
        can_focus: false,
        style_class: styleClass,
    });
}

export function vbox(styleClass, children = []) {
    const box = new St.BoxLayout({vertical: true, x_expand: true, style_class: styleClass});
    children.forEach(child => box.add_child(child));
    return box;
}

export function hbox(styleClass, children = []) {
    const box = new St.BoxLayout({x_expand: true, style_class: styleClass});
    children.forEach(child => box.add_child(child));
    return box;
}

// A row of buttons in columns of the same width. A null gives an empty
// column, so that a button has the same place in each row of a list.
function buttonColumns(buttons) {
    const columns = buttons.map(widget => widget ?? new St.Widget());
    for (const column of columns)
        column.x_expand = true;
    const box = hbox('harava-row-buttons', columns);
    box.layout_manager.homogeneous = true;
    return box;
}

export function spacer() {
    return new St.Widget({x_expand: true});
}

// The used space, the target marker, and stripes on the space that must stay
// free. The colors come from stylesheet.css.
export const SpaceBar = GObject.registerClass(
class SpaceBar extends St.DrawingArea {
    _init() {
        super._init({style_class: 'harava-bar', x_expand: true});
        this._used = 0;
        this._target = 0;
        this._level = 'normal';
    }

    update(usedFraction, targetFraction, level) {
        this._used = Math.min(1, Math.max(0, usedFraction));
        this._target = Math.min(1, Math.max(0, targetFraction));
        this._level = level;
        this.queue_repaint();
    }

    vfunc_repaint() {
        const cr = this.get_context();
        const node = this.get_theme_node();
        const [width, height] = this.get_surface_size();
        const markerX = Math.round(width * (1 - this._target));

        cr.setSourceColor(node.get_color('-harava-free-color'));
        cr.rectangle(0, 0, width, height);
        cr.fill();

        cr.save();
        cr.rectangle(markerX, 0, width - markerX, height);
        cr.clip();
        cr.setSourceColor(node.get_color('-harava-stripe-color'));
        cr.setLineWidth(2);
        for (let x = markerX - height; x < width; x += 6) {
            cr.moveTo(x, height);
            cr.lineTo(x + height, 0);
        }
        cr.stroke();
        cr.restore();

        cr.setSourceColor(node.get_color(`-harava-used-${this._level}-color`));
        cr.rectangle(0, 0, Math.round(width * this._used), height);
        cr.fill();

        cr.setSourceColor(node.get_foreground_color());
        cr.rectangle(markerX - 1, 0, 2, height);
        cr.fill();
        cr.$dispose();
    }
});

// A column of the stats row: "FREED TODAY", the value and a note.
export class StatColumn {
    constructor(title) {
        this.value = label('', 'harava-stat-value');
        this.note = label('', 'harava-stat-note');
        this.actor = vbox('harava-stat', [label(title, 'harava-stat-title'), this.value, this.note]);
    }

    set(value, note) {
        this.value.text = value;
        this.note.text = note;
    }
}

function details(...parts) {
    return parts.filter(part => part).join(' · ');
}

// One row of "Suggested removals". `on` has: remove, keep, keepDays, open.
// A group row offers the decision for all members. The row offers the
// removal only when harava can remove each item: an item with no action
// (for example a worktree with a detached HEAD) needs the person, and its
// hint tells what to do.
export function suggestionRow(suggestion, on) {
    const isGroup = suggestion.kind === 'group';
    const count = suggestion.members.length;
    const manual = suggestion.members.filter(member => member.action === null).length;
    const removable = isGroup ? manual === 0 : suggestion.action !== null;
    const name = isGroup ? `${suggestion.name} (${count})` : suggestion.name;
    const where = isGroup && suggestion.path ? `in ${tildePath(suggestion.path, HOME)}` : null;

    const box = vbox('harava-suggestion', [
        hbox('harava-row-line', [
            label(name, 'harava-row-name', {x_expand: true}),
            label(formatBytes(suggestion.bytes), 'harava-row-size'),
        ]),
        label(details(suggestion.reason_text, formatAgeDays(suggestion.age_days),
            classLabel(suggestion.class), where), 'harava-row-detail'),
    ]);
    // The buttons come before the texts that only some rows have.
    box.add_child(buttonColumns([
        removable ? button(isGroup ? 'Remove all' : 'Remove',
            () => on.remove(suggestion), 'harava-destructive') : null,
        button('Keep 7d', () => on.keepDays(suggestion, 7)),
        button(isGroup ? 'Keep all' : 'Keep', () => on.keep(suggestion)),
        suggestion.path !== null ? button('Open', () => on.open(suggestion)) : null,
    ]));
    if (suggestion.hint)
        box.add_child(wrap(label(suggestion.hint, 'harava-row-hint')));
    if (manual > 0)
        box.add_child(label(`harava cannot remove ${manual} of these ${count} items.`, 'harava-row-detail'));
    const hinted = suggestion.members.filter(member => member.hint);
    for (const member of hinted.slice(0, MEMBER_HINTS))
        box.add_child(wrap(label(`${member.name}: ${member.hint}`, 'harava-row-hint')));
    if (hinted.length > MEMBER_HINTS)
        box.add_child(label(`and ${hinted.length - MEMBER_HINTS} more hints`, 'harava-row-hint'));

    const item = staticItem('harava-row');
    item.add_child(box);
    return item;
}

// The last row of a submenu that shows only a part of its list.
export function moreRow(count) {
    const item = staticItem('harava-row');
    item.add_child(label(`and ${count} more`, 'harava-row-detail'));
    return item;
}

const USAGE_NAMES = {
    podman_images: 'Podman images',
    podman_volumes: 'Podman volumes',
};

// One row of "Where is the rest?". `on` has: open, addRoot.
export function usageRow(entry, on) {
    const name = entry.path !== null ? tildePath(entry.path, HOME) : USAGE_NAMES[entry.kind] ?? entry.kind;
    const box = vbox('harava-usage', [
        hbox('harava-row-line', [
            label(name, 'harava-row-name', {x_expand: true}),
            label(formatBytes(entry.bytes), 'harava-row-size'),
        ]),
    ]);
    if (entry.kind === 'directory') {
        box.add_child(hbox('harava-row-buttons', [
            button('Open', () => on.open(entry)),
            button('Add as cleaning path', () => on.addRoot(entry)),
        ]));
    } else {
        box.add_child(label('Only podman removes these. See the suggestions.', 'harava-row-detail'));
    }
    const item = staticItem('harava-row');
    item.add_child(box);
    return item;
}

const MESSAGE_ICONS = {
    info: 'dialog-information-symbolic',
    done: 'object-select-symbolic',
    error: 'dialog-error-symbolic',
};

// One message of the menu: an icon for its kind, the text, the time and a
// close button that calls onClose.
export function messageRow(message, now, onClose) {
    const icon = new St.Icon({
        icon_name: MESSAGE_ICONS[message.kind],
        style_class: 'popup-menu-icon harava-message-icon',
    });
    const item = staticItem(`harava-message harava-message-${message.kind}`);
    item.add_child(hbox('harava-row-line', [
        icon,
        wrap(label(message.text, 'harava-message-text', {x_expand: true})),
        label(formatClock(message.time, now), 'harava-message-time'),
        iconButton('window-close-symbolic', 'Close the message', onClose),
    ]));
    return item;
}

function recentIcon(dryRun, styleClass) {
    return new St.Icon({
        icon_name: dryRun ? 'document-edit-symbolic' : 'object-select-symbolic',
        style_class: styleClass,
    });
}

// A tag of the "RECENT ACTIVITY" header: the icon of the rows and its meaning.
export function recentTag(dryRun) {
    const tag = new St.BoxLayout({
        style_class: `harava-tag ${dryRun ? '' : 'harava-tag-removed'}`,
        y_align: Clutter.ActorAlign.CENTER,
    });
    tag.add_child(recentIcon(dryRun, 'harava-tag-icon'));
    tag.add_child(label(dryRun ? 'dry run' : 'removed', 'harava-tag-text'));
    return tag;
}

// One line of "Recent activity".
export function recentRow(entry, now) {
    const name = entry.path !== null ? tildePath(entry.path, HOME) : entry.name;
    const item = staticItem('harava-recent');
    item.add_child(hbox('harava-row-line', [
        recentIcon(entry.dry_run, 'popup-menu-icon harava-recent-icon'),
        label(name, 'harava-recent-name', {x_expand: true}),
        label(formatBytes(entry.bytes), 'harava-row-size harava-recent-size'),
        label(formatAgo(entry.time, now), 'harava-recent-time'),
    ]));
    return item;
}
