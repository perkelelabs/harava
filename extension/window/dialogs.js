// Questions of the window.
import Adw from 'gi://Adw?version=1';

import {RowList, plainRow} from './rows.js';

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
