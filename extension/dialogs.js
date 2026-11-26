// A modal dialog with a title, a description, optional lists and buttons.
// The indicator builds the confirmations, the dry run list, the history and
// the about text with it.
import Clutter from 'gi://Clutter';
import St from 'gi://St';

import * as Dialog from 'resource:///org/gnome/shell/ui/dialog.js';
import * as ModalDialog from 'resource:///org/gnome/shell/ui/modalDialog.js';

import {hbox, label, vbox} from './rows.js';

// The rows of all lists of a dialog, at most. The Shell builds each row as
// widgets, so a list of some hundred removals stays a fixed size.
const MAX_ROWS = 100;

// lists: [{title, note, rows: [{title, size, detail}]}], in one scroll view.
// After MAX_ROWS rows, a list shows "and N more" in place of its rows.
function listView(lists) {
    const box = vbox('harava-dialog-list');
    let left = MAX_ROWS;
    for (const list of lists) {
        if (list.title) {
            box.add_child(hbox('harava-dialog-list-header', [
                label(list.title, 'harava-dialog-list-title', {x_expand: true}),
                label(list.note ?? '', 'harava-dialog-list-note'),
            ]));
        }
        const shown = list.rows.slice(0, left);
        left -= shown.length;
        for (const row of shown) {
            box.add_child(vbox('harava-dialog-row', [
                hbox('harava-row-line', [
                    label(row.title, 'harava-row-name', {x_expand: true}),
                    label(row.size, 'harava-row-size'),
                ]),
                label(row.detail, 'harava-row-detail'),
            ]));
        }
        if (shown.length < list.rows.length)
            box.add_child(label(`and ${list.rows.length - shown.length} more`, 'harava-row-detail'));
    }
    return new St.ScrollView({
        style_class: 'harava-dialog-scroll',
        hscrollbar_policy: St.PolicyType.NEVER,
        vscrollbar_policy: St.PolicyType.AUTOMATIC,
        child: box,
    });
}

// Opens the dialog. choices: [{label, value}]. The first button is always
// the cancel button, which also has the Escape key. Gives the dialog and a
// promise of the value of the selected choice, or null for cancel. A dialog
// that closes in a different way, for example at disable, also gives null.
// When the dialog cannot get the input (another grab is active), the dialog
// is null and the promise gives null.
export function openDialog({title, description, lists = [], choices = [], cancelLabel = 'Cancel'}) {
    const dialog = new ModalDialog.ModalDialog({styleClass: 'harava-dialog'});
    dialog.contentLayout.add_child(new Dialog.MessageDialogContent({title, description}));
    if (lists.length > 0)
        dialog.contentLayout.add_child(listView(lists));

    let resolve;
    const answer = new Promise(r => {
        resolve = r;
    });
    dialog.connect('destroy', () => resolve(null));
    const finish = value => {
        resolve(value);
        dialog.close();
    };
    dialog.setButtons([
        {label: cancelLabel, action: () => finish(null), key: Clutter.KEY_Escape},
        ...choices.map(choice => ({label: choice.label, action: () => finish(choice.value)})),
    ]);
    if (!dialog.open()) {
        // The destroy handler gives null.
        dialog.destroy();
        return {dialog: null, answer};
    }
    return {dialog, answer};
}
