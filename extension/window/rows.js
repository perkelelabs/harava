// Widgets of the window. They show data and call the handlers that the
// window gives. They do not call harava.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Gtk from 'gi://Gtk?version=4.0';
import Pango from 'gi://Pango';

import {classLabel, details, formatAgeDays, formatBytes, sizeBand, tildePath} from '../format.js';
import {GROUP_MAX_BYTES, isImage, mergeRows} from './decide.js';

const HOME = GLib.get_home_dir();
// The hints of the members that a group row shows, at most.
const MEMBER_HINTS = 3;

export function label(text, cssClasses = [], params = {}) {
    return new Gtk.Label({
        label: text,
        css_classes: cssClasses,
        xalign: 0,
        ellipsize: Pango.EllipsizeMode.END,
        ...params,
    });
}

// A text that a person can copy, on more lines when it is long.
function hint(text) {
    return label(text, ['caption', 'monospace'], {
        ellipsize: Pango.EllipsizeMode.NONE,
        wrap: true,
        wrap_mode: Pango.WrapMode.WORD_CHAR,
        selectable: true,
    });
}

export function box(orientation, spacing, children, params = {}) {
    const widget = new Gtk.Box({orientation, spacing, ...params});
    children.forEach(child => widget.append(child));
    return widget;
}

export function vbox(spacing, children, params = {}) {
    return box(Gtk.Orientation.VERTICAL, spacing, children, params);
}

export function hbox(spacing, children, params = {}) {
    return box(Gtk.Orientation.HORIZONTAL, spacing, children, params);
}

// A button of a list row. It is not sensitive while its handler runs, so
// that a second click does not give the same command again.
function rowButton(text, onClick, cssClasses = []) {
    const widget = new Gtk.Button({
        child: new Gtk.Label({
            label: text,
            css_classes: cssClasses,
            width_chars: 10,
            valign: Gtk.Align.BASELINE_CENTER,
        }),
        valign: Gtk.Align.BASELINE_CENTER,
    });
    widget.connect('clicked', async () => {
        widget.sensitive = false;
        try {
            await onClick();
        } finally {
            widget.sensitive = true;
        }
    });
    return widget;
}

// Columns of the same width. A null gives an empty column, so that a button
// has the same place in each row of a list.
function buttonColumns(buttons) {
    return hbox(6, buttons.map(widget => widget ?? new Gtk.Box()), {
        homogeneous: true,
        valign: Gtk.Align.BASELINE_CENTER,
    });
}

const SIZE_COLORS = {
    yellow: ['#f8e45c', '#9c6e03'],
    orange: ['#ffa348', '#e66100'],
    brown: ['#f5c211', '#a0522d'],
};

// The CSS of the sizes of the lists, for the dark or the light style. All sizes
// are bold. In the dark style, brown is gold, because a light brown looks grey on
// a dark background.
export function sizeCss(dark) {
    return Object.entries(SIZE_COLORS)
        .map(([band, colors]) => `.harava-size-${band} { color: ${colors[dark ? 0 : 1]}; }`)
        .concat('.harava-size { font-weight: bold; }')
        .join('\n');
}

function sizeLabel(bytesText, band = null) {
    const cssClasses = band ? ['numeric', 'harava-size', `harava-size-${band}`] : ['numeric', 'harava-size'];
    return label(bytesText, cssClasses, {
        width_chars: 8,
        xalign: 1,
        valign: Gtk.Align.BASELINE_CENTER,
    });
}

function textColumn(texts) {
    return vbox(2, texts, {hexpand: true, baseline_child: 0, valign: Gtk.Align.BASELINE_CENTER});
}

function listRow(texts, size, columns = [], band = null) {
    return rowBox(textColumn(texts), size, columns, band);
}

// The first line of the texts, the size and the button labels are on one
// baseline.
function rowBox(start, size, columns, band) {
    return hbox(12, [start, sizeLabel(size, band), ...columns], {
        margin_top: 8,
        margin_bottom: 8,
        margin_start: 12,
        margin_end: 12,
    });
}

