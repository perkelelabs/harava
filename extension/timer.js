// The state of the systemd timer that runs the automatic removal.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

import {isCancelled} from './harava.js';

const TIMER = 'harava.timer';

function callSystemd(method, parameters, replyType, cancellable) {
    return new Promise((resolve, reject) => {
        Gio.DBus.session.call('org.freedesktop.systemd1', '/org/freedesktop/systemd1',
            'org.freedesktop.systemd1.Manager', method, parameters, new GLib.VariantType(replyType),
            Gio.DBusCallFlags.NO_AUTO_START, 2000, cancellable, (connection, result) => {
                try {
                    resolve(connection.call_finish(result).deepUnpack());
                } catch (error) {
                    reject(error);
                }
            });
    });
}

// 'on' when the timer runs now or starts at the login, 'off' when it does
// neither or does not exist, 'unknown' when systemd gives no answer.
export async function timerState(cancellable) {
    try {
        const [[units], [files]] = await Promise.all([
            callSystemd('ListUnitsByNames', new GLib.Variant('(as)', [[TIMER]]),
                '(a(ssssssouso))', cancellable),
            callSystemd('ListUnitFilesByPatterns', new GLib.Variant('(asas)', [[], [TIMER]]),
                '(a(ss))', cancellable),
        ]);
        const active = units.some(([, , , activeState]) => activeState === 'active');
        const enabled = files.some(([, fileState]) => fileState === 'enabled');
        return active || enabled ? 'on' : 'off';
    } catch (error) {
        if (isCancelled(error))
            throw error;
        return 'unknown';
    }
}
