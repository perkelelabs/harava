// Checks the window of extension/window/ with the fake harava.
// run-shell-test.sh runs it in the test sandbox, on the display of the
// headless test shell, with the files of the package. It calls the harava in
// PATH, thus it refuses to run without HARAVA_SANDBOX=1, which only the
// sandbox sets.
//
//   gjs -m window-check.js EXTENSION_DIR [quit]
//
// With `quit`, it checks only "Quit" of the menu during a removal. Quit ends
// the application, thus it runs in a process of its own.
import Adw from 'gi://Adw?version=1';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Graphene from 'gi://Graphene';
import Gtk from 'gi://Gtk?version=4.0';
import System from 'system';

if (GLib.getenv('HARAVA_SANDBOX') !== '1' || ARGV.length < 1 || ARGV.length > 2) {
    printerr('window-check.js runs only in the test sandbox. Use `just ext-test`.');
    System.exit(2);
}

// GTK 4.14 has no getter for an accessible property. This spy keeps the
// accessible name that the window gives to a check box.
const updateProperty = Gtk.CheckButton.prototype.update_property;
Gtk.CheckButton.prototype.update_property = function (properties, values) {
    const index = properties.indexOf(Gtk.AccessibleProperty.LABEL);
    if (index !== -1)
        this.accessibleLabel = values[index];
    return updateProperty.call(this, properties, values);
};
const {HaravaApplication} = await import(`file://${ARGV[0]}/window/app.js`);
const {formatBytes, formatClock} = await import(`file://${ARGV[0]}/format.js`);
const FAKE = GLib.getenv('HARAVA_FAKE_STATE');
const SHELL_FAKE = `${GLib.getenv('HARAVA_TEST_DIR')}/fake`;
const QUIT = ARGV[1] === 'quit';

// IDs in fixtures/status.json and fixtures/pending.json.
const VOLUME = '6f1c2a9e0b7d4e35';
const GROUP = '3240e10a2d591cd1';
const MEMBERS = '1a2b3c4d5e6f7081 9e8d7c6b5a4f3021';
const SCRATCH = '4d3c2b1a09f8e7d6';
const PLAN = '5e2f8c1a9b7d4630';
const TEMPORARY = '0d9c8b7a6f5e4d3c';
const WORKTREES = '0a1b2c3d4e5f6071 1b2c3d4e5f607182';
const LONG_PLAN = 'c0ffeec0ffeec0ff';
const STAYS = 'An item that was not removed stays in the list until the next scan.';
const TURN_ON = 'Turn on automatic removal';
const ALL_GROUPS = 'Select all groups on the page to turn on automatic removal.';
const REMOVE = 'Remove selected…';
const LIST_CHANGED = 'The list changed. Examine it, then remove again.';
const TEMPORARY_SETTING = {key: 'age_days.temporary', root: null, kind: 'days', title: 'Temporary file age limit'};

let failures = 0;

function sleep(ms) {
    return new Promise(resolve => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
        resolve();
        return GLib.SOURCE_REMOVE;
    }));
}

async function waitFor(what, condition, timeout = 5000) {
    const end = Date.now() + timeout;
    for (;;) {
        const value = condition();
        if (value)
            return value;
        if (Date.now() > end)
            throw new Error(`timeout: ${what}`);
        await sleep(50);
    }
}

function expect(what, actual, expected) {
    const a = JSON.stringify(actual);
    const e = JSON.stringify(expected);
    if (a === e) {
        print(`ok   ${what}`);
    } else {
        failures++;
        print(`FAIL ${what}\n     expected ${e}\n     actual   ${a}`);
    }
}

function readFile(path) {
    try {
        return new TextDecoder().decode(GLib.file_get_contents(path)[1]);
    } catch {
        return '';
    }
}

function writeFake(name, text) {
    GLib.file_set_contents(`${FAKE}/${name}`, text);
}

function calls() {
    return readFile(`${FAKE}/calls.log`).split('\n').filter(line => line);
}

// The calls that are not a read of a list.
function actions() {
    return calls().filter(line => !/^(status|pending --json|history )/.test(line));
}

function* widgets(root) {
    for (let child = root.get_first_child(); child; child = child.get_next_sibling()) {
        yield child;
        yield* widgets(child);
    }
}

function isLabel(pattern) {
    return widget => widget instanceof Gtk.Label && widget.get_mapped() &&
        (typeof pattern === 'string' ? widget.label === pattern : pattern.test(widget.label));
}

function find(root, what, predicate) {
    const widget = [...widgets(root)].find(predicate);
    if (!widget)
        throw new Error(`not shown: ${what}`);
    return widget;
}

function shows(root, pattern) {
    return [...widgets(root)].some(isLabel(pattern));
}

function buttonText(button) {
    if (button.label)
        return button.label;
    if (button.child instanceof Gtk.Label)
        return button.child.label;
    if (button.child instanceof Gtk.Stack) {
        const visible = button.child.visible_child;
        if (visible instanceof Gtk.Label)
            return visible.label;
        if (visible) {
            const found = [...widgets(visible)].find(widget => widget instanceof Gtk.Label && widget.get_mapped());
            return found?.label ?? null;
        }
    }
    return null;
}

// The row of a list, from its name: the parent of the row content.
function row(root, name) {
    for (let parent = find(root, `the row ${name}`, isLabel(name)); parent; parent = parent.get_parent()) {
        if (parent.get_css_name() === 'row')
            return parent;
    }
    throw new Error(`not in a row: ${name}`);
}

// The titles of the pages and "Settings" that do not show complete.
function ellipsizedTitles(root) {
    return [...widgets(root)].filter(isLabel(/^(Suggestions|Removal list|Where is the rest\?|History|Settings)$/))
        .filter(widget => widget.get_layout().is_ellipsized()).map(widget => widget.label);
}

// A widget in the header row of a section of the removal list.
function inSection(widget) {
    for (let parent = widget; parent; parent = parent.get_parent()) {
        if (parent.has_css_class('harava-section'))
            return true;
    }
    return false;
}

// The titles of the rows, not of the sections.
function rowNames(root) {
    return [...widgets(root)].filter(widget => widget instanceof Gtk.Label && widget.get_mapped() &&
        widget.has_css_class('heading') && !inSection(widget)).map(widget => widget.label);
}

function sectionNames(root) {
    return [...widgets(root)].filter(widget => widget instanceof Gtk.Label && widget.get_mapped() &&
        widget.has_css_class('heading') && inSection(widget)).map(widget => widget.label);
}

// The buttons that a person sees: a section header has transparent
// buttons that only give the width of the button columns.
function buttons(root) {
    return [...widgets(root)].filter(widget => widget instanceof Gtk.Button && widget.get_mapped() &&
        widget.opacity > 0 && buttonText(widget));
}

function button(root, text) {
    const widget = buttons(root).find(other => typeof text === 'string'
        ? buttonText(other) === text
        : text.test(buttonText(other)));
    if (!widget)
        throw new Error(`no button ${text}`);
    return widget;
}

function click(root, text) {
    const widget = button(root, text);
    if (!widget.is_sensitive())
        throw new Error(`the button ${text} is not sensitive`);
    widget.emit('clicked');
}

// Runs code in the headless test shell: the test driver with `ext` and Main.
function inShell(code) {
    return new Promise((resolve, reject) => Gio.DBus.session.call('org.gnome.Shell',
        '/org/gnome/Shell/Extensions/HaravaTest', 'org.gnome.Shell.Extensions.HaravaTest', 'Eval',
        new GLib.Variant('(s)', [code]), null, Gio.DBusCallFlags.NONE, -1, null,
        (connection, result) => {
            const {ok, result: value, error} = JSON.parse(connection.call_finish(result).deepUnpack()[0]);
            if (ok)
                resolve(value);
            else
                reject(new Error(error));
        }));
}

// Gives the window the focus of the shell. With no keyboard device, a window
// never knows that it has the focus.
async function activate(window) {
    await inShell(`const {Clutter} = imports.gi;
        ext.keyboard = Clutter.get_default_backend().get_default_seat()
            .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        Main.overview.hide();`);
    for (let i = 0; i < 50 && !window.is_active; i++) {
        await inShell(`const window = global.get_window_actors().map(actor => actor.meta_window)
                .find(other => other.get_title() === 'Harava disk cleaner');
            if (window)
                Main.activateWindow(window);`);
        await sleep(200);
    }
    if (!window.is_active)
        throw new Error('the window has no focus');
}

// A key of the virtual keyboard of the shell, as a person presses it.
async function pressKey(name) {
    await inShell(`const {Clutter, GLib} = imports.gi;
        for (const state of [Clutter.KeyState.PRESSED, Clutter.KeyState.RELEASED])
            ext.keyboard.notify_keyval(GLib.get_monotonic_time(), Clutter['KEY_${name}'], state);`);
    await sleep(300);
}

// A click with the virtual pointer of the shell in the middle of the actor
// that `actor`, the code of an expression, gives.
async function clickInShell(actor) {
    const [x, y] = await inShell(`const {Clutter} = imports.gi;
        const actor = ${actor};
        const [x, y] = actor.get_transformed_position();
        const [width, height] = actor.get_transformed_size();
        const point = [Math.round(x + width / 2), Math.round(y + height / 2)];
        const target = global.stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, ...point);
        if (target !== actor && !actor.contains(target))
            throw new Error('the point is not on the actor');
        return point;`);
    const pointer = 'const {Clutter, GLib} = imports.gi; const time = GLib.get_monotonic_time();';
    await inShell(`${pointer} ext.pointer.notify_absolute_motion(time, ${x}, ${y});`);
    for (const state of ['PRESSED', 'RELEASED']) {
        await sleep(40);
        await inShell(`${pointer} ext.pointer.notify_button(time, Clutter.BUTTON_PRIMARY, Clutter.ButtonState.${state});`);
    }
    await sleep(250);
}

// Saves a picture of the window to $HARAVA_TEST_DIR/shots.
async function shot(name) {
    await inShell(`const actor = global.get_window_actors()
            .find(other => other.meta_window.get_title() === 'Harava disk cleaner');
        ext.screenshot('${name}', [...actor.get_transformed_position(), ...actor.get_transformed_size()]);`);
    await sleep(500);
}

// A fake systemd with the timer, as timer.js asks it, until `stop`.
async function startSystemd(activeState, fileState) {
    const object = Gio.DBusExportedObject.wrapJSObject(`<node><interface name="org.freedesktop.systemd1.Manager">
        <method name="ListUnitsByNames"><arg type="as" direction="in"/>
            <arg type="a(ssssssouso)" direction="out"/></method>
        <method name="ListUnitFilesByPatterns"><arg type="as" direction="in"/><arg type="as" direction="in"/>
            <arg type="a(ss)" direction="out"/></method>
        </interface></node>`, {
        ListUnitsByNames: ([name]) => [[name, '', 'loaded', activeState, '', '', '/', 0, '', '/']],
        ListUnitFilesByPatterns: (_states, [name]) =>
            fileState === null ? [] : [[`/home/user/.config/systemd/user/${name}`, fileState]],
    });
    object.export(Gio.DBus.session, '/org/freedesktop/systemd1');
    let owner;
    await new Promise(resolve => {
        owner = Gio.bus_own_name_on_connection(Gio.DBus.session, 'org.freedesktop.systemd1',
            Gio.BusNameOwnerFlags.NONE, resolve, null);
    });
    return () => {
        Gio.bus_unown_name(owner);
        object.unexport();
    };
}

function listed(id, bytes, itemClass, reason, reasonText, path = null) {
    return {
        id, name: `name-${id}`, path, bytes, newest_change: '2026-11-20T12:00:00Z',
        action: path === null ? {type: 'podman_image_rm', id} : {type: 'remove_tree', path, root: '/home/user/tmp'},
        class: itemClass, reason, reason_text: reasonText, trigger: 'auto', evidence: `the proof of ${id}`,
        setting: reason === 'temp_name' ? TEMPORARY_SETTING : null,
    };
}

// A removal list as on a real machine: some groups, and one group of 888
// items.
const LONG_LIST = [
    ...Array.from({length: 29}, (_, i) => listed(`d${i}`, 1600000000, 'container_image', 'dangling_image',
        'dangling image')),
    ...Array.from({length: 21}, (_, i) => listed(`c${i}`, 1600000000, 'build_output', 'cargo_target',
        'Cargo build output', `/home/user/src/worktrees/myapp-${i}/target`)),
    listed('go', 17470000000, 'go_cache', 'go_cache_over_limit', 'Go build cache is larger than its limit',
        '/home/user/.cache/go-build'),
    ...Array.from({length: 888}, (_, i) => listed(`t${i}`, 6400000, 'temporary', 'temp_name',
        'name of a temporary-file program', `/home/user/tmp/tmp${String(i).padStart(8, '0')}`)),
    ...Array.from({length: 8}, (_, i) => listed(`p${i}`, 620000000, 'container_image', 'pullable_image',
        'unused image that can be pulled again')),
    listed('v', 37700000, 'build_output', 'python_venv', 'Python virtual environment', '/home/user/src/app/.venv'),
    listed('k', 15300000, 'build_output', 'package_cache', 'package download cache', '/home/user/src/app/.npm'),
    listed('s', 1400000, 'build_output', 'cachedir_tag', 'has a CACHEDIR.TAG', '/home/user/src/app/.mypy_cache'),
].sort((a, b) => b.bytes - a.bytes);

function fixture(name) {
    const file = Gio.File.new_for_uri(import.meta.url).get_parent().get_child('fixtures').get_child(name);
    return JSON.parse(new TextDecoder().decode(file.load_contents(null)[1]));
}

// A removal list as on a real machine: many small items in ~/tmp, two large
// items with the same directory, class and reason, and the entries of the
// fixture.
const SMALL_IDS = Array.from({length: 1100}, (_, i) => `s${String(i).padStart(4, '0')}`);
const SMALL_LIST = [
    ...fixture('pending.json').entries,
    ...SMALL_IDS.map((id, i) => listed(id, 20000 + i * 10, 'temporary', 'temp_name',
        'name of a temporary-file program', `/home/user/tmp/${id}`)),
    ...['large-0', 'large-1'].map(id => listed(id, 5700000000, 'temporary', 'temp_name',
        'name of a temporary-file program', `/home/user/tmp/${id}`)),
].sort((a, b) => b.bytes - a.bytes);

