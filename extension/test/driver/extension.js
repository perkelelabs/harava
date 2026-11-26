// Sandbox-only test driver for the harava extension. run-shell-test.sh
// installs it in the headless test shell. It exports RunTests and Eval on the
// session bus of that shell, and owns org.freedesktop.FileManager1 there, so
// that "Open" in the menu starts no file manager. It refuses to start without
// HARAVA_SANDBOX=1, so that it never runs in a real session.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {runTests} from './tests.js';

const IFACE = `<node><interface name="org.gnome.Shell.Extensions.HaravaTest">
<method name="RunTests"><arg type="s" direction="in" name="only"/><arg type="s" direction="out" name="result"/></method>
<method name="Eval"><arg type="s" direction="in" name="code"/><arg type="s" direction="out" name="result"/></method>
</interface></node>`;

const FILE_MANAGER_IFACE = `<node><interface name="org.freedesktop.FileManager1">
<method name="ShowItems"><arg type="as" direction="in" name="uris"/><arg type="s" direction="in" name="startup_id"/></method>
<method name="ShowFolders"><arg type="as" direction="in" name="uris"/><arg type="s" direction="in" name="startup_id"/></method>
</interface></node>`;

export default class HaravaTestDriver extends Extension {
    enable() {
        if (GLib.getenv('HARAVA_SANDBOX') !== '1')
            throw new Error('the harava test driver runs only in the test sandbox');
        const seat = Clutter.get_default_backend().get_default_seat();
        this.pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        this.testDir = GLib.getenv('HARAVA_TEST_DIR');
        this.fileManagerCalls = [];

        this._dbus = Gio.DBusExportedObject.wrapJSObject(IFACE, this);
        this._dbus.export(Gio.DBus.session, '/org/gnome/Shell/Extensions/HaravaTest');
        this._fileManager = Gio.DBusExportedObject.wrapJSObject(FILE_MANAGER_IFACE, {
            ShowItems: uris => this.fileManagerCalls.push(['ShowItems', ...uris]),
            ShowFolders: uris => this.fileManagerCalls.push(['ShowFolders', ...uris]),
        });
        this._fileManager.export(Gio.DBus.session, '/org/freedesktop/FileManager1');
        this._nameId = Gio.bus_own_name_on_connection(Gio.DBus.session,
            'org.freedesktop.FileManager1', Gio.BusNameOwnerFlags.REPLACE, null, null);
        console.log('harava test driver: enabled');
    }

    disable() {
        Gio.bus_unown_name(this._nameId);
        this._fileManager?.unexport();
        this._dbus?.unexport();
        this._dbus = this._fileManager = null;
        this.pointer = null;
    }

    // Runs the tests whose names contain `only` (all tests for ''), writes
    // the report to $HARAVA_TEST_DIR/report.json, and answers "pass" or
    // "fail". It always answers, also when the test code throws.
    async RunTestsAsync([only], invocation) {
        let passed = false;
        try {
            const report = await runTests(this, only);
            GLib.file_set_contents(`${this.testDir}/report.json`, JSON.stringify(report, null, 2));
            passed = report.length > 0 && report.every(result => result.ok);
        } catch (error) {
            console.error(`harava test driver: ${error}\n${error.stack}`);
        }
        invocation.return_value(new GLib.Variant('(s)', [passed ? 'pass' : 'fail']));
    }

    // For a manual look: runs the code with `ext` (this driver) and `Main`.
    Eval(code) {
        try {
            const result = new Function('ext', 'Main', code)(this, Main);
            return JSON.stringify({ok: true, result: result ?? null});
        } catch (error) {
            return JSON.stringify({ok: false, error: `${error}\n${error.stack}`});
        }
    }

    // Saves a PNG of a part of the stage to $HARAVA_TEST_DIR/shots/NAME.png.
    async screenshot(name, [x, y, width, height]) {
        const dir = `${this.testDir}/shots`;
        GLib.mkdir_with_parents(dir, 0o700);
        const file = Gio.File.new_for_path(`${dir}/${name}.png`);
        const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
        const shooter = new Shell.Screenshot();
        await new Promise((resolve, reject) => {
            shooter.screenshot_area(Math.round(x), Math.round(y), Math.round(width),
                Math.round(height), stream, (_shooter, result) => {
                    try {
                        shooter.screenshot_area_finish(result);
                        resolve();
                    } catch (error) {
                        reject(error);
                    }
                });
        });
        stream.close(null);
        return file.get_path();
    }
}
