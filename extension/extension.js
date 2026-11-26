// harava for the GNOME Shell top bar. The extension only shows the output of
// the harava command and calls its commands (ADR 0001). See
// docs/extension.md.
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {HaravaIndicator} from './indicator.js';

export default class HaravaExtension extends Extension {
    enable() {
        this._indicator = new HaravaIndicator(this);
        Main.panel.addToStatusArea(this.uuid, this._indicator);
    }

    disable() {
        this._indicator.destroy();
        this._indicator = null;
    }
}