function writeList(entries, created = '2026-11-26T11:42:00Z') {
    writeFake('pending.json', JSON.stringify({
        version: 1,
        plan_id: LONG_PLAN,
        created,
        count: entries.length,
        bytes: entries.reduce((sum, entry) => sum + entry.bytes, 0),
        entries,
    }));
}

async function runChecks(app) {
    const current = () => app._current;
    const window = () => current().window;
    const dialog = () => window().visible_dialog;

    // Waits until no read of a page runs and the log has no new line.
    const quiet = async () => {
        let count = -1;
        await waitFor('no more calls', () => {
            const now = calls().length;
            const stable = now === count;
            count = now;
            return stable;
        });
        await sleep(200);
    };
    // A fresh state of the fake and a page that shows it.
    const open = async (scenario, page) => {
        for (const name of ['plan_id', 'pending.json', 'history.json', 'skipped', 'failed', 'notes', 'busy', 'slow', 'output.log',
            'config.json'])
            GLib.unlink(`${FAKE}/${name}`);
        writeFake('scenario', scenario);
        current().showPage(page);
        await current().reload();
        await quiet();
        writeFake('calls.log', '');
        return window();
    };
    const waitForCall = async line => {
        await waitFor(`the call "harava ${line}"`, () => calls().includes(line));
        await quiet();
    };
    const waitForDialog = async () => {
        await waitFor('the question', () => dialog() && buttons(dialog()).length > 0);
        await sleep(300);
    };
    const answer = async text => {
        click(dialog(), text);
        await waitFor('the question closes', () => !dialog());
    };
    const question = () => ({
        title: dialog().heading ?? dialog().title,
        buttons: buttons(dialog()).map(buttonText),
    });
    // The question of the removal list: the check box that turns on
    // automatic removal, and the texts of the rows of the selected sections.
    const turnOnBox = () => [...widgets(dialog())]
        .find(widget => widget instanceof Gtk.CheckButton && widget.label === TURN_ON) ?? null;
    const questionRows = () => [...widgets(dialog())].filter(widget => widget instanceof Gtk.ListBoxRow)
        .map(listRow => [...widgets(listRow)].filter(isLabel(/./)).map(widget => widget.label));
    const hasFocus = widget => widget.is_focus() || window().get_focus()?.is_ancestor(widget) === true;
    // The text of the message that shows.
    const messages = () => [...widgets(current()._toasts)]
        .filter(widget => widget instanceof Gtk.Label && widget.get_mapped() && inToast(widget))
        .map(widget => widget.label);
    const inToast = widget => {
        for (let parent = widget; parent; parent = parent.get_parent()) {
            if (parent.get_css_name() === 'toast')
                return true;
        }
        return false;
    };
    // A dismissed message stays on the screen for about 300 ms.
    const dismissAll = async () => {
        current()._messages.forEach(toast => toast.dismiss());
        await waitFor('no message', () => messages().length === 0, 8000);
    };

    const sizeClasses = (page, text) => [...widgets(page)].find(isLabel(text)).get_css_classes();

    // The sections of the removal list.
    const listView = () => current()._pages.get('list').view.list;
    // The flat button with the arrow and the title of a section or of a
    // directory group.
    const arrowButton = title => find(window(), `the title ${title}`, isLabel(title)).get_ancestor(Gtk.Button);
    const isOpen = title => arrowButton(title).child.get_first_child().icon_name === 'pan-down-symbolic';
    const toggleAll = () => buttonText(button(window(), /^(Show all|Collapse)$/));
    // The check box of a section header, and the summary of the page header.
    const sectionCheck = title => find(row(window(), title), `the check box of ${title}`,
        widget => widget instanceof Gtk.CheckButton);
    const listPage = () => current()._pages.get('list').view;
    const pageSummary = () => [listPage()._summary.label, listPage()._detail.label];
    const redButton = () => {
        const widget = button(listPage().actions, REMOVE);
        return widget.is_sensitive();
    };
    const scanAt = created => `Scanned at ${formatClock(created, new Date())}`;
    const FIXTURE_SCAN = scanAt('2026-11-26T11:42:00Z');
    const expandAll = async () => {
        if (toggleAll() === 'Show all') {
            click(window(), 'Show all');
            await sleep(200);
        }
    };
    const left = widget => Math.round(widget.compute_point(window(), new Graphene.Point({x: 0, y: 0}))[1].x);
    const rightEdge = widget => {
        const [, bounds] = widget.compute_bounds(window());
        return Math.round(bounds.origin.x + bounds.size.width);
    };
    const sizeOf = name => [...widgets(row(window(), name))]
        .find(widget => widget instanceof Gtk.Label && widget.has_css_class('harava-size'));
    // The row of the widget with the keyboard focus.
    const focusRow = () => {
        let widget = window().get_focus();
        while (widget && widget.get_css_name() !== 'row')
            widget = widget.get_parent();
        return widget ? rowNames(widget) : null;
    };

    // The first start with the argument `remove`, which a menu of older
    // code sends. It is a second name of the page `list`.
    await waitFor('the removal list', () => shows(window(), REMOVE));
    await quiet();
    expect('a start with remove shows the list and no question', [current()._stack.visible_child_name, dialog()],
        ['list', null]);
    expect('all sections are closed when the window opens', [sectionNames(window()), rowNames(window()),
        listView().length, toggleAll()], [['Go build cache is larger than its limit · go cache',
        'Name of a temporary-file program'], [], 2, 'Show all']);
    expect('the start removes nothing', actions(), []);
    await activate(window());

    // Settings.
    const settings = () => find(window(), 'the button Settings',
        widget => widget instanceof Gtk.Button && widget.tooltip_text === 'Settings');
    const switcher = settings().get_ancestor(Adw.HeaderBar).title_widget;
    const right = widget => {
        const [, bounds] = widget.compute_bounds(window());
        return bounds.origin.x + bounds.size.width;
    };
    for (const [width, text] of [[840, false], [900, true]]) {
        window().set_default_size(width, 720);
        await waitFor(`a window ${width} pixels wide`, () => window().get_width() === width);
        await sleep(300);
        expect(`a window ${width} pixels wide shows the text Settings: ${text}`, shows(settings(), 'Settings'), text);
        expect(`the button Settings is after the page titles in a window ${width} pixels wide`,
            right(switcher) <= right(settings()) - settings().get_width(), true);
        expect(`the titles are complete in a window ${width} pixels wide`, ellipsizedTitles(window()), []);
        await shot(`header-${width}`);
    }
    const prefsWindows = `global.get_window_actors().map(actor => actor.meta_window)
        .filter(window => window.get_title() === 'Harava')`;
    const prefsState = () => inShell(`const windows = ${prefsWindows};
        return {count: windows.length, focus: windows.includes(global.display.focus_window)};`);
    const waitForPrefs = async () => {
        for (let i = 0; i < 100 && !(await prefsState()).focus; i++)
            await sleep(200);
        return prefsState();
    };
    const closePrefs = async () => {
        await inShell(`${prefsWindows}.forEach(window => window.delete(global.get_current_time()));`);
        for (let i = 0; i < 50 && (await prefsState()).count > 0; i++)
            await sleep(200);
    };
    settings().emit('clicked');
    expect('Settings opens the preferences window', await waitForPrefs(), {count: 1, focus: true});
    // GNOME Shell 46 opens no second preferences window while one is open.
    await activate(window());
    settings().emit('clicked');
    expect('Settings brings the preferences window to the front', await waitForPrefs(), {count: 1, focus: true});
    await closePrefs();
    // With no menu, GNOME Shell opens the preferences window.
    const setExtension = async state => {
        await inShell(`Main.extensionManager.${state ? 'enable' : 'disable'}Extension('harava@repo.pet')`);
        for (let i = 0; i < 50 && await inShell('return Boolean(Main.panel.statusArea["harava@repo.pet"])') !== state; i++)
            await sleep(200);
    };
    await activate(window());
    await setExtension(false);
    settings().emit('clicked');
    expect('Settings opens the preferences window when the extension is off', await waitForPrefs(),
        {count: 1, focus: true});
    await closePrefs();
    await setExtension(true);
    await activate(window());

    // Suggestions.
    let root = await open('layout', 'suggestions');
    expect('the suggestions show', rowNames(root), ['myapp-cache', 'myapp-* (2)', 'build-scratch',
        'localhost/example-image-with-a-long-name:latest', 'kind cluster example']);
    // In DejaVu Sans, "Remove all…" of a group row is wider than 10 average
    // characters. In the default font of the test, it is narrower.
    const gtkSettings = Gtk.Settings.get_default();
    const defaultFont = gtkSettings.gtk_font_name;
    for (const font of [defaultFont, 'DejaVu Sans 11']) {
        gtkSettings.gtk_font_name = font;
        await sleep(300);
        const places = new Map();
        for (const name of rowNames(root)) {
            const content = row(root, name);
            for (const button of buttons(content)) {
                const text = buttonText(button);
                expect(`the text of ${text} of ${name} is complete with the font ${font}`,
                    button.child.get_layout().is_ellipsized(), false);
                const [, point] = button.compute_point(content, new Graphene.Point({x: 0, y: 0}));
                const column = text.replace(/…$/, '').replace(/ all$/, '');
                const place = [point.x, point.y, button.get_width()].map(Math.round);
                places.set(column, [...places.get(column) ?? [], JSON.stringify(place)]);
            }
        }
        expect(`a button has the same place in each row with the font ${font}`,
            [...places].map(([column, all]) => [column, all.length, new Set(all).size]),
            [['Remove', 4, 1], ['Keep 7d', 5, 1], ['Keep', 5, 1], ['Open', 2, 1]]);
    }
    gtkSettings.gtk_font_name = defaultFont;
    await sleep(300);
    expect('the row of a kind cluster has no removal and shows the command',
        [buttons(row(root, 'kind cluster example')).map(buttonText),
            shows(root, 'kind delete cluster --name example')], [['Keep 7d', 'Keep'], true]);

    root = await open('ok', 'suggestions');
    expect('a suggestion of 1 GB or more is brown', sizeClasses(root, '8.3 GB').includes('harava-size-brown'), true);
    expect('a suggestion below 100 MB has no color',
        sizeClasses(root, '60 MB').some(c => c.startsWith('harava-size-')), false);
    click(row(root, 'myapp-* (2)'), 'Remove all…');
    await waitForDialog();
    expect('remove a group asks', question(), {
        title: 'Remove 2 similar items, 4.4 GB?',
        buttons: ['Cancel', 'Remove these 2', 'Remove now and later'],
    });
    expect('the question shows the members', rowNames(dialog()), ['myapp-data', 'myapp-logs']);
    await answer('Cancel');
    await quiet();
    expect('Cancel runs nothing', actions(), []);

    GLib.file_set_contents(`${SHELL_FAKE}/calls.log`, '');
    click(row(root, 'myapp-* (2)'), 'Remove all…');
    await waitForDialog();
    await answer('Remove these 2');
    await waitForCall(`remove ${MEMBERS} --json --progress`);
    expect('remove a group one time', actions(), [`remove ${MEMBERS} --json --progress`]);
    expect('the result of the removal shows', shows(root, 'Removed 2 items, 4.4 GB.'), true);
    await waitFor('the menu reads the status', () => readFile(`${SHELL_FAKE}/calls.log`).includes('status'));

    await open('ok', 'suggestions');
    click(row(root, 'myapp-* (2)'), 'Remove all…');
    await waitForDialog();
    await answer('Remove now and later');
    await waitForCall(`remove --standing ${GROUP} ${MEMBERS} --json --progress`);
    expect('the result tells the standing rule', shows(root, 'Removed 2 items, 4.4 GB.\n' +
        `The next clean removes old similar items: standing rule ${GROUP}.`), true);

    await open('ok', 'suggestions');
    writeFake('skipped', '1a2b3c4d5e6f7081');
    click(row(root, 'myapp-* (2)'), 'Remove all…');
    await waitForDialog();
    await answer('Remove these 2');
    await waitFor('the result with a skipped item', () => shows(root, 'Removed 1 item, 1.2 GB. Skipped 1. ' +
        'myapp-data: it changed after the plan'));

    await open('ok', 'suggestions');
    click(row(root, 'myapp-* (2)'), 'Keep all');
    await waitForDialog();
    await answer('Keep now and later');
    await waitForCall(`keep --standing ${GROUP}`);

    await open('ok', 'suggestions');
    click(row(root, 'myapp-* (2)'), 'Keep 7d');
    await waitForCall(`keep --days 7 ${MEMBERS}`);

    await open('ok', 'suggestions');
    click(row(root, 'build-scratch'), 'Keep');
    await waitForDialog();
    expect('keep an item with a group decision asks', question().buttons,
        ['Cancel', 'Keep this item', 'Keep now and later']);
    await answer('Keep this item');
    await waitForCall(`keep ${SCRATCH}`);

    await open('ok', 'suggestions');
    click(row(root, 'myapp-cache'), 'Keep');
    await waitForCall(`keep ${VOLUME}`);
    expect('keep an item with no group decision asks nothing', [actions(), dialog()], [[`keep ${VOLUME}`], null]);

    await open('ok', 'suggestions');
    writeFake('busy', '');
    click(row(root, 'myapp-cache'), 'Keep');
    await waitForCall(`keep ${VOLUME}`);
    expect('a refused command shows the reason', shows(root, 'another harava run is active'), true);
    expect('after a refusal, the button works again',
        buttons(row(root, 'myapp-cache')).every(button => button.is_sensitive()), true);

    await open('ok', 'suggestions');
    click(row(root, 'myapp-cache'), 'Keep 7d');
    click(row(root, 'build-scratch'), 'Keep 7d');
    await waitForCall(`keep --days 7 ${SCRATCH}`);
    expect('two clicks run in their order', actions(), [`keep --days 7 ${VOLUME}`, `keep --days 7 ${SCRATCH}`]);

    root = await open('worktree-group', 'suggestions');
    const group = row(root, 'feature-* (2)');
    expect('a group with an item that Harava cannot remove has no removal',
        buttons(group).map(buttonText), ['Keep 7d', 'Keep all', 'Open']);
    expect('it tells why', [shows(group, 'Harava cannot remove 1 of these 2 items.'),
        shows(group, /^feature-b: git -C /)], [true, true]);
    click(group, 'Keep all');
    await waitForDialog();
    await answer('Keep these 2');
    await waitForCall(`keep ${WORKTREES}`);

    root = await open('many', 'suggestions');
    expect('a long list has all rows', current()._pages.get('suggestions').view.list.length, 34);
    click(row(root, 'run-* (120)'), 'Remove all…');
    await waitForDialog();
    expect('the question of a long group', question().title, 'Remove 120 similar items, 120 MB?');
    await answer('Cancel');

    // Errors.
    root = await open('error', 'suggestions');
    expect('an error shows in place of the list', [shows(root, 'Cannot read the list'),
        shows(root, /permission denied \(fake error\)$/)], [true, true]);
    writeFake('scenario', 'ok');
    click(root, 'Try again');
    await waitFor('the list after Try again', () => shows(root, 'myapp-cache'));
    root = await open('no-fields', 'suggestions');
    expect('a status that the window cannot show is an error', shows(root, 'Cannot read the list'), true);
    root = await open('future-version', 'suggestions');
    expect('a newer format asks for an update', shows(root, /Update the extension\.$/), true);

    // Removal list: one section for each class and reason, the largest
    // first.
    const GO = 'Go build cache is larger than its limit · go cache';
    const NAMES = 'Name of a temporary-file program';
    root = await open('dry-run', 'list');
    expect('the sections, the largest first, all closed', [shows(root, 'Selected: 2 items, 18 GB'), sectionNames(root),
        rowNames(root), [GO, NAMES].map(isOpen)], [true, [GO, NAMES], [], [false, false]]);
    expect('a section header has the count and the size',
        [[GO, '17 GB'], [NAMES, '1.0 GB']].map(([title, size]) => [shows(row(root, title), '1 item'),
            shows(row(root, title), size)]),
        [[true, true], [true, true]]);
    expect('the count of a section is at the left of its size',
        rightEdge(find(row(root, GO), 'the count', isLabel('1 item'))) < left(sizeOf(GO)), true);
    expect('the page header has Scan, Show all and Remove selected…',
        buttons(listPage().actions).map(buttonText), ['Scan', 'Show all', REMOVE]);
    expect('the summary tells the selection and the scan, all sections selected', pageSummary(),
        ['Selected: 2 items, 18 GB', FIXTURE_SCAN]);
    const titleLabel = find(row(root, NAMES), 'the title of the section', isLabel(NAMES));
    const arrowImage = arrowButton(NAMES).child.get_first_child();
    expect('the arrow and the title of a section are one button, the arrow first',
        [arrowImage instanceof Gtk.Image, titleLabel.get_ancestor(Gtk.Button) === arrowImage.get_ancestor(Gtk.Button),
            left(arrowImage) < left(titleLabel)], [true, true, true]);
    expect('a section header starts with a check box with no label, which has the title as its name and tooltip',
        [GO, NAMES].map(title => {
            const box = sectionCheck(title);
            return [box.active, box.label, box.child, box.tooltip_text, box.get_accessible_role(),
                rightEdge(box) <= left(arrowButton(title))];
        }), [GO, NAMES].map(title => [true, null, null, title, Gtk.AccessibleRole.CHECKBOX, true]));
    expect('the accessible name of the check box is the title', [GO, NAMES].map(title =>
        sectionCheck(title).accessibleLabel), [GO, NAMES]);
    const headerWidget = row(root, GO).get_first_child();
    sectionCheck(GO).active = false;
    expect('a cleared check box changes the summary and its second line, and the header keeps its widget',
        [pageSummary(), redButton(), row(root, GO).get_first_child() === headerWidget],
        [['Selected: 1 item, 1.0 GB', `Total 2 items, 18 GB. ${FIXTURE_SCAN}`], true, true]);
    sectionCheck(NAMES).active = false;
    expect('with no selection, Remove selected… is not active', [pageSummary(), redButton()],
        [['Selected: 0 items, 0 B', `Total 2 items, 18 GB. ${FIXTURE_SCAN}`], false]);
    sectionCheck(GO).active = true;
    sectionCheck(NAMES).active = true;
    expect('all sections selected again', [pageSummary(), redButton()],
        [['Selected: 2 items, 18 GB', FIXTURE_SCAN], true]);
    arrowButton(NAMES).emit('clicked');
    await waitFor('the rows of the section', () => rowNames(root).length === 1);
    await sleep(300);
    expect('the arrow opens its section, and the rows follow its header',
        [rowNames(root), isOpen(NAMES), isOpen(GO), listView().length, toggleAll()],
        [['/home/user/tmp/tmpk2j4h1x9'], true, false, 3, 'Show all']);
    expect('the rows of an open section start under the title of the section',
        left(find(root, 'the title of the row', isLabel('/home/user/tmp/tmpk2j4h1x9'))), left(titleLabel));
    expect('the size of a section header is in the size column of its rows',
        rightEdge(sizeOf(NAMES)), rightEdge(sizeOf('/home/user/tmp/tmpk2j4h1x9')));
    arrowButton(NAMES).emit('clicked');
    await waitFor('the section closes', () => rowNames(root).length === 0);
    click(root, 'Show all');
    await waitFor('all sections open', () => rowNames(root).length === 2);
    expect('Show all opens all sections and becomes Collapse',
        [rowNames(root), [GO, NAMES].map(isOpen), toggleAll()],
        [['/home/user/.cache/go-build', '/home/user/tmp/tmpk2j4h1x9'], [true, true], 'Collapse']);
    click(root, 'Collapse');
    await waitFor('all sections close', () => rowNames(root).length === 0);
    expect('Collapse closes all sections and becomes Show all', [[GO, NAMES].map(isOpen), toggleAll()],
        [[false, false], 'Show all']);
    arrowButton(GO).emit('clicked');
    arrowButton(NAMES).emit('clicked');
    await waitFor('the two sections open', () => rowNames(root).length === 2);
    expect('with all sections open by their arrows, the button is Collapse', toggleAll(), 'Collapse');
    await current().reload();
    await quiet();
    expect('the open sections stay open when the window reads the list again', rowNames(root),
        ['/home/user/.cache/go-build', '/home/user/tmp/tmpk2j4h1x9']);
    expect('the title of the page', shows(root, 'Removal list'), true);
    expect('a list entry of 10 GB or more is orange', sizeClasses(root, '17 GB').includes('harava-size-orange'), true);
    expect('a list entry of 1 GB or more is brown', sizeClasses(root, '1.0 GB').includes('harava-size-brown'), true);

    // One entry. The plan is new when the command runs.
    expect('the buttons of a list entry', buttons(row(root, '/home/user/tmp/tmpk2j4h1x9')).map(buttonText),
        ['Remove…', 'Keep', 'Open', 'Rule…']);
    expect('a list entry shows its proof', shows(root, 'the name matches tmp followed by 8 characters'), true);
    click(row(root, '/home/user/tmp/tmpk2j4h1x9'), 'Remove…');
    await waitForDialog();
    expect('the removal of one entry asks', question(),
        {title: 'Remove /home/user/tmp/tmpk2j4h1x9, 1.0 GB?', buttons: ['Cancel', 'Remove this item']});
    await answer('Cancel');
    await quiet();
    expect('Cancel removes no entry', actions(), []);
    click(row(root, '/home/user/tmp/tmpk2j4h1x9'), 'Remove…');
    await waitForDialog();
    writeFake('plan_id', 'feedfacecafebeef');
    writeFake('skipped', TEMPORARY);
    await answer('Remove this item');
    await waitForCall(`approve --plan feedfacecafebeef --only ${TEMPORARY} --json --progress`);
    expect('only one command', actions(), [`approve --plan feedfacecafebeef --only ${TEMPORARY} --json --progress`]);
    expect('the result of harava shows',
        shows(root, `Removed 0 items. Skipped 1. tmpk2j4h1x9: it changed after the plan\n${STAYS}`), true);
    expect('the skipped entry stays in the list', rowNames(root).includes('/home/user/tmp/tmpk2j4h1x9'), true);

    // The question of the list.
    await open('dry-run', 'list');
    click(root, REMOVE);
    await waitForDialog();
    expect('the removal of the list asks', question(),
        {title: 'Remove 2 items, 18 GB?', buttons: ['Cancel', 'Remove 2 items, 18 GB']});
    expect('the question tells the scan', shows(dialog(), FIXTURE_SCAN), true);
    expect('the selected sections are text rows: title, count and size', questionRows(),
        [[GO, '1 item', '17 GB'], [NAMES, '1 item', '1.0 GB']]);
    expect('the question has no check box of a section, no arrow and no item',
        [[...widgets(dialog())].filter(widget => widget instanceof Gtk.CheckButton).map(widget => widget.label),
            [...widgets(dialog())].some(widget => widget instanceof Gtk.ToggleButton),
            shows(dialog(), '/home/user/tmp/tmpk2j4h1x9')], [[TURN_ON], false, false]);
    expect('with all sections, the question has no line about the sections that are not selected',
        shows(dialog(), /^Not selected: /), false);
    expect('what happens next', [...widgets(dialog())].filter(isLabel(/^• /)).map(widget => widget.label), [
        '• Harava examines each item again and skips an item that changed.',
        '• The removal is final. There is no trash.',
        '• Suggestions and unselected items stay.',
        '• Automatic removal stays off.',
    ]);
    expect('Cancel has the focus', hasFocus(button(dialog(), 'Cancel')), true);

    await pressKey('Return');
    await waitFor('Enter closes the question', () => !dialog());
    await quiet();
    expect('Enter removes nothing', actions(), []);
    click(root, REMOVE);
    await waitForDialog();
    button(dialog(), /^Remove /).grab_focus();
    for (const key of ['Return', 'KP_Enter', 'ISO_Enter'])
        await pressKey(key);
    await quiet();
    expect('Enter on the button that removes does nothing',
        [actions(), hasFocus(button(dialog(), /^Remove /))], [[], true]);
    await pressKey('Escape');
    await waitFor('Escape closes the question', () => !dialog());
    await quiet();
    expect('Escape removes nothing', actions(), []);
    click(root, REMOVE);
    await waitForDialog();
    await answer('Cancel');
    await quiet();
    expect('Cancel removes nothing', actions(), []);

    click(root, REMOVE);
    await waitForDialog();
    await answer('Remove 2 items, 18 GB');
    await waitForCall(`approve --plan ${PLAN} --json --progress`);
    expect('all sections: one command with no --only', actions(), [`approve --plan ${PLAN} --json --progress`]);
    await waitFor('the result', () => shows(root, 'Removed 2 items, 18 GB.'));
    click(root, 'History');
    await waitFor('the history', () => current()._stack.visible_child_name === 'history');

    await open('dry-run', 'list');
    sectionCheck(GO).active = false;
    click(root, REMOVE);
    await waitForDialog();
    expect('one section not selected: the question has the selection and the line about the other section',
        [question(), questionRows(), shows(dialog(), 'Not selected: 1 group, 1 item, 17 GB. They stay in the list.')],
        [{title: 'Remove 1 item, 1.0 GB?', buttons: ['Cancel', 'Remove 1 item, 1.0 GB']},
            [[NAMES, '1 item', '1.0 GB']], true]);
    await answer('Remove 1 item, 1.0 GB');
    await waitForCall(`approve --plan ${PLAN} --only ${TEMPORARY} --json --progress`);
    expect('one section: one command with --only', actions(), [`approve --plan ${PLAN} --only ${TEMPORARY} --json --progress`]);
    await waitFor('the result', () => shows(root, 'Removed 1 item, 1.0 GB.'));
    // The fake removes nothing, thus the list stays the same.
    expect('the section that is not selected stays not selected after the removal',
        [sectionCheck(GO).active, pageSummary()[0], redButton()], [false, 'Selected: 1 item, 1.0 GB', true]);
    sectionCheck(GO).active = true;

    // A long list.
    root = await open('dry-run', 'list');
    writeList(LONG_LIST);
    await current().reload();
    await quiet();
    click(root, REMOVE);
    await waitForDialog();
    expect('a long list', question(),
        {title: 'Remove 950 items, 108 GB?', buttons: ['Cancel', 'Remove 950 items, 108 GB']});
    expect('one row for each class and reason', questionRows().map(([title]) => title), [
        'Dangling image · container image', 'Cargo build output', GO, NAMES,
        'Unused image that can be pulled again · container image', 'Python virtual environment · build output',
        'Package download cache · build output', 'Has a CACHEDIR.TAG · build output',
    ]);
    const textWidgets = [...widgets(dialog())].filter(widget => widget instanceof Gtk.Label && widget.get_mapped());
    expect('each text of the question is complete',
        textWidgets.filter(widget => widget.get_layout().is_ellipsized()).map(widget => widget.label), []);
    for (const column of [/ items?$/, / [kMG]B$/]) {
        const edges = textWidgets.filter(widget => widget.has_css_class('numeric') && column.test(widget.label))
            .map(widget => widget.compute_bounds(dialog())[1])
            .map(bounds => [bounds.origin.x, bounds.size.width].map(Math.round).join('+'));
        expect(`the column ${column} is aligned`, [edges.length, new Set(edges).size], [8, 1]);
    }
    // The smallest window.
    const [width, height] = [window().get_width(), window().get_height()];
    window().set_default_size(1, 1);
    await waitFor('the smallest window', () => window().get_height() < height);
    await sleep(500);
    for (const text of ['Cancel', /^Remove /]) {
        const [, bounds] = button(dialog(), text).compute_bounds(window());
        expect(`the button ${text} is in the smallest window`,
            bounds.origin.y + bounds.size.height < window().get_height(), true);
    }
    expect('the page titles are complete in the smallest window', ellipsizedTitles(window()), []);
    await shot('question-small');
    window().set_default_size(width, height);
    await answer('Cancel');
    sectionCheck('Dangling image · container image').active = false;
    sectionCheck(NAMES).active = false;
    click(root, REMOVE);
    await waitForDialog();
    expect('the question of a part of a long list', [question().title, shows(dialog(),
        'Not selected: 2 groups, 917 items, 52 GB. They stay in the list.')], ['Remove 33 items, 56 GB?', true]);
    await answer('Remove 33 items, 56 GB');
    const only = LONG_LIST.filter(entry => !['dangling_image', 'temp_name'].includes(entry.reason))
        .map(entry => entry.id);
    await waitFor('the command of the selection', () => actions().length === 1);
    expect('the command has each item of the selected sections', actions()[0].split(' ')
        .filter(word => word !== '--only').sort(), ['approve', '--plan', LONG_PLAN, '--json', '--progress', ...only].sort());
    await quiet();
    sectionCheck('Dangling image · container image').active = true;
    sectionCheck(NAMES).active = true;

    // The result.
    await open('dry-run', 'list');
    writeList(LONG_LIST);
    await current().reload();
    writeFake('skipped', 'd1\nd2');
    writeFake('failed', 't5');
    click(root, REMOVE);
    await waitForDialog();
    await answer('Remove 950 items, 108 GB');
    await waitForCall(`approve --plan ${LONG_PLAN} --json --progress`);
    const result = `Removed 947 items, 105 GB. Skipped 2. Failed 1.\n${STAYS}`;
    await waitFor('the result with skipped items', () => shows(root, result));
    await shot('result');
    await sleep(6000);
    expect('a result with skipped items stays', messages(), [result, 'Show details']);
    click(root, 'Show details');
    await waitFor('the history', () => current()._stack.visible_child_name === 'history');
    await waitFor('the items that the removal did not remove', () => shows(root, 'Not removed'));
    expect('the history tells why each item was not removed',
        ['Failed: fake failure', 'Skipped: it changed after the plan'].map(text => shows(root, text)), [true, true]);
    await shot('not-removed');

    await open('dry-run', 'list');
    const notes = Array.from({length: 12}, (_, i) =>
        `/home/user/src/worktrees/feature-${i}: the branch feature-${i} stays`);
    writeFake('notes', notes.join('\n'));
    click(root, REMOVE);
    await waitForDialog();
    await answer('Remove 2 items, 18 GB');
    const noted = await waitFor('the notes', () => [...widgets(root)].find(isLabel(
        ['Removed 2 items, 18 GB.', ...notes].join('\n'))));
    await sleep(6000);
    const {upper, page_size: pageSize} = noted.get_ancestor(Gtk.ScrolledWindow).vadjustment;
    expect('all notes are there, in a text that scrolls',
        [noted.get_layout().is_ellipsized(), upper >= noted.get_height(), pageSize < upper], [false, true, true]);
    await shot('notes');
    expect('a result with notes stays', messages().length, 2);

    // A list that changed while the question was open.
    await open('dry-run', 'list');
    click(root, REMOVE);
    await waitForDialog();
    writeFake('plan_id', 'feedfacecafebeef');
    await current().reload();
    await answer('Remove 2 items, 18 GB');
    await waitForCall(`approve --plan ${PLAN} --json --progress`);
    expect('a list that a new scan replaced is refused',
        shows(root, /^the pending plan is feedfacecafebeef, not /), true);
    expect('only one command for a refused list', actions(), [`approve --plan ${PLAN} --json --progress`]);

    await open('dry-run', 'list');
    click(root, REMOVE);
    await waitForDialog();
    writeFake('plan_id', 'null');
    await answer('Remove 2 items, 18 GB');
    await waitForCall(`approve --plan ${PLAN} --json --progress`);
    // The window reads the list again after the menu read the status.
    await waitFor('the empty list', () => shows(root, 'The removal list is empty'));
    expect('a list that the timer cleared is refused', [
        shows(root, 'there is no pending plan: harava clean --dry-run makes one'),
        shows(root, 'The removal list is empty'),
    ], [true, true]);

    await open('dry-run', 'list');
    click(root, REMOVE);
    await waitForDialog();
    window().close();
    await waitFor('the close of the window cancels the question', () => !dialog());
    await quiet();
    expect('a cancelled question removes nothing', [actions(), app._current !== null], [[], true]);

    // Start arguments.
    await open('dry-run', 'suggestions');
    current().showPage('dry-run');
    expect('the old name of the page', current()._stack.visible_child_name, 'list');
    await quiet();
    expect('a page opens no question', dialog(), null);
    current().showPage('suggestions');
    current().showPage('remove');
    await quiet();
    expect('remove is a second name of the page list, and opens no question',
        [current()._stack.visible_child_name, dialog(), actions()], ['list', null, []]);
    click(row(root, '/home/user/tmp/tmpk2j4h1x9'), 'Remove…');
    await waitForDialog();
    current().showPage('remove');
    await quiet();
    expect('an open question of one item stays', question().title, 'Remove /home/user/tmp/tmpk2j4h1x9, 1.0 GB?');
    await answer('Cancel');

    // "Remove selected…" reads the list again before the question.
    root = await open('dry-run', 'list');
    click(root, REMOVE);
    click(root, REMOVE);
    await waitForDialog();
    const first = dialog();
    await quiet();
    expect('a second click during the read opens no second question and reads no second list',
        [dialog() === first, calls().filter(line => line === 'pending --json').length], [true, 1]);
    await answer('Cancel');
    await quiet();
    expect('only one question was open', [dialog(), actions()], [null, []]);
    for (const [planId, text] of [
        ['null', 'The removal list is empty'],
        ['missing', /thus the window cannot approve it\. Update Harava\.$/],
    ]) {
        root = await open('dry-run', 'list');
        await dismissAll();
        writeFake('plan_id', planId);
        click(root, REMOVE);
        await quiet();
        expect(`plan_id ${planId} at the click: the page shows the new list, no question opens, and the message ` +
            'tells that the list changed', [shows(root, text), dialog(), messages(), actions()],
        [true, null, [LIST_CHANGED], []]);
    }
    root = await open('dry-run', 'list');
    await dismissAll();
    writeFake('scenario', 'error');
    click(root, REMOVE);
    await quiet();
    expect('a read error at the click shows the error, and no question opens',
        [messages().map(text => /^Cannot read the list\. .*permission denied \(fake error\)$/.test(text)), dialog()],
        [[true], null]);
    await dismissAll();

    // A plan that changed before the click, for example after a scan of the
    // timer: the page shows the new list and opens no question.
    root = await open('dry-run', 'list');
    await dismissAll();
    writeFake('plan_id', 'feedfacecafebeef');
    click(root, REMOVE);
    await quiet();
    expect('a plan that changed before the click opens no question, and the message stays',
        [dialog(), messages(), current()._messages.at(-1).timeout, actions()], [null, [LIST_CHANGED], 0, []]);
    click(root, REMOVE);
    await waitForDialog();
    expect('the second click asks about the new list', question().title, 'Remove 2 items, 18 GB?');
    await answer('Remove 2 items, 18 GB');
    await waitForCall('approve --plan feedfacecafebeef --json --progress');
    await waitFor('the result', () => shows(root, 'Removed 2 items, 18 GB.'));

    // During "Scan", the Scan button shows "Scanning…" and is disabled with a
    // wrapper tooltip, Remove selected… is disabled, and the spinner tooltip
    // shows "Scanning…". After the scan ends, both buttons re-enable with the
    // new list.
    root = await open('dry-run', 'list');
    await dismissAll();
    click(root, 'Scan');
    writeList([...fixture('pending.json').entries, listed('cargo', 300000000, 'build_output', 'cargo_target',
        'Cargo build output', '/home/user/tmp/myapp/target')], '2026-11-26T13:20:00Z');
    await waitFor('Scan shows Scanning…', () => shows(root, 'Scanning…'));
    const scanBtn = button(root, 'Scanning…');
    expect('during Scan, Scan and Remove selected… are disabled with Scanning… tooltips', [
        scanBtn.is_sensitive(),
        scanBtn.get_parent().tooltip_text,
        button(root, REMOVE).is_sensitive(),
        current()._spinner.spinning,
        current()._spinner.tooltip_text,
    ], [false, 'Scanning…', false, true, 'Scanning…']);
    await waitForCall('clean --dry-run');
    await waitFor('the end of the scan', () => shows(root, 'Cargo build output'));
    await quiet();
    expect('after Scan, Scan and Remove selected… re-enable for the new list',
        [button(root, 'Scan').is_sensitive(), button(root, REMOVE).is_sensitive(), actions(), pageSummary()],
        [true, true, ['clean --dry-run'], ['Selected: 3 items, 19 GB', scanAt('2026-11-26T13:20:00Z')]]);

    // A read that gives the list of a new scan.
    root = await open('dry-run', 'list');
    await dismissAll();
    const NEW_SCAN = '2026-11-26T13:05:00Z';
    writeList(fixture('pending.json').entries, NEW_SCAN);
    await current().reload();
    await quiet();
    const newScanText = `A new scan at ${formatClock(NEW_SCAN, new Date())} replaced the list.`;
    expect('a list of a new scan shows a message that stays',
        [messages(), current()._messages.at(-1).timeout, pageSummary()[1]], [[newScanText], 0, scanAt(NEW_SCAN)]);
    await current().reload();
    await quiet();
    expect('a second read of the same scan gives no second message', messages(), [newScanText]);
    // "Scan" of the window has its own message.
    await dismissAll();
    writeList(fixture('pending.json').entries, '2026-11-26T13:10:00Z');
    click(root, 'Scan');
    await waitForCall('clean --dry-run');
    await waitFor('the end of the scan', () => shows(root, 'The scan is done. Nothing was removed.'));
    await quiet();
    expect('Scan of the window shows only its own message',
        [messages(), pageSummary()[1]], [['The scan is done. Nothing was removed.'], scanAt('2026-11-26T13:10:00Z')]);
    await dismissAll();

    // A new list with a section that is not selected: a new section is not
    // selected. With all sections selected, a new section is selected.
    const CARGO = 'Cargo build output';
    const cargoEntry = listed('cargo', 300000000, 'build_output', 'cargo_target', CARGO, '/home/user/tmp/myapp/target');
    root = await open('dry-run', 'list');
    writeList(fixture('pending.json').entries);
    await current().reload();
    await quiet();
    sectionCheck(NAMES).active = false;
    writeList([...fixture('pending.json').entries, cargoEntry]);
    await current().reload();
    await quiet();
    expect('with a section that is not selected, a new section is not selected',
        [GO, NAMES, CARGO].map(title => sectionCheck(title).active), [true, false, false]);
    sectionCheck(NAMES).active = true;
    sectionCheck(CARGO).active = true;
    writeList(fixture('pending.json').entries);
    await current().reload();
    await quiet();
    writeList([...fixture('pending.json').entries, cargoEntry]);
    await current().reload();
    await quiet();
    expect('with all sections selected, a new section is selected',
        [GO, NAMES, CARGO].map(title => sectionCheck(title).active), [true, true, true]);

    // "Keep", then the red button at once: the question waits for the keep,
    // and asks about the list without the kept item.
    root = await open('dry-run', 'list');
    await dismissAll();
    await expandAll();
    writeFake('slow-keep', '2');
    click(row(root, '/home/user/tmp/tmpk2j4h1x9'), 'Keep');
    click(root, REMOVE);
    await waitForDialog();
    GLib.unlink(`${FAKE}/slow-keep`);
    const keptPlan = readFile(`${FAKE}/plan_id`).trim();
    expect('Keep, then the red button: the question is about the list without the kept item',
        [question().title, questionRows(), messages().includes(LIST_CHANGED)],
        ['Remove 1 item, 17 GB?', [[GO, '1 item', '17 GB']], false]);
    await answer('Remove 1 item, 17 GB');
    await waitForCall(`approve --plan ${keptPlan} --json --progress`);
    expect('the approval has the plan ID after the keep', actions(),
        [`keep ${TEMPORARY}`, `approve --plan ${keptPlan} --json --progress`]);

    // Automatic removal: the check box of the question.
    const automatic = () => [...widgets(dialog())].filter(isLabel(/^• /)).at(-1).label;
    const boxState = () => [turnOnBox().active, turnOnBox().is_sensitive(), shows(dialog(), ALL_GROUPS)];
    const STAYS_OFF = '• Automatic removal stays off.';
    const NO_TIMER = '• The mode changes to apply. Harava removes nothing automatically until the timer runs.';
    const removeButtons = () => buttons(root).map(buttonText).filter(text => /^Remove (all|selected)/.test(text));
    root = await open('dry-run', 'list');
    expect('one button removes the list', removeButtons(), [REMOVE]);
    click(root, REMOVE);
    await waitForDialog();
    expect('the box is off and active at the start', boxState(), [false, true, false]);
    expect('with the box off, automatic removal stays off', automatic(), STAYS_OFF);
    turnOnBox().active = true;
    expect('the box changes no title and no button', question(),
        {title: 'Remove 2 items, 18 GB?', buttons: ['Cancel', 'Remove 2 items, 18 GB']});
    expect('with the box on and no timer, harava removes nothing automatically', automatic(), NO_TIMER);
    await sleep(300);
    await shot('question-turn-on');
    turnOnBox().active = false;
    expect('with the box off again, automatic removal stays off', automatic(), STAYS_OFF);
    await answer('Cancel');
    sectionCheck(GO).active = false;
    click(root, REMOVE);
    await waitForDialog();
    expect('with a cleared section, Turn on automatic removal is not active, and the hint shows', boxState(),
        [false, false, true]);
    await sleep(300);
    await shot('question-turn-on-inactive');
    await answer('Cancel');
    sectionCheck(GO).active = true;
    click(root, REMOVE);
    await waitForDialog();
    turnOnBox().active = true;
    await answer('Cancel');
    await quiet();
    expect('Cancel with the box on gives no command, and the mode stays',
        [actions(), JSON.parse(readFile(`${FAKE}/config.json`)).mode], [[], 'dry-run']);
    click(root, REMOVE);
    await waitForDialog();
    expect('the box is off at the start of each question', turnOnBox().active, false);
    turnOnBox().active = true;
    await pressKey('Escape');
    await waitFor('Escape closes the question', () => !dialog());
    await quiet();
    expect('Escape with the box on gives no command, and the mode stays',
        [actions(), JSON.parse(readFile(`${FAKE}/config.json`)).mode], [[], 'dry-run']);
    click(root, REMOVE);
    await waitForDialog();
    await answer('Remove 2 items, 18 GB');
    await waitForCall(`approve --plan ${PLAN} --json --progress`);
    expect('with the box off, the command has no --apply', actions(), [`approve --plan ${PLAN} --json --progress`]);
    await open('dry-run', 'list');
    click(root, REMOVE);
    await waitForDialog();
    turnOnBox().active = true;
    await answer('Remove 2 items, 18 GB');
    await waitForCall(`approve --plan ${PLAN} --apply --json --progress`);
    expect('with the box on, the command has --apply', actions(), [`approve --plan ${PLAN} --apply --json --progress`]);
    expect('the result tells the mode', shows(root, 'Removed 2 items, 18 GB.\nThe mode is now apply.'), true);

    const PAUSED = `• Automatic removal is paused until ${formatClock('2026-11-26T15:00:00Z', new Date())}.`;
    for (const [mode, states, text, scenario = 'dry-run'] of [
        ['dry-run', ['active', 'enabled'], '• Automatic removal stays off.'],
        ['dry-run', ['active', 'enabled'], '• Automatic removal stays off.', 'paused'],
        ['apply', ['active', 'enabled'], PAUSED, 'paused'],
        ['apply', ['active', 'enabled'], '• Automatic removal is paused.', 'paused-forever'],
        ['apply', ['inactive', 'disabled'], '• Automatic removal is off: the timer does not run.', 'paused'],
        ['apply', null, PAUSED, 'paused'],
        ['apply', null, '• The mode is apply: when the timer runs, Harava removes its own list with no question.'],
        ['apply', ['active', 'disabled'],
            '• Automatic removal is on: the timer makes its own list and removes it with no question.'],
        ['apply', ['inactive', 'enabled'],
            '• Automatic removal is on: the timer makes its own list and removes it with no question.'],
        ['apply', ['inactive', 'disabled'], '• Automatic removal is off: the timer does not run.'],
        ['apply', ['inactive', null], '• Automatic removal is off: the timer does not run.'],
    ]) {
        await open(scenario, 'list');
        const config = JSON.parse(readFile(`${FAKE}/config.json`));
        writeFake('config.json', JSON.stringify({...config, mode}));
        await current().reload();
        const stop = states === null ? () => {} : await startSystemd(...states);
        const what = `mode ${mode}, timer ${states ?? 'unknown'}, ${scenario}`;
        expect(`${what}: one button removes the list`, removeButtons(), [REMOVE]);
        click(root, REMOVE);
        await waitForDialog();
        expect(`${what}: the question has the box only in the mode dry-run`, turnOnBox() !== null,
            mode === 'dry-run');
        expect(`${what}: the text of the question`, automatic(), text);
        await answer('Cancel');
        stop();
    }
    for (const [states, text] of [
        [['active', 'enabled'], '• Automatic removal turns on: the timer makes its own list and removes it with no question.'],
        [['inactive', 'disabled'], NO_TIMER],
        [null, NO_TIMER],
    ]) {
        await open('dry-run', 'list');
        const stop = states === null ? () => {} : await startSystemd(...states);
        click(root, REMOVE);
        await waitForDialog();
        turnOnBox().active = true;
        expect(`with the box on, timer ${states ?? 'unknown'}`, automatic(), text);
        await answer('Cancel');
        stop();
    }

    root = await open('dry-run', 'list');
    writeFake('plan_id', 'missing');
    await current().reload();
    expect('a list with no ID has no approval, no Keep and no check box',
        [shows(root, /thus the window cannot approve it\. Update Harava\.$/),
            buttons(root).some(widget => /^(Remove|Keep$)/.test(buttonText(widget))),
            [...widgets(listView().widget)].some(widget => widget instanceof Gtk.CheckButton), pageSummary()[0]],
        [true, false, false, '2 items, 18 GB']);
    // An older harava keeps only suggestions, thus a group row has no Keep
    // either. The empty columns keep the place of the other buttons.
    writeList(SMALL_LIST);
    await current().reload();
    await quiet();
    await expandAll();
    const noIdRows = ['/home/user/tmp/tmpk2j4h1x9', '1100 items in /home/user/tmp'];
    expect('with no ID, an entry row and a group row have only Open and Rule…',
        noIdRows.map(name => buttons(row(root, name)).map(buttonText)), [['Open', 'Rule…'], ['Open', 'Rule…']]);
    expect('with no ID, Rule… has the same place in each row', new Set(noIdRows.map(name =>
        Math.round(button(row(root, name), 'Rule…').compute_point(root, new Graphene.Point({x: 0, y: 0}))[1].x)))
        .size, 1);
    expect('with no ID, the rows of an open section start under the title of the section',
        left(find(root, 'the title of the row', isLabel(noIdRows[0]))),
        left(find(row(root, NAMES), 'the title of the section', isLabel(NAMES))));
    for (const mode of ['dry-run', 'apply']) {
        await open('dry-run', 'list');
        writeFake('plan_id', 'null');
        const config = JSON.parse(readFile(`${FAKE}/config.json`));
        writeFake('config.json', JSON.stringify({...config, mode}));
        await current().reload();
        expect(`mode ${mode}: no list`, [shows(root, 'The removal list is empty'),
            shows(root, 'A scan makes the list. It removes nothing.'),
            shows(root, 'Scan now'),
            buttons(root).some(widget => /^Remove/.test(buttonText(widget)))], [true, true, true, false]);
    }
    await dismissAll();
    await sleep(300);
    await shot('list-empty');
    // "Scan now" on the empty list shows "Scanning…" while running, stays on
    // the empty page when the scan finds nothing, and opens the list when a
    // scan produces items.
    writeFake('calls.log', '');
    click(root, 'Scan now');
    await waitFor('Scan now shows Scanning…', () => shows(root, 'Scanning…'));
    const emptyScanBtn = button(root, 'Scanning…');
    expect('during Scan now, the button is disabled with Scanning… tooltip', [
        emptyScanBtn.is_sensitive(),
        emptyScanBtn.get_parent().tooltip_text,
        current()._spinner.spinning,
        current()._spinner.tooltip_text,
    ], [false, 'Scanning…', true, 'Scanning…']);
    await waitForCall('clean --dry-run');
    await waitFor('Scan now returns to idle on still-empty list', () => shows(root, 'Scan now'));
    await quiet();
    expect('after Scan now with no items, the empty page stays and Scan now re-enables', [
        shows(root, 'The removal list is empty'),
        button(root, 'Scan now').is_sensitive(),
        actions(),
        messages(),
    ], [true, true, ['clean --dry-run'], ['The scan is done. Nothing was removed.']]);
    await dismissAll();
    writeFake('calls.log', '');
    click(root, 'Scan now');
    GLib.unlink(`${FAKE}/plan_id`);
    await waitFor('Scan now shows Scanning… before list appears', () => shows(root, 'Scanning…'));
    await waitForCall('clean --dry-run');
    await waitFor('the list appears after Scan now', () => shows(root, REMOVE));
    await quiet();
    expect('after Scan now finds items, the removal list shows', [
        button(root, 'Scan').is_sensitive(),
        button(root, REMOVE).is_sensitive(),
        actions(),
        messages(),
    ], [true, true, ['clean --dry-run'], ['The scan is done. Nothing was removed.']]);

    // One row for many small items of one directory: 1100 small entries, two
    // large entries in the same directory and the two entries of the
    // fixture.
    const GROUP_TITLE = '1100 items in /home/user/tmp';
    const groupHeader = () => find(row(root, GROUP_TITLE), 'the button of the group title',
        widget => widget instanceof Gtk.Button && /^pan-/.test(widget.child?.get_first_child()?.icon_name ?? ''));
    const SINGLES = ['/home/user/.cache/go-build', '/home/user/tmp/large-0', '/home/user/tmp/large-1',
        '/home/user/tmp/tmpk2j4h1x9'];
    root = await open('dry-run', 'list');
    writeList(SMALL_LIST);
    await current().reload();
    await quiet();
    await expandAll();
    expect('one group row and four single rows in two sections', [listView().length, rowNames(root)],
        [7, [...SINGLES, GROUP_TITLE]]);
    expect('the group row tells what it has', shows(row(root, GROUP_TITLE),
        'temporary · name of a temporary-file program · each smaller than 100\u00a0MB'), true);
    expect('the buttons of a group row', buttons(row(root, GROUP_TITLE)).map(buttonText), ['Remove…', 'Keep',
        'Open', 'Rule…']);
    const buttonPlaces = names => {
        const places = new Map();
        for (const name of names) {
            for (const widget of buttons(row(root, name))) {
                const [, point] = widget.compute_point(root, new Graphene.Point({x: 0, y: 0}));
                const text = buttonText(widget);
                places.set(text, new Set([...places.get(text) ?? [], Math.round(point.x)]));
            }
        }
        return [...places].map(([text, xs]) => [text, xs.size]);
    };
    expect('a button of the list has the same place in each row', buttonPlaces([...SINGLES, GROUP_TITLE]),
        [['Remove…', 1], ['Keep', 1], ['Open', 1], ['Rule…', 1]]);
    // The messages of the earlier checks do not cover the rows.
    await dismissAll();
    const titleLeft = name => left(find(row(root, name), `the title ${name}`, isLabel(name)));
    expect('the arrow of a group starts where the titles of the other rows start, under the title of its section',
        [left(groupHeader().child.get_first_child()), titleLeft(NAMES)], [titleLeft(SINGLES[0]), titleLeft(SINGLES[0])]);
    expect('the title of a group is after its arrow', titleLeft(GROUP_TITLE) > titleLeft(SINGLES[0]), true);
    await shot('list-group-closed');
    groupHeader().emit('clicked');
    await waitFor('the members of the group', () => listView().length === 1107);
    await sleep(300);
    const storeRows = () => Array.from({length: listView().length}, (_, i) => listView()._store.get_item(i).data)
        .map(data => data.section?.title ?? (data.group ? GROUP_TITLE : data.entry.path));
    expect('the arrow shows the members after the group row, the largest first', storeRows().slice(6, 9),
        [GROUP_TITLE, '/home/user/tmp/s1099', '/home/user/tmp/s1098']);
    expect('a member has its own buttons in the same places',
        buttonPlaces([...SINGLES, GROUP_TITLE, '/home/user/tmp/s1099']),
        [['Remove…', 1], ['Keep', 1], ['Open', 1], ['Rule…', 1]]);
    expect('a member starts under the title of its group', titleLeft('/home/user/tmp/s1099'),
        titleLeft(GROUP_TITLE));
    await shot('list-group-open');
    await current().reload();
    await quiet();
    expect('an open group stays open when the window reads the list again', listView().length, 1107);
    groupHeader().emit('clicked');
    await waitFor('the group closes', () => listView().length === 7);

    click(row(root, GROUP_TITLE), 'Remove…');
    await waitForDialog();
    expect('the removal of a group asks', question(),
        {title: 'Remove 1100 items in /home/user/tmp, 28 MB?', buttons: ['Cancel', 'Remove these 1100']});
    await answer('Cancel');
    await quiet();
    expect('Cancel removes no group', actions(), []);
    click(row(root, GROUP_TITLE), 'Remove…');
    await waitForDialog();
    writeFake('skipped', 's0001\ns0002\ns0003\ns0004');
    writeFake('failed', 's0005\ns0006');
    await answer('Remove these 1100');
    await waitFor('the command of the group', () => actions().length === 1);
    const words = actions()[0].split(' ');
    expect('the removal of a group has --only for exactly the members', [words.slice(0, 3), words.slice(-2),
        words.filter(word => word === '--only').length, words.filter((_, i) => words[i - 1] === '--only').sort()],
    [['approve', '--plan', LONG_PLAN], ['--json', '--progress'], 1100, SMALL_IDS]);
    expect('the removal of a group has no large entry', words.some(word => /^large-|^5b4a|^0d9c/.test(word)), false);
    const notRemoved = new Set(['s0001', 's0002', 's0003', 's0004', 's0005', 's0006']);
    const removedBytes = SMALL_LIST.filter(entry => SMALL_IDS.includes(entry.id) && !notRemoved.has(entry.id))
        .reduce((sum, entry) => sum + entry.bytes, 0);
    const groupResult = `Removed 1094 items, ${formatBytes(removedBytes)}. Skipped 4. Failed 2.\n${STAYS}`;
    await waitFor('the result of the group', () => shows(root, groupResult));
    await quiet();
    expect('the rest of the list stays', rowNames(root), [...SINGLES, GROUP_TITLE]);
    click(root, 'Show details');
    await waitFor('the history', () => current()._stack.visible_child_name === 'history');
    await waitFor('the items that the removal of the group did not remove', () => shows(root, 'Not removed'));
    expect('the history tells why each member was not removed',
        ['Failed: fake failure', 'Skipped: it changed after the plan'].map(text => shows(root, text)), [true, true]);

    root = await open('dry-run', 'list');
    writeList(SMALL_LIST.filter(entry => !SMALL_IDS.includes(entry.id) || notRemoved.has(entry.id)));
    await current().reload();
    await quiet();
    expect('fewer than 10 small entries are single rows',
        [listView().length, shows(root, /^\d+ items in /)], [12, false]);

    writeList(SMALL_LIST);
    await current().reload();
    await quiet();
    groupHeader().emit('clicked');
    await waitFor('the members of the group', () => listView().length === 1107);
    await sleep(300);
    click(row(root, '/home/user/tmp/s1099'), 'Remove…');
    await waitForDialog();
    expect('the removal of one member asks', question().title, 'Remove /home/user/tmp/s1099, 31 kB?');
    await answer('Remove this item');
    await waitForCall(`approve --plan ${LONG_PLAN} --only s1099 --json --progress`);
    expect('the removal of one member has one --only', actions(), [`approve --plan ${LONG_PLAN} --only s1099 --json --progress`]);
    groupHeader().emit('clicked');
    await waitFor('the group closes', () => listView().length === 7);

    // The transparent buttons of a section header only give the width of
    // the button columns. A screen reader and the Tab key skip them.
    const transparent = [...widgets(row(root, NAMES))].filter(widget => widget instanceof Gtk.Button &&
        widget.opacity === 0);
    expect('a section header has 4 transparent buttons in a box with the role PRESENTATION',
        [transparent.length, new Set(transparent.map(widget => widget.get_parent().get_accessible_role())).size,
            transparent[0].get_parent().get_accessible_role()], [4, 1, Gtk.AccessibleRole.PRESENTATION]);
    await activate(window());
    arrowButton(NAMES).grab_focus();
    await pressKey('Tab');
    expect('Tab from the arrow of a section goes to the first button of its first row',
        [focusRow(), buttonText(window().get_focus()), window().get_focus().opacity],
        [[SINGLES[1]], 'Remove…', 1]);

    // Space on an arrow opens or closes the rows below it. The keyboard
    // focus stays on the same arrow, so that a second Space closes them
    // again.
    await activate(window());
    for (const [what, title, length] of [['the second section', NAMES, 2 + 4],
        ['a directory group', GROUP_TITLE, 7 + 1100]]) {
        if (title === NAMES) {
            click(root, 'Collapse');
            await waitFor('all sections close', () => listView().length === 2);
        }
        const arrow = arrowButton(title);
        const closedLength = listView().length;
        arrow.grab_focus();
        await pressKey('space');
        await waitFor(`${what} opens`, () => listView().length === length);
        expect(`after Space on the arrow of ${what}, it is open and the same arrow has the keyboard focus`,
            [isOpen(title), window().get_focus() === arrow, arrow.get_mapped()], [true, true, true]);
        await pressKey('space');
        await waitFor(`${what} closes`, () => listView().length === closedLength);
        expect(`a second Space on the arrow of ${what} closes it, and the focus stays on the arrow`,
            [isOpen(title), window().get_focus() === arrow], [false, true]);
        if (title === NAMES) {
            await expandAll();
            await waitFor('all sections open', () => listView().length === 7);
        }
    }

    // Space on the check box of the second section changes only that
    // section. The keyboard focus stays on the same check box.
    const box = sectionCheck(NAMES);
    box.grab_focus();
    await pressKey('space');
    expect('after Space on the check box of the second section, it is clear and the same check box has the focus',
        [sectionCheck(GO).active, box.active, window().get_focus() === box, box.get_mapped(), pageSummary()[0]],
        [true, false, true, true, 'Selected: 1 item, 17 GB']);
    await pressKey('space');
    expect('a second Space selects the second section again, and the focus stays on its check box',
        [sectionCheck(GO).active, box.active, window().get_focus() === box, pageSummary()[0]],
        [true, true, true, 'Selected: 1104 items, 30 GB']);

    // A new read changes an entry of the second section, thus its header
    // is a new widget. The keyboard focus goes to the same control of the
    // new header, not to the first header of the list.
    const SMALLER_LIST = SMALL_LIST.filter(entry => entry.id !== 'large-1');
    for (const [what, control, list] of [
        ['check box', title => sectionCheck(title), SMALLER_LIST],
        ['arrow', title => arrowButton(title), SMALL_LIST],
    ]) {
        const before = control(NAMES);
        before.grab_focus();
        writeList(list);
        await current().reload();
        await quiet();
        expect(`after a new read that changes the second section, the focus is on the ${what} of its new header`,
            [control(NAMES) !== before, window().get_focus() === control(NAMES)], [true, true]);
    }
    await pressKey('space');
    expect('Space then changes the second section, not the first',
        [sectionCheck(GO).active, sectionCheck(NAMES).active, isOpen(GO), isOpen(NAMES)], [true, true, true, false]);
    sectionCheck(NAMES).grab_focus();
    writeList(SMALLER_LIST);
    await current().reload();
    await quiet();
    await pressKey('space');
    expect('Space on the check box after a new read clears the second section, not the first',
        [sectionCheck(GO).active, sectionCheck(NAMES).active, pageSummary()[0]], [true, false, 'Selected: 1 item, 17 GB']);
    sectionCheck(NAMES).active = true;
    writeList(SMALL_LIST);
    await current().reload();
    await quiet();
    await expandAll();

    // The section with the keyboard focus is gone after a new read: no
    // control has the focus, thus Space changes no other section.
    sectionCheck(GO).grab_focus();
    writeList(SMALL_LIST.filter(entry => entry.class !== 'go_cache'));
    await current().reload();
    await quiet();
    expect('after a new read without the section of the focus, no control has the focus', window().get_focus(), null);
    await pressKey('space');
    expect('Space then changes no section', [sectionNames(root), sectionCheck(NAMES).active, pageSummary()[0]],
        [[NAMES], true, 'Selected: 1103 items, 12 GB']);
    writeList(SMALL_LIST);
    await current().reload();
    await quiet();
    await expandAll();

    // From a list row to the rule setting.
    const GO_PATH = '/home/user/.cache/go-build';
    const CARGO_PATH = '/home/user/tmp/myapp/target';
    const STANDING_PATH = '/home/user/tmp/old-run';
    const MERGED_PATH = '/home/user/src/worktrees/feature-x';
    const STALE = 'The list is from the scan before this change.';
    const ruleEditor = () => find(dialog(), 'the editor of the setting',
        widget => widget instanceof Gtk.SpinButton || widget instanceof Gtk.Entry);
    const RULE_LIST = [
        ...fixture('pending.json').entries,
        {
            ...listed('cargo', 300000000, 'build_output', 'cargo_target', 'Cargo build output', CARGO_PATH),
            setting: {key: 'build_output_age_days', root: '~/tmp', kind: 'days', title: 'Build output age limit'},
        },
        {...listed('standing', 200000000, 'temporary', 'standing_remove', 'a standing rule removes it',
            STANDING_PATH), setting: null},
        {...listed('merged', 150000000, 'worktree', 'merged_pull_request', 'the pull request is merged',
            MERGED_PATH), setting: null},
    ];
    // The titles of the sections wrap in a window 900 pixels wide, thus all
    // rows of RULE_LIST show only in a window 1000 pixels high.
    const ruleList = async () => {
        window().set_default_size(900, 1000);
        await waitFor('a window 1000 pixels high', () => window().get_height() === 1000);
        root = await open('dry-run', 'list');
        // The messages of the earlier checks do not cover the questions.
        await dismissAll();
        writeList(RULE_LIST);
        await current().reload();
        await quiet();
        await expandAll();
    };
    await ruleList();
    expect('each row has Rule…', [GO_PATH, CARGO_PATH, STANDING_PATH]
        .map(name => buttons(row(root, name)).map(buttonText)), Array(3).fill(['Remove…', 'Keep', 'Open', 'Rule…']));
    click(row(root, GO_PATH), 'Rule…');
    await waitForDialog();
    expect('Rule… shows the setting with its value in the config', [question(), ruleEditor().text,
        shows(dialog(), 'Go build cache limit'), actions()], [
        {title: `Rule for ${GO_PATH}`, buttons: ['Cancel', 'Save']}, '15G', true, ['config get go_cache_limit'],
    ]);
    await sleep(300);
    await shot('rule-question');
    await answer('Cancel');
    await quiet();
    expect('Cancel saves nothing', actions(), ['config get go_cache_limit']);
    writeFake('calls.log', '');
    click(row(root, GO_PATH), 'Rule…');
    await waitForDialog();
    ruleEditor().text = '20G';
    await answer('Save');
    await waitForCall('config set go_cache_limit 20G');
    expect('Save runs config set', actions(), ['config get go_cache_limit', 'config set go_cache_limit 20G']);
    expect('the message tells the new value and that the list is old',
        shows(root, `Go build cache limit is 20G now. ${STALE}`), true);
    expect('the list does not change', rowNames(root).includes(GO_PATH), true);

    await ruleList();
    writeFake('busy', '');
    click(row(root, GO_PATH), 'Rule…');
    await waitForDialog();
    ruleEditor().text = '25G';
    await answer('Save');
    await waitForCall('config set go_cache_limit 25G');
    await sleep(6000);
    expect('a refused config set shows the reason, and the message stays', messages(),
        ['another harava run is active']);

    await ruleList();
    click(row(root, CARGO_PATH), 'Rule…');
    await waitForDialog();
    expect('a root that uses the default of its policy shows 0', [ruleEditor().value, actions()],
        [0, ['config get roots']]);
    await sleep(300);
    await shot('rule-question-root');
    ruleEditor().value = 5;
    await answer('Save');
    await waitForCall('config set roots.0.build_output_age_days 5');
    expect('a root setting reads the roots at the time of the command', actions(),
        ['config get roots', 'config get roots', 'config set roots.0.build_output_age_days 5']);
    expect('the message of a root setting', shows(root, `Build output age limit of ~/tmp is 5 days now. ${STALE}`),
        true);

    for (const [name, text] of [
        [STANDING_PATH, 'Cancel the rule on the page Exceptions of the settings.'],
        [MERGED_PATH, 'This rule has no limit. Only the policy of the cleaning path decides it. ' +
            'Change the policy on the page Paths of the settings.'],
    ]) {
        await ruleList();
        click(row(root, name), 'Rule…');
        await waitForDialog();
        expect(`${name}: no setting, only Open Settings`, [question().buttons, dialog().body.endsWith(text),
            [...widgets(dialog())].some(widget => widget instanceof Gtk.SpinButton || widget instanceof Gtk.Entry)],
        [['Cancel', 'Open Settings'], true, false]);
        await answer('Cancel');
        await quiet();
        expect(`${name}: Cancel runs nothing`, actions(), []);
    }
    await ruleList();
    click(row(root, STANDING_PATH), 'Rule…');
    await waitForDialog();
    await sleep(300);
    await shot('rule-question-no-setting');
    await answer('Open Settings');
    expect('Open Settings opens the preferences window', await waitForPrefs(), {count: 1, focus: true});
    await closePrefs();
    await activate(window());
    window().set_default_size(900, 720);
    await waitFor('a window 720 pixels high', () => window().get_height() === 720);

    root = await open('dry-run', 'list');
    writeList(SMALL_LIST);
    await current().reload();
    await quiet();
    expect('a group row has Rule…', buttons(row(root, GROUP_TITLE)).map(buttonText),
        ['Remove…', 'Keep', 'Open', 'Rule…']);
    click(row(root, GROUP_TITLE), 'Rule…');
    await waitForDialog();
    expect('Rule… of a group row uses the setting of its members',
        [question().title, ruleEditor().value, actions()],
        [`Rule for ${GROUP_TITLE}`, 1, ['config get age_days.temporary']]);
    ruleEditor().value = 3;
    await answer('Save');
    await waitForCall('config set age_days.temporary 3');
    expect('the message of a group row', shows(root, `Temporary file age limit is 3 days now. ${STALE}`), true);

    // "Keep…" of an image row adds the image to keep_images.
    const IMAGE_NAME = 'registry.fedoraproject.org/fedora:44';
    const DANGLING_ID = 'c0de'.repeat(16);
    const DANGLING_NAME = DANGLING_ID.slice(0, 12);
    const image = (id, name, names, reason) => ({
        ...listed(id, 620000000, 'container_image', reason, 'unused image'),
        name,
        action: {type: 'podman_image_rm', id, names, repo_digests: []},
    });
    // A list from a scan before the rules.
    const writeImageList = async () => {
        writeList([
            ...fixture('pending.json').entries,
            image('f00d'.repeat(16), IMAGE_NAME, [IMAGE_NAME], 'pullable_image'),
            image(DANGLING_ID, DANGLING_NAME, [], 'dangling_image'),
        ]);
        await current().reload();
        await quiet();
        await expandAll();
    };
    const imageList = async () => {
        root = await open('dry-run', 'list');
        await dismissAll();
        await writeImageList();
    };
    const keepSet = values => `config set keep_images ${JSON.stringify(values)}`;
    await imageList();
    expect('only an image row has Keep…', [IMAGE_NAME, DANGLING_NAME, '/home/user/tmp/tmpk2j4h1x9']
        .map(name => buttons(row(root, name)).map(buttonText)),
    [['Remove…', 'Keep…', 'Rule…'], ['Remove…', 'Keep…', 'Rule…'], ['Remove…', 'Keep', 'Open', 'Rule…']]);
    click(row(root, IMAGE_NAME), 'Keep…');
    await waitForDialog();
    expect('Keep… asks, and shows the value', [question(), shows(dialog(), IMAGE_NAME)],
        [{title: `Keep ${IMAGE_NAME}?`, buttons: ['Cancel', 'Keep']}, true]);
    await shot('keep-image-question');
    await answer('Cancel');
    await activate(window());
    click(row(root, IMAGE_NAME), 'Keep…');
    await waitForDialog();
    await pressKey('Escape');
    await waitFor('Escape closes the question', () => !dialog());
    await quiet();
    expect('Cancel and Escape keep nothing', actions(), []);
    click(row(root, IMAGE_NAME), 'Keep…');
    await waitForDialog();
    await answer('Keep');
    await waitForCall(keepSet([IMAGE_NAME]));
    expect('Keep adds the first name to the kept images of the config', actions(),
        ['config get keep_images', keepSet([IMAGE_NAME])]);
    await quiet();
    expect('the message stays until a person closes it', [messages(), current()._messages.map(toast => toast.timeout)],
        [[`Harava keeps ${IMAGE_NAME} now. The removal list does not show it.`], [0]]);
    expect('the window reads the list again', calls().slice(calls().indexOf(keepSet([IMAGE_NAME])))
        .includes('pending --json'), true);
    expect('the list does not show the kept image', rowNames(root).includes(IMAGE_NAME), false);
    writeFake('calls.log', '');
    click(row(root, DANGLING_NAME), 'Keep…');
    await waitForDialog();
    await answer('Keep');
    await waitForCall(keepSet([IMAGE_NAME, DANGLING_ID]));
    expect('a dangling image saves its full ID', actions(), ['config get keep_images',
        keepSet([IMAGE_NAME, DANGLING_ID])]);
    await writeImageList();
    writeFake('calls.log', '');
    click(row(root, IMAGE_NAME), 'Keep…');
    await waitForDialog();
    await answer('Keep');
    await waitForCall(keepSet([IMAGE_NAME, DANGLING_ID]));
    await quiet();
    expect('Keep of a kept image in an old list sets the same list', [actions(), messages()],
        [['config get keep_images', keepSet([IMAGE_NAME, DANGLING_ID])],
            [`Harava keeps ${IMAGE_NAME} already. The removal list does not show it now.`]]);
    expect('the old list loses the kept images', [IMAGE_NAME, DANGLING_NAME]
        .map(name => rowNames(root).includes(name)), [false, false]);

    await imageList();
    writeFake('busy', '');
    click(row(root, IMAGE_NAME), 'Keep…');
    await waitForDialog();
    await answer('Keep');
    await waitForCall(keepSet([IMAGE_NAME]));
    expect('a refused keep shows the reason, and the message stays',
        [messages(), current()._messages.map(toast => toast.timeout)], [['another harava run is active'], [0]]);

    // "Keep" of the rows of the removal list: an entry with a path, a
    // volume with no path, an image and a directory group.
    const ENTRY = '/home/user/tmp/tmpk2j4h1x9';
    const VOLUME_NAME = 'example-volume';
    const KEEP_LIST = [
        ...SMALL_LIST,
        {
            ...listed('vol', 300000000, 'volume', 'empty_anonymous_volume', 'empty anonymous volume'),
            name: VOLUME_NAME,
            action: {type: 'podman_volume_rm', name: VOLUME_NAME, created: ''},
        },
        image('f00d'.repeat(16), IMAGE_NAME, [IMAGE_NAME], 'pullable_image'),
    ].sort((a, b) => b.bytes - a.bytes);
    // The list makes widgets only for the rows on the screen. With all
    // sections open, all rows of KEEP_LIST show in a window 1000 pixels
    // high.
    const KEEP_HEIGHT = 1000;
    const keepList = async () => {
        window().set_default_size(900, KEEP_HEIGHT);
        await waitFor('a window 1000 pixels high', () => window().get_height() === KEEP_HEIGHT);
        root = await open('dry-run', 'list');
        await dismissAll();
        writeList(KEEP_LIST);
        await current().reload();
        await quiet();
        await expandAll();
    };
    const kept = (place, it = 'it') => `Harava keeps ${place}. The removal list does not show ${it}. You can ` +
        `cancel the decision on the page Exceptions of the settings. Then the next scan lists ${it} again.`;
    await keepList();
    expect('the order of the buttons of each row kind', [ENTRY, VOLUME_NAME, IMAGE_NAME, GROUP_TITLE]
        .map(name => buttons(row(root, name)).map(buttonText)), [
        ['Remove…', 'Keep', 'Open', 'Rule…'],
        ['Remove…', 'Keep', 'Rule…'],
        ['Remove…', 'Keep…', 'Rule…'],
        ['Remove…', 'Keep', 'Open', 'Rule…'],
    ]);
    const ROW_KINDS = [ENTRY, VOLUME_NAME, IMAGE_NAME, GROUP_TITLE];
    expect('a button has the same place in each row kind', buttonPlaces(ROW_KINDS),
        [['Remove…', 1], ['Keep', 1], ['Open', 1], ['Rule…', 1], ['Keep…', 1]]);
    expect('Keep… of an image is at the place of Keep', new Set(ROW_KINDS.map(name =>
        Math.round(button(row(root, name), /^Keep/).compute_point(root, new Graphene.Point({x: 0, y: 0}))[1].x)))
        .size, 1);
    expect('the buttons of a row are 32 pixels high', [...new Set(ROW_KINDS
        .flatMap(name => buttons(row(root, name)).filter(widget => buttonText(widget))
            .map(widget => Math.round(widget.compute_bounds(widget)[1].size.height))))], [32]);
    const GROUP_DETAIL = 'temporary · name of a temporary-file program · each smaller than 100\u00a0MB';
    for (const width of [840, 1000]) {
        window().set_default_size(width, KEEP_HEIGHT);
        await waitFor(`a window ${width} pixels wide`, () => window().get_width() === width);
        await sleep(300);
        expect(`the second line of a directory group is complete in a window ${width} pixels wide`,
            find(row(root, GROUP_TITLE), 'the second line of the group', isLabel(GROUP_DETAIL))
                .get_layout().is_ellipsized(), false);
        await shot(`list-keep-${width}`);
    }
    window().set_default_size(900, KEEP_HEIGHT);
    await waitFor('a window 900 pixels wide', () => window().get_width() === 900);

    click(row(root, ENTRY), 'Keep');
    await waitForCall(`keep ${TEMPORARY}`);
    expect('Keep of an entry asks nothing and runs keep with its ID', [actions(), dialog()],
        [[`keep ${TEMPORARY}`], null]);
    expect('the window reads the list again, and the row goes', [calls().slice(calls().indexOf(`keep ${TEMPORARY}`))
        .includes('pending --json'), rowNames(root).includes(ENTRY)], [true, false]);
    expect('the message after Keep stays until a person closes it',
        [messages(), current()._messages.map(toast => toast.timeout)], [[kept(ENTRY)], [0]]);
    await shot('list-keep-message');

    // The keyboard focus after Keep: the row of the button goes, and the
    // header of its section changes.
    await activate(window());
    writeFake('calls.log', '');
    button(row(root, '/home/user/tmp/large-0'), 'Keep').grab_focus();
    await pressKey('space');
    await waitForCall('keep large-0');
    await sleep(300);
    await waitFor('the keyboard focus', () => window().get_focus());
    expect('after Keep in an open section, the keyboard focus is on the row that takes the place of the kept row',
        [rowNames(root).includes('/home/user/tmp/large-0'), focusRow(), buttonText(window().get_focus())],
        [false, ['/home/user/tmp/large-1'], 'Remove…']);
    click(row(root, VOLUME_NAME), 'Keep');
    await waitForCall('keep vol');
    expect('Keep of a volume with no path runs keep with its ID, and its section goes',
        [actions(), rowNames(root).includes(VOLUME_NAME), sectionNames(root).length],
        [['keep large-0', 'keep vol'], false, 3]);

    click(row(root, GROUP_TITLE), 'Keep');
    await waitForDialog();
    expect('Keep of a directory group asks', [question(), dialog().body], [
        {title: `Keep ${GROUP_TITLE}?`, buttons: ['Cancel', 'Keep these 1100']},
        'Harava does not remove these items and does not list them. The page Exceptions of the settings ' +
        'shows them as one decision, and "Cancel" there lists them again at the next scan. New items in ' +
        '/home/user/tmp are not kept.',
    ]);
    await shot('keep-group-question');
    await answer('Cancel');
    await quiet();
    expect('Cancel keeps no group', actions(), ['keep large-0', 'keep vol']);
    writeFake('calls.log', '');
    click(row(root, GROUP_TITLE), 'Keep');
    await waitForDialog();
    await answer('Keep these 1100');
    await waitFor('the command of the group', () => actions().length === 1);
    await quiet();
    const groupKeep = actions()[0];
    const prefix = `keep --group ${GROUP_TITLE} `;
    expect('Keep of a directory group runs keep --group with its name and exactly its members',
        [groupKeep.startsWith(prefix), groupKeep.slice(prefix.length).split(' ').sort()], [true, SMALL_IDS]);
    expect('the group row goes, and the message stays', [rowNames(root).includes(GROUP_TITLE), messages(),
        current()._messages.map(toast => toast.timeout)], [false, [kept(GROUP_TITLE, 'them')], [0]]);
    // The question took the focus. The group was the last row of its
    // section, thus the focus goes to the header of the next section.
    await waitFor('the keyboard focus', () => window().get_focus());
    expect('after Keep of a group, the keyboard focus is on the row that takes its place',
        window().get_focus() === arrowButton('Unused image · container image'), true);

    await keepList();
    writeFake('busy', '');
    click(row(root, ENTRY), 'Keep');
    await waitForCall(`keep ${TEMPORARY}`);
    expect('a refused Keep shows the reason, the message stays, and the row stays',
        [messages(), current()._messages.map(toast => toast.timeout), rowNames(root).includes(ENTRY)],
        [['another harava run is active'], [0], true]);
    window().set_default_size(900, 720);
    await waitFor('a window 720 pixels high', () => window().get_height() === 720);

    // Keep of the only row of a section, between two open sections: the
    // header of the section goes too, and the focus goes to the header of
    // the next section.
    const VOLUME_SECTION = 'Empty anonymous volume';
    root = await open('dry-run', 'list');
    await dismissAll();
    writeList([...fixture('pending.json').entries, KEEP_LIST.find(entry => entry.id === 'vol')]);
    await current().reload();
    await quiet();
    await expandAll();
    expect('three open sections', [sectionNames(root), rowNames(root)], [[GO, NAMES, VOLUME_SECTION],
        ['/home/user/.cache/go-build', ENTRY, VOLUME_NAME]]);
    await activate(window());
    button(row(root, ENTRY), 'Keep').grab_focus();
    await pressKey('space');
    await waitForCall(`keep ${TEMPORARY}`);
    await sleep(500);
    expect('after Keep of the only row of a section, its header goes, and the focus is on the header of the next ' +
        'section', [sectionNames(root), window().get_focus() === arrowButton(VOLUME_SECTION)],
    [[GO, VOLUME_SECTION], true]);

    // The sections of a long list: all closed, and one open section, in a
    // window 900 and 840 pixels wide.
    root = await open('dry-run', 'list');
    await dismissAll();
    writeList([...LONG_LIST, ...['large-0', 'large-1'].map(id => listed(id, 5700000000, 'temporary', 'temp_name',
        'name of a temporary-file program', `/home/user/tmp/${id}`))].sort((a, b) => b.bytes - a.bytes));
    await current().reload();
    await quiet();
    await expandAll();
    click(root, 'Collapse');
    await waitFor('all sections close', () => listView().length === 8);
    await sleep(300);
    const cutSectionTexts = () => [...widgets(root)].filter(widget => widget instanceof Gtk.Label &&
        widget.get_mapped() && inSection(widget) && widget.get_layout().is_ellipsized()).map(widget => widget.label);
    for (const width of [900, 840]) {
        window().set_default_size(width, 720);
        await waitFor(`a window ${width} pixels wide`, () => window().get_width() === width);
        await sleep(300);
        expect(`the texts of the closed sections are complete in a window ${width} pixels wide`,
            cutSectionTexts(), []);
        await shot(`list-sections-closed-${width}`);
        arrowButton(NAMES).emit('clicked');
        await waitFor('the section opens', () => listView().length === 8 + 3);
        await sleep(300);
        expect(`the texts of the sections are complete with an open section, ${width} pixels wide`,
            cutSectionTexts(), []);
        await shot(`list-sections-open-${width}`);
        arrowButton(NAMES).emit('clicked');
        await waitFor('the section closes', () => listView().length === 8);
        sectionCheck('Cargo build output').active = false;
        await sleep(300);
        expect(`the summary of a part of the list is complete, ${width} pixels wide`,
            [pageSummary(), [listPage()._summary, listPage()._detail].some(widget =>
                widget.get_layout().is_ellipsized())],
            [['Selected: 931 items, 86 GB', `Total 952 items, 120 GB. ${FIXTURE_SCAN}`], false]);
        await shot(`list-not-selected-${width}`);
        click(root, REMOVE);
        await waitForDialog();
        await sleep(300);
        expect(`the question of a part of the list, ${width} pixels wide`, [question().title,
            shows(dialog(), 'Not selected: 1 group, 21 items, 34 GB. They stay in the list.')],
        ['Remove 931 items, 86 GB?', true]);
        await shot(`list-question-${width}`);
        await answer('Cancel');
        sectionCheck('Cargo build output').active = true;
    }
    window().set_default_size(900, 720);
    await waitFor('a window 900 pixels wide', () => window().get_width() === 900);

    // Scan.
    root = await open('dry-run', 'list');
    click(root, 'Scan');
    await waitForCall('clean --dry-run');
    expect('Scan runs clean only with --dry-run', calls().filter(line => /^clean/.test(line)),
        ['clean --dry-run']);
    await waitFor('the end of the scan', () => shows(root, 'The scan is done. Nothing was removed.'));
    await quiet();
    writeFake('busy', '');
    click(root, 'Scan');
    await waitFor('the refused scan', () => shows(root, 'another harava run is active'));

    // Where is the rest?
    root = await open('ok', 'usage');
    expect('the usage size of 10 GB or more is orange', sizeClasses(root, '98 GB').includes('harava-size-orange'), true);
    expect('the usage shows', rowNames(root), ['Podman volumes', 'Podman images', '/home/user/.cache',
        '/home/user/.cache/example-tool']);
    expect('podman has no buttons', buttons(row(root, 'Podman volumes')).length, 0);
    const usageSizeEnd = name => {
        const size = [...widgets(row(root, name))]
            .find(widget => widget instanceof Gtk.Label && widget.has_css_class('harava-size'));
        const [, bounds] = size.compute_bounds(root);
        return Math.round(bounds.origin.x + bounds.size.width);
    };
    expect('the size of a podman row is in the size column of the directory rows',
        usageSizeEnd('Podman volumes'), usageSizeEnd('/home/user/.cache'));
    click(row(root, '/home/user/.cache'), 'Add…');
    await waitForDialog();
    expect('a new path asks', question().title, 'Add /home/user/.cache as a cleaning path?');
    await answer('Add');
    await waitForCall('root add --policy suggest-only -- /home/user/.cache');

    // History.
    root = await open('ok', 'history');
    expect('the history', [shows(root, 'The newest 6 removals'), shows(root, '/home/user/tmp/myapp-target')],
        [true, true]);
    expect('a size below 1 GB is yellow', sizeClasses(root, '420 MB').includes('harava-size-yellow'), true);
    expect('a size from 1 GB is brown', sizeClasses(root, '2.9 GB').includes('harava-size-brown'), true);
    expect('a size below 100 MB has no color', sizeClasses(root, '52 MB').some(c => c.startsWith('harava-size-')), false);
    expect('a size below 100 MB is bold', sizeClasses(root, '52 MB').includes('harava-size'), true);

    // Each list with one size of each color, in the light and in the dark
    // style: a person compares all colors in one screenshot.
    const colorSizes = [17e9, 2.4e9, 420e6, 52e6];
    const styleManager = Adw.StyleManager.get_default();
    for (const page of ['suggestions', 'list', 'usage', 'history']) {
        root = await open('colors', page);
        writeList(colorSizes.map((bytes, i) => listed(`color${i}`, bytes, 'temporary', 'temp_name',
            'name of a temporary-file program', `/home/user/tmp/color${i}`)));
        writeFake('history.json', JSON.stringify({
            version: 1,
            entries: colorSizes.map((bytes, i) => ({
                time: `2026-11-24T1${i}:00:00Z`, name: `color${i}`, path: `/home/user/tmp/color${i}`,
                class: 'temporary', rule: 'temp_name', bytes, trigger: 'auto', dry_run: false,
            })),
        }));
        await current().reload();
        await quiet();
        if (page === 'list')
            await expandAll();
        expect(`${page}: one size of each color`,
            ['17 GB', '2.4 GB', '420 MB', '52 MB'].map(text => sizeClasses(root, text).find(c => c.startsWith('harava-size-')) ?? null),
            ['harava-size-orange', 'harava-size-brown', 'harava-size-yellow', null]);
        for (const [style, scheme] of [['light', Adw.ColorScheme.FORCE_LIGHT], ['dark', Adw.ColorScheme.FORCE_DARK]]) {
            styleManager.color_scheme = scheme;
            await sleep(300);
            await shot(`colors-${page}-${style}`);
        }
    }
    styleManager.color_scheme = Adw.ColorScheme.DEFAULT;

    // The test driver owns org.freedesktop.FileManager1 on the sandbox bus
    // and records the calls.
    const fileManagerCalls = () => inShell('return ext.fileManagerCalls');
    const before = (await fileManagerCalls()).length;
    root = await open('ok', 'suggestions');
    click(row(root, 'build-scratch'), 'Open');
    click(row(root, 'myapp-* (2)'), 'Open');
    root = await open('ok', 'usage');
    click(row(root, '/home/user/.cache/example-tool'), 'Open');
    await sleep(500);
    expect('Open shows an item or a directory', (await fileManagerCalls()).slice(before), [
        ['ShowItems', 'file:///home/user/tmp/build-scratch'],
        ['ShowFolders', 'file:///home/user/tmp'],
        ['ShowFolders', 'file:///home/user/.cache/example-tool'],
    ]);

    // A page name that the window does not know shows the first page.
    current().showPage('no-such-page');
    expect('an unknown page', current()._stack.visible_child_name, 'suggestions');

    // Live removal progress, busy button state, disabled list controls, and
    // Stop on Removal list + Suggestions.
    const PROG_LIST = [
        listed('p1', 2e9, 'temporary', 'temp_name', 'name of a temporary-file program', '/home/user/tmp/tmp11111111'),
        listed('p2', 3e9, 'temporary', 'temp_name', 'name of a temporary-file program', '/home/user/tmp/tmp22222222'),
        listed('p3', 4e9, 'temporary', 'temp_name', 'name of a temporary-file program', '/home/user/tmp/tmp33333333'),
        listed('p4', 5e9, 'build_output', 'cargo_target', 'Cargo build output', '/home/user/src/app/target'),
    ];
    root = await open('dry-run', 'list');
    await dismissAll();
    writeList(PROG_LIST);
    await current().reload();
    await quiet();
    await expandAll();
    writeFake('slow-approve', '1.2');
    click(root, REMOVE);
    await waitForDialog();
    await answer('Remove 4 items, 14 GB');

    // Wait for item 2 to be active so we see live progress (1 item completed,
    // item 2 running -> "Stop (2 / 4)" and freed bytes in tooltip).
    await waitFor('live progress reaches item 2 of 4', () =>
        /^Removing 2 of 4 items: /.test(current()._spinner.tooltip_text ?? ''), 8000);
    const stopListBtn = button(root, /^Stop \(2 \/ 4\)$/);
    expect('bulk removal switches Remove selected… to neutral clickable Stop (X / Y)', [
        stopListBtn.has_css_class('destructive-action'),
        stopListBtn.is_sensitive(),
        stopListBtn.get_parent().tooltip_text?.endsWith('Click to stop.'),
        current()._spinner.spinning,
        /^Removing 2 of 4 items: name-p2 \(2\.0 GB freed\)$/.test(current()._spinner.tooltip_text),
        current()._stopButton.visible,
        current()._stopButton.is_sensitive(),
    ], [false, true, true, true, true, true, true]);
    const listRowButtons = buttons(row(root, '/home/user/tmp/tmp11111111'));
    const sectionArrow = [...widgets(row(root, NAMES))]
        .find(widget => widget instanceof Gtk.Button && widget.opacity > 0 && widget.has_css_class('flat'));
    expect('during bulk removal, Scan, section check boxes, and row buttons are disabled while section arrows stay active', [
        button(root, 'Scan').is_sensitive(),
        sectionCheck(NAMES).is_sensitive(),
        listRowButtons.every(btn => !btn.is_sensitive()),
        sectionArrow?.is_sensitive(),
    ], [false, false, true, true]);

    // Verify layout at 900 px and 840 px width during active removal.
    window().set_default_size(900, 720);
    await sleep(250);
    expect('no clipped header titles at 900 px during removal', ellipsizedTitles(root), []);
    await shot('removal-progress-900');
    window().set_default_size(840, 720);
    await sleep(250);
    expect('no clipped header titles at 840 px during removal', ellipsizedTitles(root), []);
    await shot('removal-progress-840');
    window().set_default_size(900, 720);

    // Click the in-place Stop button on Removal list.
    const activeStopBtn = button(root, /^Stop \(\d+ \/ 4\)$/);
    activeStopBtn.emit('clicked');
    await waitFor('Stop transitions to disabled Stopping…', () => shows(root, 'Stopping…'));
    const stoppingBtn = button(root, 'Stopping…');
    expect('after clicking Stop, both stop buttons disable and show Stopping…', [
        stoppingBtn.is_sensitive(),
        /^Stopping after \d+ of 4 items…$/.test(stoppingBtn.get_parent().tooltip_text ?? ''),
        current()._stopButton.is_sensitive(),
        /^Stopping after \d+ of 4 items…$/.test(current()._spinner.tooltip_text ?? ''),
    ], [false, true, false, true]);

    await waitFor('stopped toast after list Stop', () =>
        messages().some(text => /^Stopped\. Removed \d+ items?/.test(text)), 8000);
    await quiet();
    GLib.unlink(`${FAKE}/slow-approve`);
    expect('after Stop, list reloads remaining items, controls re-enable, and header stop hides', [
        current()._messages.at(-1).timeout,
        button(root, REMOVE).has_css_class('destructive-action'),
        button(root, REMOVE).is_sensitive(),
        button(root, 'Scan').is_sensitive(),
        sectionCheck(NAMES).is_sensitive(),
        current()._stopButton.visible,
        JSON.parse(readFile(`${FAKE}/pending.json`)).entries.length < 4,
    ], [0, true, true, true, true, false, true]);

    // A later command works in the same window after Stop.
    await dismissAll();
    const stayingRow = rowNames(root).find(name => name.startsWith('/home/user/'));
    click(row(root, stayingRow), 'Keep');
    await waitFor('Keep succeeds after Stop', () => shows(root, /^Harava keeps /));
    await quiet();

    // Header bar Stop icon button stops a Suggestions removal.
    root = await open('ok', 'suggestions');
    await dismissAll();
    writeFake('slow', '30');
    click(row(root, 'myapp-cache'), 'Remove…');
    await waitForDialog();
    await answer('Remove this item');
    await waitFor('Suggestions removal shows live progress and header Stop icon', () =>
        current()._stopButton.visible && current()._stopButton.is_sensitive() &&
        current()._spinner.tooltip_text === 'Removing 1 of 1 item: myapp-cache', 8000);
    current()._stopButton.emit('clicked');
    expect('header Stop disables while stopping Suggestions removal', current()._stopButton.is_sensitive(), false);
    await waitFor('Suggestions Stop shows stopped toast', () =>
        messages().some(text => /^Stopped\. Removed 0 items\./.test(text)), 8000);
    await quiet();
    GLib.unlink(`${FAKE}/slow`);
    expect('after Suggestions Stop, header Stop hides and next command works', [
        current()._stopButton.visible,
        current()._spinner.spinning,
    ], [false, false]);
    click(row(root, 'build-scratch'), 'Keep 7d');
    await waitFor('Keep 7d works after Suggestions Stop', () => shows(root, 'Harava keeps build-scratch for 7 days.'));
    await quiet();
    // Reset output.log before the final close-during-removal check.
    GLib.unlink(`${FAKE}/output.log`);

    // The window closes while a removal runs: the removal runs to its end.
    root = await open('ok', 'suggestions');
    writeFake('slow', '');
    click(row(root, 'myapp-cache'), 'Remove…');
    await waitForDialog();
    await answer('Remove this item');
    await waitFor('the removal starts', () => actions().includes(`remove ${VOLUME} --json --progress`));
    expect('the spinner shows during the removal', current()._spinner.spinning, true);
    window().close();
    await sleep(200);
    expect('the window is closed', app._current, null);
}

