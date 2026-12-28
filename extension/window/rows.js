// Widgets of the window. They show data and call the handlers that the
// window gives. They do not call harava.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Gtk from 'gi://Gtk?version=4.0';
import Pango from 'gi://Pango';

import {classLabel, details, formatAgeDays, formatBytes, plural, sizeBand, tildePath} from '../format.js';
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

// A label at least as wide as the text `widest` in the font of the label.
// A count of characters (width_chars) is not sufficient: the width of a
// text in average characters is different in each font.
const ColumnLabel = GObject.registerClass(class ColumnLabel extends Gtk.Label {
    constructor(params, widest) {
        super(params);
        this._widest = widest;
    }

    vfunc_measure(orientation, forSize) {
        const [min, nat, minBaseline, natBaseline] = super.vfunc_measure(orientation, forSize);
        if (orientation !== Gtk.Orientation.HORIZONTAL)
            return [min, nat, minBaseline, natBaseline];
        const [width] = this.create_pango_layout(this._widest).get_pixel_size();
        return [Math.max(min, width), Math.max(nat, width), minBaseline, natBaseline];
    }
});

// A button of a list row. It is not sensitive while its handler runs, so
// that a second click does not give the same command again. The style
// harava-row-button makes it lower and narrower than a usual button, so that
// the texts of the row get the space. Its text is as wide as `widest`, the
// widest button text of the list, so that a column has the same width in
// each row.
function rowButton(text, onClick, cssClasses, widest) {
    const widget = new Gtk.Button({
        child: new ColumnLabel({
            label: text,
            css_classes: cssClasses,
            valign: Gtk.Align.BASELINE_CENTER,
        }, widest),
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
function buttonColumns(buttons, params = {}) {
    return hbox(6, buttons.map(widget => widget ?? new Gtk.Box()), {
        homogeneous: true,
        valign: Gtk.Align.BASELINE_CENTER,
        ...params,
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
        removable ? suggestionButton(isGroup ? 'Remove all…' : 'Remove…', () => on.remove(suggestion), ['error'])
            : null,
        suggestionButton('Keep 7d', () => on.keepDays(suggestion, 7)),
        suggestionButton(isGroup ? 'Keep all' : 'Keep', () => on.keep(suggestion)),
        suggestion.path !== null ? suggestionButton('Open', () => on.open(suggestion)) : null,
    ])], sizeBand(suggestion.bytes));
}

function suggestionButton(text, onClick, cssClasses = []) {
    return rowButton(text, onClick, cssClasses, 'Remove all…');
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
    const columns = isDirectory
        ? buttonColumns([
            usageButton('Open', () => on.open(entry)),
            usageButton('Add…', () => on.addRoot(entry), 'Add as a cleaning path'),
        ])
        : emptyColumns(['Open', 'Add…'].map(text => usageButton(text, () => {})));
    return listRow(texts, formatBytes(entry.bytes), [columns], sizeBand(entry.bytes));
}

function usageButton(text, onClick, tooltip = null) {
    const widget = rowButton(text, onClick, [], 'Open');
    widget.tooltip_text = tooltip;
    return widget;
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

// A row of the removal list (listSections): the header of a section, an
// entry, or a group of small entries with an arrow that shows its members.
// `on` has: isSelected, select, isOpen, toggleSection, remove, keep, open,
// rule, keepImage, removeGroup, keepGroup, openGroup, ruleGroup, isGroupOpen,
// toggle. A list with no plan ID has no selection, no removal and no "Keep":
// it comes from an older harava, which keeps only suggestions. An image has
// "Keep…" at the place of "Keep": it keeps the image with a rule. An entry
// with no path has no "Open".
export function planRow(row, on) {
    if (row.section)
        return planSectionRow(row, on);
    return row.group ? planGroupRow(row, on) : planEntryRow(row, on);
}

function planButton(text, onClick, cssClasses = []) {
    return rowButton(text, onClick, cssClasses, 'Remove…');
}

// The start padding of a flat button in Adwaita.
const BUTTON_PADDING = 10;
// The arrow of a section or a group and the space after it.
const ARROW_WIDTH = 16 + 6;
// The start of a section header, and the column of its check box. The check
// box of Adwaita has a padding of 3 px, thus its box starts at 12 px, as the
// texts of the rows.
const HEADER_START = 9;
const CHECK_COLUMN = 26;
// The rows of a section start under the title of the section.
const SECTION_INDENT = HEADER_START + CHECK_COLUMN + BUTTON_PADDING + ARROW_WIDTH - 12;

// A flat button with an arrow before `content`: a click on the arrow or on
// the content shows or hides the rows below it. The row data does not tell
// if the rows show: `isOpen` tells it at bind, and `refresh` again at each
// RowList.update. Thus a click changes the arrow of the same widget, and
// the keyboard focus stays on the button.
function openButton(content, isOpen, onClick) {
    const arrow = new Gtk.Image({valign: Gtk.Align.BASELINE_CENTER});
    const button = new Gtk.Button({
        child: hbox(6, [arrow, content], {valign: Gtk.Align.BASELINE_CENTER}),
        css_classes: ['flat'],
        hexpand: true,
        valign: Gtk.Align.BASELINE_CENTER,
    });
    button.connect('clicked', onClick);
    const refresh = () => {
        const open = isOpen();
        arrow.icon_name = open ? 'pan-down-symbolic' : 'pan-end-symbolic';
        button.tooltip_text = open ? 'Hide the items' : 'Show the items';
    };
    refresh();
    return {button, refresh};
}

// Columns as wide as `buttons`, with nothing that a person sees, clicks or
// reaches with the keyboard. They put the size of a row with no buttons in
// the size column of the other rows. The role PRESENTATION hides the buttons
// from a screen reader: GTK 4.14 ignores the state HIDDEN there.
function emptyColumns(buttons) {
    for (const widget of buttons)
        widget.set({opacity: 0, can_target: false, focusable: false});
    return buttonColumns(buttons, {accessible_role: Gtk.AccessibleRole.PRESENTATION});
}

// The check box that selects a section, with no label: the title is its
// accessible name and its tooltip. As the open state, the row data does not
// tell if the section is selected: `isSelected` tells it at bind and at
// each RowList.update. A click changes only the selection, thus the widget
// and the keyboard focus stay.
function sectionCheck(section, on) {
    const check = new Gtk.CheckButton({
        active: on.isSelected(section.key),
        sensitive: !(on.isLocked?.() ?? false),
        tooltip_text: section.title,
        valign: Gtk.Align.CENTER,
    });
    check.update_property([Gtk.AccessibleProperty.LABEL], [section.title]);
    check.connect('toggled', () => on.select(section.key, check.active));
    const refresh = () => {
        const selected = on.isSelected(section.key);
        if (check.active !== selected)
            check.active = selected;
        check.sensitive = !(on.isLocked?.() ?? false);
    };
    return {check, refresh};
}

// The header of a section: the check box, the arrow and the title in one
// flat button, the number of items and the size. A list with no plan ID has
// no check box, but its column stays, so that the rows start at the same
// place. In a narrow window the title wraps and the number stays complete.
function planSectionRow({section, canApprove}, on) {
    const {button, refresh} = openButton(label(section.title, ['heading'], {
        ellipsize: Pango.EllipsizeMode.NONE,
        wrap: true,
        valign: Gtk.Align.BASELINE_CENTER,
    }), () => on.isOpen(section.key), () => on.toggleSection(section.key));
    const selection = canApprove ? sectionCheck(section, on) : null;
    const checkColumn = hbox(0, selection ? [selection.check] : [], {width_request: CHECK_COLUMN});
    const count = label(plural(section.count, 'item', 'items'), ['numeric', 'dim-label'], {
        ellipsize: Pango.EllipsizeMode.NONE,
        valign: Gtk.Align.BASELINE_CENTER,
    });
    const widget = hbox(12, [hbox(0, [checkColumn, button], {hexpand: true}), count,
        sizeLabel(formatBytes(section.bytes), sizeBand(section.bytes)),
        emptyColumns(['Remove…', 'Keep', 'Open', 'Rule…'].map(text => planButton(text, () => {})))], {
        css_classes: ['harava-section'],
        margin_top: 8,
        margin_bottom: 8,
        margin_start: HEADER_START,
        margin_end: 12,
    });
    widget.refresh = () => {
        refresh();
        selection?.refresh();
    };
    // RowList.focus gives the focus to the arrow, not to the check box, so
    // that a space bar does not change a selection that the person did not
    // choose.
    widget.focusTarget = button;
    return widget;
}

// An entry starts under the title of its section, and a member of an open
// group under the title of the group.
function planEntryRow({entry, canApprove, member}, on) {
    const columns = buttonColumns([
        canApprove ? planButton('Remove…', () => on.remove(entry), ['error']) : null,
        isImage(entry) ? planButton('Keep…', () => on.keepImage(entry))
            : canApprove ? planButton('Keep', () => on.keep(entry)) : null,
        entry.path !== null ? planButton('Open', () => on.open(entry)) : null,
        planButton('Rule…', () => on.rule(entry)),
    ]);
    columns.sensitive = !(on.isLocked?.() ?? false);
    const widget = listRow(planTexts(entry), formatBytes(entry.bytes), [columns], sizeBand(entry.bytes));
    widget.margin_start += SECTION_INDENT + (member ? ARROW_WIDTH : 0);
    widget.refresh = () => {
        columns.sensitive = !(on.isLocked?.() ?? false);
    };
    return widget;
}

// The arrow and the texts of a group row are one button, so that a click on
// the title opens the group too. The second line wraps in a narrow window,
// so that it is complete.
function planGroupRow({group, canApprove}, on) {
    const [first] = group.entries;
    const texts = textColumn([
        label(groupName(group, HOME), ['heading'], {ellipsize: Pango.EllipsizeMode.MIDDLE}),
        // A no-break space keeps "100 MB" on one line.
        label(details(classLabel(first.class), first.reason_text,
            `each smaller than ${formatBytes(GROUP_MAX_BYTES).replace(' ', '\u00a0')}`), ['caption', 'dim-label'], {
            ellipsize: Pango.EllipsizeMode.NONE,
            wrap: true,
        }),
    ]);
    const {button, refresh} = openButton(texts, () => on.isGroupOpen(group.key), () => on.toggle(group));
    const columns = buttonColumns([
        canApprove ? planButton('Remove…', () => on.removeGroup(group), ['error']) : null,
        canApprove ? planButton('Keep', () => on.keepGroup(group)) : null,
        planButton('Open', () => on.openGroup(group)),
        planButton('Rule…', () => on.ruleGroup(group)),
    ]);
    columns.sensitive = !(on.isLocked?.() ?? false);
    const widget = rowBox(button, formatBytes(group.bytes), [columns], sizeBand(group.bytes));
    // The arrow starts under the title of the section, where the texts of
    // the entry rows start.
    widget.margin_start += SECTION_INDENT - BUTTON_PADDING;
    widget.refresh = () => {
        refresh();
        columns.sensitive = !(on.isLocked?.() ?? false);
    };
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

// The path of child positions from `root` to `widget`, below it.
function childPath(root, widget) {
    const path = [];
    for (let child = widget; child !== root; child = child.get_parent()) {
        let index = 0;
        for (let other = child.get_prev_sibling(); other; other = other.get_prev_sibling())
            index++;
        path.unshift(index);
    }
    return path;
}

function childAt(root, path) {
    let widget = root;
    for (const index of path) {
        widget = widget?.get_first_child();
        for (let i = 0; i < index && widget; i++)
            widget = widget.get_next_sibling();
    }
    return widget;
}

// A list that has widgets only for the rows on the screen, so that it can be
// long. `buildRow` makes the widget of one row from its data. `identify`
// gives the identity of a row, which stays when its data changes: then
// update() keeps the keyboard focus on a row that it makes again.
export class RowList {
    constructor(buildRow, identify = null) {
        this._identify = identify;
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
    // `position`, or of the last row, or to its `focusTarget`. A row that is
    // not on the screen has no widget, and nothing changes.
    focus(position) {
        if (position < 0 || this.length === 0)
            return;
        const item = this._store.get_item(Math.min(position, this.length - 1));
        const widget = this._widgetOf(item);
        if (widget?.focusTarget)
            widget.focusTarget.grab_focus();
        else
            widget?.child_focus(Gtk.DirectionType.TAB_FORWARD);
    }

    // The widget of the row of `item`, or null when the row has no widget.
    _widgetOf(item) {
        for (let child = this._view.get_first_child(); child; child = child.get_next_sibling()) {
            const widget = child.get_first_child();
            if (widget?.rowItem === item)
                return widget;
        }
        return null;
    }

    // The identity of the row with the keyboard focus and the path to the
    // control in it, when the row is between `start` and `end`, else null.
    _focusIn(start, end) {
        const focus = this._view.get_root()?.get_focus();
        if (!this._identify || !focus?.is_ancestor(this._view))
            return null;
        let widget = focus;
        while (widget && widget.rowItem === undefined)
            widget = widget.get_parent();
        const [found, position] = widget ? this._store.find(widget.rowItem) : [false, -1];
        if (!found || position < start || position >= end)
            return null;
        return {identity: this._identify(widget.rowItem.data), path: childPath(widget, focus)};
    }

    // Gives the keyboard focus to the same control of the new row with the
    // same identity, when the row has a widget.
    _focusAgain({identity, path}) {
        const position = this.find(data => this._identify(data) === identity);
        if (position === -1)
            return;
        const widget = this._widgetOf(this._store.get_item(position));
        if (widget === null)
            return;
        const control = childAt(widget, path);
        if (!control?.grab_focus())
            widget.child_focus(Gtk.DirectionType.TAB_FORWARD);
    }

    // Changes only the rows that are different, so that the list does not
    // scroll to the top after each decision. A new widget for the row with
    // the keyboard focus moves the focus to the first row of the list, thus
    // the focus goes back to the same control of the new widget. Then the
    // widgets on the screen that show a state which is not in the row data,
    // for example an open section, show it again.
    update(rows) {
        const items = rows.map(row => new RowItem(row));
        const oldKeys = Array.from({length: this.length}, (_, i) => this._store.get_item(i).key);
        const change = mergeRows(oldKeys, items.map(item => item.key));
        if (change !== null) {
            const [position, removed, added] = change;
            const focus = this._focusIn(position, position + removed);
            const stays = focus !== null && items.some(item => this._identify(item.data) === focus.identity);
            // When the row with the focus is gone, no control has the focus.
            // GTK moves a focus that is in a widget which it removes, one
            // frame later, to the first row, where a space bar changes a
            // section that the person did not choose. No focus at the
            // removal: no move.
            if (focus !== null && !stays)
                this._view.get_root().set_focus(null);
            this._store.splice(position, removed, items.slice(position, position + added.length));
            if (stays)
                this._focusAgain(focus);
        }
        this.refresh();
    }

    // Refreshes the widgets on the screen without rebuilding rows.
    refresh() {
        for (let child = this._view.get_first_child(); child; child = child.get_next_sibling())
            child.get_first_child()?.refresh?.();
    }
}