// `on` has: remove, keep, keepDays, open. A group row offers the decision for
// all members. The row offers the removal only when harava can remove each
// item: an item with no action (for example a worktree with a detached HEAD)
// needs the person, and its hint tells what to do.
export function suggestionRow(suggestion, on) {
    const isGroup = suggestion.kind === 'group';
    const count = suggestion.members.length;
    const manual = suggestion.members.filter(member => member.action === null).length;
    const removable = isGroup ? manual === 0 : suggestion.action !== null;
    const where = isGroup && suggestion.path ? `in ${tildePath(suggestion.path, HOME)}` : null;

    const texts = [
        label(isGroup ? `${suggestion.name} (${count})` : suggestion.name, ['heading']),
        label(details(suggestion.reason_text, formatAgeDays(suggestion.age_days),
            classLabel(suggestion.class), where), ['caption', 'dim-label'], {
            ellipsize: Pango.EllipsizeMode.NONE,
            wrap: true,
        }),
    ];
    if (suggestion.hint)
        texts.push(hint(suggestion.hint));
    if (manual > 0)
        texts.push(label(`Harava cannot remove ${manual} of these ${count} items.`, ['caption', 'dim-label']));
    const hinted = suggestion.members.filter(member => member.hint);
    for (const member of hinted.slice(0, MEMBER_HINTS))
        texts.push(hint(`${member.name}: ${member.hint}`));
    if (hinted.length > MEMBER_HINTS)
        texts.push(label(`and ${hinted.length - MEMBER_HINTS} more hints`, ['caption', 'dim-label']));

    return listRow(texts, formatBytes(suggestion.bytes), [buttonColumns([
        removable ? rowButton(isGroup ? 'Remove all…' : 'Remove…', () => on.remove(suggestion), ['error']) : null,
        rowButton('Keep 7d', () => on.keepDays(suggestion, 7)),
        rowButton(isGroup ? 'Keep all' : 'Keep', () => on.keep(suggestion)),
        suggestion.path !== null ? rowButton('Open', () => on.open(suggestion)) : null,
    ])], sizeBand(suggestion.bytes));
}

const USAGE_NAMES = {
    podman_images: 'Podman images',
    podman_volumes: 'Podman volumes',
};

// `on` has: open, addRoot.
export function usageRow(entry, on) {
    const isDirectory = entry.kind === 'directory';
    const name = entry.path !== null ? tildePath(entry.path, HOME) : USAGE_NAMES[entry.kind] ?? entry.kind;
    const texts = [label(name, ['heading'])];
    if (!isDirectory) {
        texts.push(label('Only podman removes these. See the suggestions.', ['caption', 'dim-label']));
    }
    return listRow(texts, formatBytes(entry.bytes), [buttonColumns([
        isDirectory ? rowButton('Open', () => on.open(entry)) : null,
        isDirectory ? rowButton('Add as path…', () => on.addRoot(entry)) : null,
    ])], sizeBand(entry.bytes));
}

function planTexts(entry) {
    const texts = [
        label(entry.path !== null ? tildePath(entry.path, HOME) : entry.name, ['heading'],
            {ellipsize: Pango.EllipsizeMode.MIDDLE}),
        label(details(classLabel(entry.class), entry.reason_text), ['caption', 'dim-label']),
    ];
    if (entry.evidence)
        texts.push(label(entry.evidence, ['caption', 'dim-label'], {tooltip_text: entry.evidence}));
    return texts;
}

// An entry of the removal list, with no buttons.
export function plainPlanRow(entry) {
    return listRow(planTexts(entry), formatBytes(entry.bytes));
}

// A row of the removal list (listRows): an entry, or a group of small
// entries with an arrow that shows its members. `on` has: remove, open, rule,
// keepImage, removeGroup, openGroup, ruleGroup, toggle. A list with no plan
// ID has no removal. An image has no path, thus "Keep…" is at the place of
// "Open".
export function planRow(row, on) {
    return row.group ? planGroupRow(row, on) : planEntryRow(row, on);
}

// The start padding of a flat button in Adwaita.
const BUTTON_PADDING = 10;
// The arrow of a group and the space after it.
const ARROW_WIDTH = 16 + 6;

