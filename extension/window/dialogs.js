// Questions of the window.
import Adw from 'gi://Adw?version=1';
import Gdk from 'gi://Gdk?version=4.0';
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk?version=4.0';
import Pango from 'gi://Pango';

import {formatBytes, plural} from '../format.js';
import {RowList, hbox, label, plainPlanRow, plainRow, vbox} from './rows.js';

const ENTER_KEYS = [Gdk.KEY_Return, Gdk.KEY_KP_Enter, Gdk.KEY_ISO_Enter];
const WRAPPED = {ellipsize: Pango.EllipsizeMode.NONE, wrap: true};
// The height of one item with its proof, and of a list of items at most.
const ITEM_HEIGHT = 76;
const ITEMS_HEIGHT = 240;

// question: {title, body, rows: [{title, size, detail}], choices: [{label,
// value, destructive}]}. Gives the value of the selected choice, or null for
// "Cancel" and Escape. "Cancel" is the default.
export function ask(parent, {title, body, rows, choices}) {
    const dialog = new Adw.AlertDialog({heading: title, body, close_response: 'cancel', default_response: 'cancel'});
    dialog.add_response('cancel', 'Cancel');
    for (const choice of choices) {
        dialog.add_response(choice.value, choice.label);
        if (choice.destructive)
            dialog.set_response_appearance(choice.value, Adw.ResponseAppearance.DESTRUCTIVE);
    }
    if (rows.length > 0) {
        const list = new RowList(plainRow);
        list.update(rows);
        list.widget.set({min_content_height: 240, min_content_width: 420});
        dialog.extra_child = list.widget;
    }
    return new Promise(resolve => {
        dialog.choose(parent, null, (_dialog, result) => {
            const value = dialog.choose_finish(result);
            resolve(value === 'cancel' ? null : value);
        });
    });
}

// Shows the widget in the viewport, when the layout has its new place.
function scrollTo(viewport, widget) {
    let frames = 0;
    viewport.add_tick_callback(() => {
        frames++;
        if (frames === 1)
            return GLib.SOURCE_CONTINUE;
        if (widget.get_mapped())
            viewport.scroll_to(widget, null);
        return GLib.SOURCE_REMOVE;
    });
}

// The row of a group: a check box, the count, the size, and an arrow that
// opens the list of the items.
function groupRow(group, columns, check) {
    const count = label(plural(group.count, 'item', 'items'), ['numeric', 'dim-label'], {xalign: 1});
    const size = label(formatBytes(group.bytes), ['numeric'], {xalign: 1});
    columns.count.add_widget(count);
    columns.size.add_widget(size);
    const arrow = new Gtk.ToggleButton({
        icon_name: 'pan-end-symbolic',
        css_classes: ['flat'],
        tooltip_text: 'Show the items',
    });
    const row = vbox(0, [hbox(12, [check, count, size, arrow], {margin_start: 12, margin_end: 6})]);

    let items = null;
    arrow.connect('toggled', () => {
        if (items === null) {
            items = new RowList(plainPlanRow);
            items.widget.set({
                vexpand: false,
                propagate_natural_height: true,
                min_content_height: Math.min(group.count * ITEM_HEIGHT, ITEMS_HEIGHT),
                max_content_height: ITEMS_HEIGHT,
            });
            items.update(group.entries);
            row.append(items.widget);
        }
        items.widget.visible = arrow.active;
        arrow.icon_name = arrow.active ? 'pan-down-symbolic' : 'pan-end-symbolic';
        if (arrow.active)
            scrollTo(row.get_ancestor(Gtk.Viewport), row);
    });
    return row;
}