// "Quit" of the menu during a removal of the window.
async function runQuitChecks(app) {
    const window = () => app._current.window;
    const removing = () => app.get_action_state('removing').unpack();
    const extensionActive = () => inShell('return Boolean(Main.panel.statusArea["harava@repo.pet"])');
    const dialogCode = 'Main.layoutManager.modalDialogGroup.get_children().find(dialog => dialog.visible)';
    const question = () => inShell(`const dialog = ${dialogCode};
        if (!dialog)
            return null;
        const [content] = dialog.contentLayout.get_children();
        return [content.title, content.description, ...dialog.buttonLayout.get_children().map(button => button.label)];`);
    const quit = async () => {
        await inShell('Main.panel.statusArea["harava@repo.pet"]._quit();');
        for (let i = 0; i < 50 && await question() === null; i++)
            await sleep(100);
        await sleep(500);
        return question();
    };
    const questionCloses = async () => {
        for (let i = 0; i < 50 && await question() !== null; i++)
            await sleep(100);
    };

    await activate(window());
    expect('no removal runs', removing(), false);
    writeFake('slow', '60');
    writeFake('slow-keep', '8');
    const root = window();
    await waitFor('the suggestions', () => shows(root, 'myapp-cache'));
    click(row(root, 'myapp-cache'), 'Keep');
    await waitFor('the keep starts', () => calls().includes(`keep ${VOLUME}`));
    click(row(root, 'myapp-cache'), 'Remove…');
    await waitFor('the question', () => root.visible_dialog && buttons(root.visible_dialog).length > 0);
    await sleep(300);
    click(root.visible_dialog, 'Remove this item');
    await waitFor('the removal counts', () => removing());
    expect('a removal that waits for an earlier command counts', calls().includes(`remove ${VOLUME} --json --progress`), false);
    await waitFor('the removal starts', () => calls().includes(`remove ${VOLUME} --json --progress`), 15000);
    expect('a removal runs', removing(), true);

    expect('Quit asks during a removal', await quit(), ['Stop the removal?',
        'The Harava window removes files now. Quit stops the removal in the middle. An item can stay ' +
        'partly removed, and the history can miss items that the removal removed.', 'Cancel', 'Quit']);
    await inShell(`ext.screenshot('quit-question', [0, 0, global.stage.width, global.stage.height]);`);
    await sleep(500);
    await pressKey('Escape');
    await questionCloses();
    await sleep(500);
    expect('Cancel keeps the window, the removal and the extension',
        [await question(), app._current !== null, removing(), await extensionActive(), readFile(`${FAKE}/output.log`)],
        [null, true, true, true, '']);

    expect('Quit asks again', (await quit())?.at(-1), 'Quit');
    await clickInShell(`${dialogCode}.buttonLayout.get_children().find(button => button.label === 'Quit')`);
    await waitFor('the window closes', () => app._current === null);
    for (let i = 0; i < 50 && await extensionActive(); i++)
        await sleep(100);
    expect('Quit disables the extension', await extensionActive(), false);
    await inShell('Main.extensionManager.enableExtension("harava@repo.pet")');
}

Adw.init();
const app = new HaravaApplication();
const finished = app.runAsync(['window-check', QUIT ? 'suggestions' : 'remove']);
try {
    await waitFor('the window', () => app._current);
    await (QUIT ? runQuitChecks(app) : runChecks(app));
} catch (error) {
    failures++;
    print(`FAIL ${error.message}\n${error.stack}`);
    app._current?.window.visible_dialog?.force_close();
    app._current?.window.close();
}
await finished;
if (QUIT) {
    expect('Quit stops the removal with SIGTERM, and the application ends', readFile(`${FAKE}/output.log`),
        'remove: terminated\n');
} else {
    expect('the application waits for the end of the removal', readFile(`${FAKE}/output.log`),
        'remove: output written\n');
}
print(failures === 0 ? 'window check: all passed' : `window check: ${failures} failed`);
System.exit(failures === 0 ? 0 : 1);