// A member of an open group starts under the title of the group.
function planEntryRow({entry, canApprove, member}, on) {
    const widget = listRow(planTexts(entry), formatBytes(entry.bytes), [buttonColumns([
        canApprove ? rowButton('Remove…', () => on.remove(entry), ['error']) : null,
        entry.path !== null ? rowButton('Open', () => on.open(entry))
            : isImage(entry) ? rowButton('Keep…', () => on.keepImage(entry)) : null,
        rowButton('Rule…', () => on.rule(entry)),
    ])], sizeBand(entry.bytes));
    if (member)
        widget.margin_start += ARROW_WIDTH;
    return widget;
}

// The arrow and the texts of a group row are one button, so that a click on
// the title opens the group too.
function planGroupRow({group, canApprove, open}, on) {
    const [first] = group.entries;
    const arrow = new Gtk.Image({
        icon_name: open ? 'pan-down-symbolic' : 'pan-end-symbolic',
        valign: Gtk.Align.BASELINE_CENTER,
    });
    const texts = textColumn([
        label(`${group.count} items in ${tildePath(group.directory, HOME)}`, ['heading'],
            {ellipsize: Pango.EllipsizeMode.MIDDLE}),
        label(details(classLabel(first.class), first.reason_text,
            `each smaller than ${formatBytes(GROUP_MAX_BYTES)}`), ['caption', 'dim-label']),
    ]);
    const header = new Gtk.Button({
        child: hbox(6, [arrow, texts], {valign: Gtk.Align.BASELINE_CENTER}),
        tooltip_text: open ? 'Hide the items' : 'Show the items',
        css_classes: ['flat'],
        hexpand: true,
        valign: Gtk.Align.BASELINE_CENTER,
    });
    header.connect('clicked', () => on.toggle(group));
    const widget = rowBox(header, formatBytes(group.bytes), [buttonColumns([
        canApprove ? rowButton('Remove…', () => on.removeGroup(group), ['error']) : null,
        rowButton('Open', () => on.openGroup(group)),
        rowButton('Rule…', () => on.ruleGroup(group)),
    ])], sizeBand(group.bytes));
    // The arrow starts where the texts of the other rows start.
    widget.margin_start -= BUTTON_PADDING;
    return widget;
}

// {title, size, detail}, or {header, note} for the header of a group.
export function plainRow(row) {
    if (row.header !== undefined) {
        return hbox(12, [
            label(row.header, ['title-4'], {hexpand: true}),
            label(row.note, ['caption', 'dim-label']),
        ], {margin_top: 12, margin_bottom: 4, margin_start: 12, margin_end: 12});
    }
    return listRow([
        label(row.title, ['heading'], {ellipsize: Pango.EllipsizeMode.MIDDLE}),
        label(row.detail, ['caption', 'dim-label'], {ellipsize: Pango.EllipsizeMode.NONE, wrap: true}),
    ], row.size, [], row.band);
}

const RowItem = GObject.registerClass(class RowItem extends GObject.Object {
    constructor(data) {
        super();
        this.data = data;
        this.key = JSON.stringify(data);
    }
});

// A list that has widgets only for the rows on the screen, so that it can be
// long. `buildRow` makes the widget of one row from its data.
export class RowList {
    constructor(buildRow) {
        this._store = new Gio.ListStore({item_type: RowItem.$gtype});
        const factory = new Gtk.SignalListItemFactory();
        factory.connect('bind', (_factory, listItem) => {
            listItem.set({activatable: false, focusable: false, selectable: false});
            listItem.child = buildRow(listItem.item.data);
        });
        this._view = new Gtk.ListView({
            model: new Gtk.NoSelection({model: this._store}),
            factory,
            show_separators: true,
        });
        this.widget = new Gtk.ScrolledWindow({
            child: this._view,
            hscrollbar_policy: Gtk.PolicyType.NEVER,
            vexpand: true,
        });
    }

    get length() {
        return this._store.get_n_items();
    }

    // Changes only the rows that are different, so that the list does not
    // scroll to the top after each decision.
    update(rows) {
        const items = rows.map(row => new RowItem(row));
        const oldKeys = Array.from({length: this.length}, (_, i) => this._store.get_item(i).key);
        const change = mergeRows(oldKeys, items.map(item => item.key));
        if (change === null)
            return;
        const [position, removed, added] = change;
        this._store.splice(position, removed, items.slice(position, position + added.length));
    }
}
