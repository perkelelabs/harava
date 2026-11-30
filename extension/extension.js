// harava for the GNOME Shell top bar. The extension only shows the output of
// the harava command and calls its commands (ADR 0001). See
// docs/extension.md.
//
// GNOME Shell imports a module one time in a session, by its path. Thus this
// file only imports the menu from the directory that the file code-dir names
// (scripts/ext-pack.sh). A disable and an enable then start a new version of
// the menu. A new version of this file needs a new login.
import Gio from 'gi://Gio';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

Gio._promisify(Gio.File.prototype, 'load_contents_async');

export default class HaravaExtension extends Extension {
    // An error in enable() would set the state ERROR, and then GNOME Shell
    // does no disable and no enable before the next login. Thus the error
    // goes to the log, and the next `just install-replace` can repair it.
    async enable() {
        const token = this._token = {};
        try {
            const {HaravaIndicator} = await this._importMenu();
            // A disable came before the end of the import.
            if (this._token !== token)
                return;
            this._indicator = new HaravaIndicator(this);
            Main.panel.addToStatusArea(this.uuid, this._indicator);
        } catch (error) {
            console.warn(`harava cannot start its menu: ${error}\n${error.stack}`);
        }
    }

    disable() {
        this._token = null;
        this._indicator?.destroy();
        this._indicator = null;
    }

    async _importMenu() {
        const [bytes] = await this.dir.get_child('code-dir').load_contents_async(null);
        const code = this.dir.get_child(new TextDecoder().decode(bytes).trim());
        return import(code.get_child('indicator.js').get_uri());
    }
}
