// Widgets of the window. They show data and call the handlers that the
// window gives. They do not call harava.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Gtk from 'gi://Gtk?version=4.0';
import Pango from 'gi://Pango';

import {classLabel, details, formatAgeDays, formatBytes, sizeBand, tildePath} from '../format.js';
import {GROUP_MAX_BYTES, groupName, isImage, mergeRows} from './decide.js';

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
// that a second click does not give the same command again. The style
// harava-row-button makes it lower and narrower than a usual button, so that
// the texts of the row get the space. `widthChars` is the smallest width of
// its text, so that a column has the same width in each row.
function rowButton(text, onClick, cssClasses = [], widthChars = 10) {
    const widget = new Gtk.Button({
        child: new Gtk.Label({
            label: text,
            css_classes: cssClasses,
            width_chars: widthChars,
            valign: Gtk.Align.BASELINE_CENTER,
        }),
        css_classes: ['harava-row-button'],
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
// entries with an arrow that shows its members. `on` has: remove, keep, open,
// rule, keepImage, removeGroup, keepGroup, openGroup, ruleGroup, toggle. A
// list with no plan ID has no removal and no "Keep": it comes from an older
// harava, which keeps only suggestions. An image has "Keep…" at the place of
// "Keep": it keeps the image with a rule. An entry with no path has no
// "Open".
export function planRow(row, on) {
    return row.group ? planGroupRow(row, on) : planEntryRow(row, on);
}

// The longest text of the buttons of the removal list is "Remove…".
const PLAN_BUTTON_CHARS = 8;

function planButton(text, onClick, cssClasses = []) {
    return rowButton(text, onClick, cssClasses, PLAN_BUTTON_CHARS);
}

// The start padding of a flat button in Adwaita.
const BUTTON_PADDING = 10;
// The arrow of a group and the space after it.
const ARROW_WIDTH = 16 + 6;

// A member of an open group starts under the title of the group.
function planEntryRow({entry, canApprove, member}, on) {
    const widget = listRow(planTexts(entry), formatBytes(entry.bytes), [buttonColumns([
        canApprove ? planButton('Remove…', () => on.remove(entry), ['error']) : null,
        isImage(entry) ? planButton('Keep…', () => on.keepImage(entry))
            : canApprove ? planButton('Keep', () => on.keep(entry)) : null,
        entry.path !== null ? planButton('Open', () => on.open(entry)) : null,
        planButton('Rule…', () => on.rule(entry)),
    ])], sizeBand(entry.bytes));
    if (member)
        widget.margin_start += ARROW_WIDTH;
    return widget;
}

// The arrow and the texts of a group row are one button, so that a click on
// the title opens the group too. The second line wraps in a narrow window,
// so that it is complete.
function planGroupRow({group, canApprove, open}, on) {
    const [first] = group.entries;
    const arrow = new Gtk.Image({
        icon_name: open ? 'pan-down-symbolic' : 'pan-end-symbolic',
        valign: Gtk.Align.BASELINE_CENTER,
    });
    const texts = textColumn([
        label(groupName(group, HOME), ['heading'], {ellipsize: Pango.EllipsizeMode.MIDDLE}),
        // A no-break space keeps "100 MB" on one line.
        label(details(classLabel(first.class), first.reason_text,
            `each smaller than ${formatBytes(GROUP_MAX_BYTES).replace(' ', '\u00a0')}`), ['caption', 'dim-label'], {
            ellipsize: Pango.EllipsizeMode.NONE,
            wrap: true,
        }),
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
        canApprove ? planButton('Remove…', () => on.removeGroup(group), ['error']) : null,
        canApprove ? planButton('Keep', () => on.keepGroup(group)) : null,
        planButton('Open', () => on.openGroup(group)),
        planButton('Rule…', () => on.ruleGroup(group)),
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
            // focus() finds the widget of a row from its item.
            listItem.child.rowItem = listItem.item;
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

    // The position of the first row whose data `predicate` accepts, or -1.
    find(predicate) {
        for (let i = 0; i < this.length; i++) {
            if (predicate(this._store.get_item(i).data))
                return i;
        }
        return -1;
    }

    // Gives the keyboard focus to the first button of the row at
    // `position`, or of the last row. A row that is not on the screen has
    // no widget, and nothing changes.
    focus(position) {
        if (position < 0 || this.length === 0)
            return;
        const item = this._store.get_item(Math.min(position, this.length - 1));
        for (let child = this._view.get_first_child(); child; child = child.get_next_sibling()) {
            const widget = child.get_first_child();
            if (widget?.rowItem === item) {
                widget.child_focus(Gtk.DirectionType.TAB_FORWARD);
                return;
            }
        }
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