// The question of removalQuestion(). Gives {groups, turnOn}: the selected
// groups and the state of the check box "Turn on automatic removal", or null
// for "Cancel" and Escape. "Cancel" is the default and has the focus. harava
// turns on automatic removal only with the full list, thus the box is active
// only while all groups are selected, and the groups cannot change while
// the box is on.
export function askRemoval(parent, question) {
    const checks = new Map(question.groups.map(group => [group,
        new Gtk.CheckButton({active: true, child: label(group.title, [], {hexpand: true}), hexpand: true})]));
    const inOrder = () => question.groups.filter(group => checks.get(group).active);
    const cancel = new Gtk.Button({label: 'Cancel'});
    const remove = new Gtk.Button({css_classes: ['destructive-action']});
    const turnOn = new Gtk.CheckButton({label: 'Turn on automatic removal'});
    const allGroups = label('Select all groups to turn on automatic removal.', ['caption', 'dim-label'],
        {margin_start: 28});
    const nextLines = question.next(false).map(line => label(`• ${line}`, [], WRAPPED));
    const update = () => {
        const selected = inOrder();
        const all = selected.length === question.groups.length;
        if (!all)
            turnOn.active = false;
        turnOn.sensitive = all;
        allGroups.visible = !all;
        checks.forEach(check => {
            check.sensitive = !turnOn.active;
        });
        question.next(turnOn.active).forEach((line, i) => {
            nextLines[i].label = `• ${line}`;
        });
        remove.label = question.button(selected);
        remove.sensitive = selected.length > 0;
    };
    checks.forEach(check => check.connect('toggled', update));
    turnOn.connect('toggled', update);
    update();
    // Enter never removes, also when the button has the focus.
    const keys = new Gtk.EventControllerKey({propagation_phase: Gtk.PropagationPhase.CAPTURE});
    keys.connect('key-pressed', (_keys, keyval) => ENTER_KEYS.includes(keyval));
    remove.add_controller(keys);

    const columns = {
        count: new Gtk.SizeGroup({mode: Gtk.SizeGroupMode.HORIZONTAL}),
        size: new Gtk.SizeGroup({mode: Gtk.SizeGroupMode.HORIZONTAL}),
    };
    const groups = new Gtk.ListBox({
        selection_mode: Gtk.SelectionMode.NONE,
        css_classes: ['boxed-list'],
        margin_top: 2,
        margin_bottom: 2,
        margin_start: 2,
        margin_end: 2,
    });
    for (const group of question.groups) {
        groups.append(new Gtk.ListBoxRow({
            child: groupRow(group, columns, checks.get(group)),
            activatable: false,
            focusable: false,
        }));
    }

    const dialog = new Adw.Dialog({
        title: question.title,
        default_widget: cancel,
        focus_widget: cancel,
        child: vbox(12, [
            vbox(4, [
                label(question.title, ['title-2'], {xalign: 0.5, ...WRAPPED}),
                label(question.detail, ['dim-label'], {xalign: 0.5}),
            ]),
            new Gtk.ScrolledWindow({
                child: groups,
                hscrollbar_policy: Gtk.PolicyType.NEVER,
                propagate_natural_height: true,
                min_content_height: 80,
                vexpand: true,
            }),
            vbox(4, [label('What happens next:', ['heading']), ...nextLines]),
            ...question.canTurnOn ? [vbox(2, [turnOn, allGroups])] : [],
            hbox(12, [cancel, remove], {homogeneous: true}),
        ], {width_request: 660, margin_top: 24, margin_bottom: 24, margin_start: 24, margin_end: 24}),
    });
    // The final size is known now: the closed groups and room for one open
    // list, so that the dialog does not change its size when a group opens.
    const [, width] = dialog.child.measure(Gtk.Orientation.HORIZONTAL, -1);
    const [, height] = dialog.child.measure(Gtk.Orientation.VERTICAL, width);
    dialog.content_width = width;
    dialog.content_height = height + ITEMS_HEIGHT;
    return new Promise(resolve => {
        let answer = null;
        cancel.connect('clicked', () => dialog.close());
        remove.connect('clicked', () => {
            answer = {groups: inOrder(), turnOn: turnOn.active};
            dialog.close();
        });
        dialog.connect('closed', () => resolve(answer));
        dialog.present(parent);
    });
}

// The question of keepImageQuestion(), with the value that "Keep" saves.
// Gives true for "Keep", false for "Cancel" and Escape.
export function askKeepImage(parent, question) {
    const dialog = new Adw.AlertDialog({
        heading: question.title,
        body: question.body,
        close_response: 'cancel',
        default_response: 'cancel',
    });
    dialog.add_response('cancel', 'Cancel');
    dialog.add_response('keep', 'Keep');
    dialog.set_response_appearance('keep', Adw.ResponseAppearance.SUGGESTED);
    dialog.extra_child = vbox(6, [
        label('New value of Kept images', ['heading']),
        label(question.value, ['monospace'], {...WRAPPED, wrap_mode: Pango.WrapMode.WORD_CHAR}),
    ]);
    return new Promise(resolve => {
        dialog.choose(parent, null, (_dialog, result) => resolve(dialog.choose_finish(result) === 'keep'));
    });
}

// The question of ruleQuestion(), with an editor for `value`: a number of
// days or a size text. Gives the new value, 'settings' for "Open Settings"
// when the question has no setting, or null for "Cancel" and Escape.
export function askRule(parent, question, value) {
    const dialog = new Adw.AlertDialog({
        heading: question.title,
        body: question.body,
        close_response: 'cancel',
        default_response: 'cancel',
    });
    dialog.add_response('cancel', 'Cancel');
    let read = null;
    if (question.setting === null) {
        dialog.add_response('settings', 'Open Settings');
    } else {
        dialog.add_response('save', 'Save');
        dialog.set_response_appearance('save', Adw.ResponseAppearance.SUGGESTED);
        let editor;
        if (question.setting.kind === 'days') {
            editor = new Gtk.SpinButton({
                adjustment: new Gtk.Adjustment({
                    lower: question.setting.root === null ? 1 : 0,
                    upper: 3650,
                    step_increment: 1,
                    page_increment: 7,
                }),
                numeric: true,
            });
            editor.value = value;
            read = () => {
                editor.update();
                return editor.get_value_as_int();
            };
        } else {
            editor = new Gtk.Entry({text: String(value)});
            read = () => editor.text;
        }
        dialog.extra_child = vbox(6, [
            label(question.name, ['heading']),
            editor,
            label(question.hint, ['caption', 'dim-label'], WRAPPED),
        ]);
    }
    return new Promise(resolve => {
        dialog.choose(parent, null, (_dialog, result) => {
            const response = dialog.choose_finish(result);
            resolve(response === 'save' ? read() : response === 'settings' ? 'settings' : null);
        });
    });
}
