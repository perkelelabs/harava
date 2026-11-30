// The tests of the harava extension in the headless test shell. The driver
// (extension.js) runs them. A test clicks with the virtual pointer, as a
// person does, and checks the calls in the log of the fake harava
// (../fake-harava), the widgets and the messages of the menu. Before each
// click, a stage pick makes sure that the point is on the widget.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';

import {ensureActorVisibleInScrollView} from 'resource:///org/gnome/shell/misc/animationUtils.js';
import {ExtensionState} from 'resource:///org/gnome/shell/misc/extensionUtils.js';
import * as Dialog from 'resource:///org/gnome/shell/ui/dialog.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as ModalDialog from 'resource:///org/gnome/shell/ui/modalDialog.js';

const UUID = 'harava@repo.pet';
const FAKE = GLib.getenv('HARAVA_FAKE_STATE');
const TEST_DIR = GLib.getenv('HARAVA_TEST_DIR');
const HARAVA = `${TEST_DIR}/bin/harava`;
const EXTENSIONS_DIR = `${TEST_DIR}/data/gnome-shell/extensions`;

// IDs in fixtures/status.json and fixtures/pending.json.
const VOLUME = '6f1c2a9e0b7d4e35';
const GROUP = '3240e10a2d591cd1';
const MEMBERS = '1a2b3c4d5e6f7081 9e8d7c6b5a4f3021';
const SCRATCH = '4d3c2b1a09f8e7d6';
const PLAN = '5e2f8c1a9b7d4630';
// The members of the group in fixtures/scenarios/worktree-group.jq.
const WORKTREES = '0a1b2c3d4e5f6071 1b2c3d4e5f607182';

// Helpers for time.

function sleep(ms) {
    return new Promise(resolve => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
        resolve();
        return GLib.SOURCE_REMOVE;
    }));
}

async function waitFor(what, condition, timeout = 5000, interval = 50) {
    const end = Date.now() + timeout;
    for (;;) {
        const value = condition();
        if (value)
            return value;
        if (Date.now() > end)
            throw new Error(`timeout: ${what}`);
        await sleep(interval);
    }
}

// The fake harava.

function readFile(path) {
    try {
        return new TextDecoder().decode(GLib.file_get_contents(path)[1]);
    } catch {
        return '';
    }
}

function writeFile(path, text) {
    GLib.file_set_contents(path, text);
}

function calls() {
    return readFile(`${FAKE}/calls.log`).split('\n').filter(line => line);
}

// The calls that are not `status`.
function actions() {
    return calls().filter(line => line !== 'status');
}

function resetFake(scenario) {
    for (const name of ['plan_id', 'busy', 'config.json', 'output.log'])
        GLib.unlink(`${FAKE}/${name}`);
    writeFile(`${FAKE}/scenario`, scenario);
}

function setScenario(scenario) {
    writeFile(`${FAKE}/scenario`, scenario);
}

function setMode(mode) {
    const config = JSON.parse(readFile(`${FAKE}/config.json`));
    writeFile(`${FAKE}/config.json`, JSON.stringify({...config, mode}));
}

function ind() {
    return Main.panel.statusArea[UUID] ?? null;
}

// Waits until no status read runs and the log of the fake has no new line
// for 250 ms.
async function quiet() {
    let count = -1;
    await waitFor('no more harava calls', () => {
        const now = calls().length;
        const stable = now === count && (ind()?._refreshing ?? null) === null;
        count = now;
        return stable;
    }, 10000, 250);
}

async function waitForCall(line) {
    await waitFor(`the call "harava ${line}"`, () => calls().includes(line));
    await quiet();
}

// Helpers for widgets.

function* descendants(actor) {
    for (const child of actor.get_children()) {
        yield child;
        yield* descendants(child);
    }
}

function matches(text, pattern) {
    if (typeof text !== 'string')
        return false;
    return typeof pattern === 'string' ? text === pattern : pattern.test(text);
}

function describe(actor) {
    if (!actor)
        return 'nothing';
    const styleClass = actor.style_class ? `.${actor.style_class.split(' ').join('.')}` : '';
    return `${actor.constructor.name}${styleClass}`;
}

function find(root, what, predicate) {
    for (const actor of descendants(root)) {
        if (actor.is_mapped() && predicate(actor))
            return actor;
    }
    throw new Error(`not shown: ${what}`);
}

function isShown(root, predicate) {
    return [...descendants(root)].some(actor => actor.is_mapped() && predicate(actor));
}

function isLabel(pattern) {
    return actor => actor instanceof St.Label && matches(actor.text, pattern);
}

function isButton(pattern) {
    return actor => actor instanceof St.Button && (
        matches(actor.label, pattern) ||
        matches(actor.accessible_name, pattern) ||
        [...descendants(actor)].some(isLabel(pattern)));
}

function findLabel(root, pattern) {
    return find(root, `the text ${pattern}`, isLabel(pattern));
}

function findButton(root, pattern) {
    return find(root, `the button ${pattern}`, isButton(pattern));
}

function ancestor(actor, predicate) {
    for (let parent = actor; parent; parent = parent.get_parent()) {
        if (predicate(parent))
            return parent;
    }
    throw new Error(`no ancestor of ${describe(actor)}`);
}

// The row of a suggestion or a usage entry, from its name.
function row(root, name) {
    return ancestor(findLabel(root, name), actor =>
        actor.has_style_class_name?.('harava-suggestion') || actor.has_style_class_name?.('harava-usage'));
}

function panelLabel() {
    return find(ind(), 'the top bar text', actor =>
        actor instanceof St.Label && actor.has_style_class_name('harava-panel-label'));
}

function levelClasses(actor) {
    return ['harava-warning', 'harava-critical'].filter(name => actor.has_style_class_name(name));
}

// A click with the virtual pointer in the middle of the widget.
async function click(driver, actor, what) {
    for (let parent = actor.get_parent(); parent; parent = parent.get_parent()) {
        if (parent instanceof St.ScrollView) {
            ensureActorVisibleInScrollView(parent, actor);
            await sleep(300);
            break;
        }
    }
    const [x, y] = actor.get_transformed_position();
    const [width, height] = actor.get_transformed_size();
    const px = Math.round(x + width / 2);
    const py = Math.round(y + height / 2);
    const target = global.stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, px, py);
    if (target !== actor && !actor.contains(target))
        throw new Error(`${what}: the point ${px},${py} is on ${describe(target)}, not on ${describe(actor)}`);
    driver.pointer.notify_absolute_motion(GLib.get_monotonic_time(), px, py);
    await sleep(40);
    driver.pointer.notify_button(GLib.get_monotonic_time(), Clutter.BUTTON_PRIMARY,
        Clutter.ButtonState.PRESSED);
    await sleep(40);
    driver.pointer.notify_button(GLib.get_monotonic_time(), Clutter.BUTTON_PRIMARY,
        Clutter.ButtonState.RELEASED);
    await sleep(250);
}

// A click on a text: on the reactive widget that holds it.
async function clickText(driver, root, pattern) {
    const actor = ancestor(findLabel(root, pattern), parent => parent.reactive);
    await click(driver, actor, `the text ${pattern}`);
}

async function clickButton(driver, root, pattern) {
    await click(driver, findButton(root, pattern), `the button ${pattern}`);
}

async function openMenu(driver) {
    const indicator = ind();
    if (!indicator.menu.isOpen)
        await click(driver, indicator, 'the top bar button');
    await waitFor('the menu opens', () => indicator.menu.isOpen);
    await quiet();
    return indicator.menu.box;
}

async function openSubmenu(driver, pattern) {
    const box = await openMenu(driver);
    const item = ancestor(findLabel(box, pattern), parent => parent.reactive);
    if (!item.menu.isOpen) {
        await click(driver, item, `the submenu ${pattern}`);
        await waitFor(`the submenu ${pattern} opens`, () => item.menu.isOpen);
        await sleep(400);
    }
    return item.menu.box;
}

function closeMenu() {
    const indicator = ind();
    if (indicator?.menu.isOpen)
        indicator.menu.close();
}

// The dialogs of harava. GNOME Shell keeps some dialogs of its own in the
// same group.
function dialogs() {
    return Main.layoutManager.modalDialogGroup.get_children().filter(actor =>
        actor instanceof ModalDialog.ModalDialog &&
        [...descendants(actor.dialogLayout)].some(child => child.has_style_class_name?.('harava-dialog')));
}

function openDialogs() {
    return dialogs().filter(dialog => dialog.state === ModalDialog.State.OPENED);
}

async function waitForDialog(what) {
    return waitFor(`the dialog ${what}`, () => {
        const open = openDialogs();
        return open.length === 1 ? open[0] : null;
    });
}

function dialogContent(dialog) {
    const content = [...descendants(dialog)].find(actor => actor instanceof Dialog.MessageDialogContent);
    return {
        title: content.title,
        description: content.description,
        buttons: dialog.buttonLayout.get_children().map(button => button.label),
    };
}

async function choose(driver, dialog, label) {
    await clickButton(driver, dialog.buttonLayout, label);
    await waitFor('the dialog closes', () => dialog.state !== ModalDialog.State.OPENED);
    await sleep(200);
}

// The messages of the menu, the newest first: [kind, text]. The rows exist
// also when the menu is closed.
function messages() {
    return [...descendants(ind().menu.box)]
        .filter(actor => actor.has_style_class_name?.('harava-message'))
        .map(message => [
            ['info', 'done', 'error'].find(kind => message.has_style_class_name(`harava-message-${kind}`)),
            [...descendants(message)].find(actor => actor.has_style_class_name?.('harava-message-text')).text,
        ]);
}

// The row of a message, from its text.
function messageRow(pattern) {
    return ancestor(findLabel(ind().menu.box, pattern), actor =>
        actor.has_style_class_name?.('harava-message'));
}

// The dot on the icon in the top bar.
function markerShown() {
    return isShown(ind(), actor => actor.has_style_class_name?.('harava-panel-marker'));
}

// The extension sends no desktop notifications (docs/extension.md): GNOME
// Shell has no source and no notification of harava.
function haravaNotificationSources() {
    return Main.messageTray.getSources().filter(source => source.title === 'harava' ||
        source.notifications.some(notification =>
            /harava/.test(`${notification.title} ${notification.body}`)));
}

function prefsWindow() {
    return global.get_window_actors().map(actor => actor.meta_window)
        .find(window => window.get_title() === 'harava') ?? null;
}

async function shot(driver, name, actor) {
    const [x, y] = actor.get_transformed_position();
    const [width, height] = actor.get_transformed_size();
    await driver.screenshot(name, [x, y, width, height]);
}

function expect(what, actual, expected) {
    const a = JSON.stringify(actual);
    const e = JSON.stringify(expected);
    if (a !== e)
        throw new Error(`${what}: expected ${e}, got ${a}`);
}

function expectTrue(what, value) {
    expect(what, Boolean(value), true);
}

// Runs a script of scripts/ and gives its output. The scripts call GNOME
// Shell on the bus, thus a synchronous spawn would stop the test.
async function runScript(name, ...args) {
    const process = Gio.Subprocess.new([`${TEST_DIR}/scripts/${name}`, ...args],
        Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_MERGE);
    const output = await new Promise((resolve, reject) =>
        process.communicate_utf8_async(null, null, (_process, result) => {
            try {
                resolve(process.communicate_utf8_finish(result)[1]);
            } catch (error) {
                reject(error);
            }
        }));
    if (!process.get_successful())
        throw new Error(`${name}: ${output}`);
    return output;
}

// Changes a file of the source copy, makes the package and replaces the
// extension in this shell, as `just install-replace` does.
async function replaceExtension(file, change) {
    const path = `${TEST_DIR}/source/${file}`;
    const text = readFile(path);
    const changed = change(text);
    expectTrue(`a change of ${file}`, changed !== text);
    writeFile(path, changed);
    await runScript('ext-pack.sh', `${TEST_DIR}/source`, `${TEST_DIR}/new.zip`);
    return runScript('ext-replace.sh', `${TEST_DIR}/new.zip`, EXTENSIONS_DIR);
}

function extensionState() {
    return Main.extensionManager.lookup(UUID)?.state;
}

async function setEnabled(enabled) {
    if (enabled)
        Main.extensionManager.enableExtension(UUID);
    else
        Main.extensionManager.disableExtension(UUID);
    const state = enabled ? ExtensionState.ACTIVE : ExtensionState.INACTIVE;
    await waitFor(`the extension state ${state}`, () => extensionState() === state);
    await sleep(200);
}

// Before each test: no dialog, no menu, the extension active, the scenario
// "ok", one status read as the base line, no message, and an empty log.
async function setUp(driver) {
    for (const dialog of dialogs())
        dialog.close();
    closeMenu();
    if (extensionState() !== ExtensionState.ACTIVE)
        await setEnabled(true);
    resetFake('ok');
    await waitFor('the indicator', () => ind());
    await ind().refresh();
    await quiet();
    // The indicator stays from test to test, with the messages of the
    // earlier tests.
    ind()._messages = [];
    ind()._showMessages();
    ind()._marker.visible = false;
    writeFile(`${FAKE}/calls.log`, '');
    driver.fileManagerCalls.length = 0;
    await waitFor('no dialog', () => dialogs().length === 0);
}

// After each test, also after a failure.
async function tearDown() {
    if (GLib.file_test(`${HARAVA}.off`, GLib.FileTest.EXISTS))
        GLib.rename(`${HARAVA}.off`, HARAVA);
    const window = prefsWindow();
    if (window) {
        window.delete(global.get_current_time());
        await waitFor('the preferences window closes', () => prefsWindow() === null);
    }
    expect('the notification sources of harava',
        haravaNotificationSources().map(source => source.title), []);
}

const TESTS = [
    ['the extension is active with no error', () => {
        const extension = Main.extensionManager.lookup(UUID);
        expect('state', extension.state, ExtensionState.ACTIVE);
        expect('error', extension.error ?? '', '');
        expectTrue('the indicator is in the top bar', ind());
    }],

    ['the top bar shows the free space percentage', () => {
        expect('text', panelLabel().text, '31%');
        expect('level classes', levelClasses(panelLabel()), []);
    }],

    ['a click on the top bar button opens the menu and reads the status', async driver => {
        const box = await openMenu(driver);
        expectTrue('a status read', calls().includes('status'));
        for (const text of ['harava', 'dry run', '620 GB free of 2.0 TB', '31%',
            'Keep 15% free · 300 GB', 'FREED TODAY', 'TOTAL FREED', 'RECLAIMABLE',
            'Suggested removals: 13 GB in 3 places', 'Where is the rest? 185 GB in 4 places',
            'RECENT ACTIVITY'])
            findLabel(box, text);
        expect('recent rows', [...descendants(box)].filter(actor =>
            actor.is_mapped() && actor.has_style_class_name?.('harava-recent')).length, 4);
        expect('no status card', isShown(box, isLabel(/^Below target|^Paused/)), false);
        expect('no dry run card', isShown(box, isLabel(/^Dry run:/)), false);
        await shot(driver, 'menu-ok', ind().menu.actor);
    }],

    ['dry run mode: Scan now makes the list, removes nothing and shows the spinner', async driver => {
        const box = await openMenu(driver);
        expect('no Clean now', isShown(box, isLabel('Clean now')), false);
        // The mode changes after the menu read the status. The button still
        // removes nothing.
        setMode('apply');
        await clickButton(driver, box, 'Scan now');
        await waitFor('the call clean --dry-run', () => calls().includes('clean --dry-run'));
        findLabel(box, 'Scanning');
        expectTrue('the spinner shows', ind()._spinner.visible);
        expect('the button is not reactive', ind()._cleanButton.reactive, false);
        // A status read during the scan shows the new mode, but not a new
        // text on the running button.
        await ind().refresh();
        findLabel(box, 'Scanning');
        await waitFor('the end of the scan', () => isShown(box, isLabel('Clean now')), 6000);
        await quiet();
        expect('the spinner is hidden', ind()._spinner.visible, false);
        expect('actions', actions(), ['clean --dry-run']);
        expect('messages', messages(), [['done', 'The scan is done. Nothing was removed.']]);
        findLabel(box, 'The scan is done. Nothing was removed.');
        expect('the menu is open: no dot on the icon', markerShown(), false);
    }],

    ['apply mode: Clean now runs clean and shows the spinner until it stops', async driver => {
        setMode('apply');
        const box = await openMenu(driver);
        expect('no Scan now', isShown(box, isLabel('Scan now')), false);
        await shot(driver, 'menu-apply', ind().menu.actor);
        await clickButton(driver, box, 'Clean now');
        await waitFor('the call clean', () => calls().includes('clean'));
        findLabel(box, 'Cleaning');
        expectTrue('the spinner shows', ind()._spinner.visible);
        expect('the button is not reactive', ind()._cleanButton.reactive, false);
        await waitFor('the end of clean', () => isShown(box, isLabel('Clean now')), 6000);
        await quiet();
        expect('the spinner is hidden', ind()._spinner.visible, false);
        expect('calls', calls(), ['status', 'clean', 'status']);
        expect('messages', messages(), [['done', 'Clean is done.']]);
    }],

    ['Remove all of a group asks, then removes the shown members one time', async driver => {
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        await shot(driver, 'menu-suggestions', ind().menu.actor);
        await clickButton(driver, row(submenu, 'myapp-* (2)'), 'Remove all');
        const dialog = await waitForDialog('remove the group');
        await shot(driver, 'dialog-remove-group', dialog.dialogLayout);
        const content = dialogContent(dialog);
        expect('title', content.title, 'Remove 2 similar items, 4.4 GB?');
        expect('buttons', content.buttons, ['Cancel', 'Remove these 2', 'Remove now and later']);
        findLabel(dialog, 'myapp-data');
        findLabel(dialog, 'myapp-logs');
        await choose(driver, dialog, 'Remove these 2');
        await waitForCall(`remove ${MEMBERS}`);
        expect('actions', actions(), [`remove ${MEMBERS}`]);
        expect('messages', messages(), [['done', 'The removal of 2 items is done.']]);
    }],

    ['Remove now and later of a group removes the shown members and makes a rule', async driver => {
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'myapp-* (2)'), 'Remove all');
        await choose(driver, await waitForDialog('remove the group'), 'Remove now and later');
        await waitForCall(`remove --standing ${GROUP} ${MEMBERS}`);
        expect('actions', actions(), [`remove --standing ${GROUP} ${MEMBERS}`]);
        expect('messages', messages(), [['done', 'The removal of 2 items is done. ' +
            'A standing rule removes similar items in /home/user/tmp later.']]);
    }],

    ['Keep now and later of a group makes a standing keep rule', async driver => {
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'myapp-* (2)'), 'Keep all');
        const dialog = await waitForDialog('keep the group');
        expect('buttons', dialogContent(dialog).buttons, ['Cancel', 'Keep these 2', 'Keep now and later']);
        await choose(driver, dialog, 'Keep now and later');
        await waitForCall(`keep --standing ${GROUP}`);
        expect('actions', actions(), [`keep --standing ${GROUP}`]);
        expect('messages', messages(), [['done',
            'harava keeps 2 items and similar items in /home/user/tmp now and later.']]);
    }],

    ['Remove now and later of an item with group_decision makes a standing rule', async driver => {
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'build-scratch'), 'Remove');
        const dialog = await waitForDialog('remove the item');
        const content = dialogContent(dialog);
        expect('title', content.title, 'Remove build-scratch, 60 MB?');
        expect('buttons', content.buttons, ['Cancel', 'Remove this item', 'Remove now and later']);
        await choose(driver, dialog, 'Remove now and later');
        await waitForCall(`remove --standing ${SCRATCH} ${SCRATCH}`);
        expect('actions', actions(), [`remove --standing ${SCRATCH} ${SCRATCH}`]);
    }],

    ['Keep of an item with group_decision asks: this item, or now and later', async driver => {
        let submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'build-scratch'), 'Keep');
        const dialog = await waitForDialog('keep the item');
        const content = dialogContent(dialog);
        expect('title', content.title, 'Keep build-scratch, 60 MB?');
        expect('buttons', content.buttons, ['Cancel', 'Keep this item', 'Keep now and later']);
        await choose(driver, dialog, 'Keep this item');
        await waitForCall(`keep ${SCRATCH}`);
        submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'build-scratch'), 'Keep');
        await choose(driver, await waitForDialog('keep the item'), 'Keep now and later');
        await waitForCall(`keep --standing ${SCRATCH}`);
        expect('actions', actions(), [`keep ${SCRATCH}`, `keep --standing ${SCRATCH}`]);
    }],

    ['Remove of an item with no group_decision asks one question', async driver => {
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'myapp-cache'), 'Remove');
        const dialog = await waitForDialog('remove the volume');
        expect('buttons', dialogContent(dialog).buttons, ['Cancel', 'Remove this item']);
        await choose(driver, dialog, 'Remove this item');
        await waitForCall(`remove ${VOLUME}`);
        expect('actions', actions(), [`remove ${VOLUME}`]);
    }],

    ['Keep of an item with no group_decision keeps it with no question', async driver => {
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'myapp-cache'), 'Keep');
        await waitForCall(`keep ${VOLUME}`);
        expect('dialogs', dialogs().length, 0);
        expect('actions', actions(), [`keep ${VOLUME}`]);
        expect('messages', messages(), [['done', 'harava keeps myapp-cache.']]);
    }],

    ['a command that harava refuses shows the message of harava in the menu', async driver => {
        writeFile(`${FAKE}/busy`, '');
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'myapp-cache'), 'Keep');
        await waitForCall(`keep ${VOLUME}`);
        const text = `harava keep ${VOLUME}: another harava run is active`;
        expect('messages', messages(), [['error', text]]);
        findLabel(ind().menu.box, text);
        expect('the menu is open: no dot on the icon', markerShown(), false);
    }],

    ['a group with a member that harava cannot remove offers no removal', async driver => {
        setScenario('worktree-group');
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        const group = row(submenu, 'feature-* (2)');
        await shot(driver, 'menu-worktree-group', ind().menu.actor);
        expect('no removal', isShown(group, isButton(/^Remove/)), false);
        findLabel(group, 'harava cannot remove 1 of these 2 items.');
        findLabel(group, 'feature-b: git -C /home/user/src/myapp worktree remove ' +
            '/home/user/src/worktrees/feature-b');
        findButton(group, 'Keep 7d');
        await clickButton(driver, group, 'Keep all');
        const dialog = await waitForDialog('keep the group');
        expect('buttons', dialogContent(dialog).buttons, ['Cancel', 'Keep these 2', 'Keep now and later']);
        await choose(driver, dialog, 'Keep these 2');
        await waitForCall(`keep ${WORKTREES}`);
        expect('actions', actions(), [`keep ${WORKTREES}`]);
    }],

    ['long lists show a fixed number of rows, and a read of the same list builds no rows', async driver => {
        setScenario('many');
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        const suggestionRows = () => [...descendants(submenu)]
            .filter(actor => actor.has_style_class_name?.('harava-suggestion'));
        const rows = suggestionRows();
        expect('rows in the submenu', rows.length, 20);
        findLabel(submenu, 'and 14 more');
        await ind().refresh();
        expectTrue('the same list keeps its rows', suggestionRows()[0] === rows[0]);

        await clickButton(driver, row(submenu, 'run-* (120)'), 'Remove all');
        const dialog = await waitForDialog('remove the group');
        expect('title', dialogContent(dialog).title, 'Remove 120 similar items, 120 MB?');
        expect('rows in the dialog', [...descendants(dialog)]
            .filter(actor => actor.has_style_class_name?.('harava-dialog-row')).length, 100);
        findLabel(dialog, 'and 20 more');
        await choose(driver, dialog, 'Cancel');

        setScenario('ok');
        await ind().refresh();
        expectTrue('a new list builds new rows', suggestionRows()[0] !== rows[0]);
        expect('actions', actions(), []);
    }],

    ['Keep 7d of a group keeps the shown members for 7 days', async driver => {
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'myapp-* (2)'), 'Keep 7d');
        await waitForCall(`keep --days 7 ${MEMBERS}`);
        expect('actions', actions(), [`keep --days 7 ${MEMBERS}`]);
        expect('messages', messages(), [['done', 'harava keeps 2 items for 7 days.']]);
    }],

    ['Cancel in the removal dialog runs nothing', async driver => {
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'myapp-* (2)'), 'Remove all');
        await choose(driver, await waitForDialog('remove the group'), 'Cancel');
        await sleep(300);
        expect('actions', actions(), []);
    }],

    ['Open shows an item or a group directory in the file manager', async driver => {
        let submenu = await openSubmenu(driver, /^Suggested removals/);
        expect('a volume has no Open', isShown(row(submenu, 'myapp-cache'), isButton('Open')), false);
        await clickButton(driver, row(submenu, 'build-scratch'), 'Open');
        submenu = await openSubmenu(driver, /^Suggested removals/);
        await clickButton(driver, row(submenu, 'myapp-* (2)'), 'Open');
        await waitFor('two file manager calls', () => driver.fileManagerCalls.length === 2);
        expect('file manager calls', driver.fileManagerCalls, [
            ['ShowItems', 'file:///home/user/tmp/build-scratch'],
            ['ShowFolders', 'file:///home/user/tmp'],
        ]);
    }],

    ['Open of a usage row shows the directory in the file manager of the sandbox', async driver => {
        // The test driver owns org.freedesktop.FileManager1 on the sandbox
        // bus, so the call starts no file manager.
        const submenu = await openSubmenu(driver, /^Where is the rest\?/);
        await clickButton(driver, row(submenu, '/home/user/.cache/example-tool'), 'Open');
        await waitFor('a file manager call', () => driver.fileManagerCalls.length === 1);
        expect('file manager calls', driver.fileManagerCalls,
            [['ShowFolders', 'file:///home/user/.cache/example-tool']]);
        expect('the menu closes', ind().menu.isOpen, false);
    }],

    ['Change sets the free space target', async driver => {
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Change');
        await clickButton(driver, box, '20%');
        await waitForCall('config set target_free_percent 20');
        expect('actions', actions(), ['config set target_free_percent 20']);
        findLabel(box, 'Keep 20% free · 400 GB');
        expect('the choices close', isShown(box, isButton('25%')), false);
        expect('messages', messages(), [['done', 'The free space target is 20% now.']]);
    }],

    ['the menu keeps the newest 5 messages, and the close button removes one', async driver => {
        const box = await openMenu(driver);
        for (const percent of [20, 25, 10, 5, 15]) {
            await clickButton(driver, box, 'Change');
            await clickButton(driver, box, `${percent}%`);
            await waitForCall(`config set target_free_percent ${percent}`);
        }
        await clickButton(driver, box, 'Pause');
        await clickButton(driver, box, '1 hour');
        await waitForCall('pause 1h');
        const pause = 'The automatic removal is paused for 1 hour.';
        const target = percent => ['done', `The free space target is ${percent}% now.`];
        expect('messages', messages(), [['done', pause], target(15), target(5), target(10), target(25)]);

        const first = messageRow(pause);
        findLabel(first, /^\d\d:\d\d$/);
        const [, messageY] = first.get_transformed_position();
        const [, freeY] = findLabel(box, /free of/).get_transformed_position();
        expectTrue('the messages are above the free space row', messageY < freeY);
        expectTrue(`the menu stays narrow: it is ${box.width} px wide`, box.width < 480);
        await shot(driver, 'menu-messages', ind().menu.actor);

        await clickButton(driver, first, 'Close the message');
        expect('messages after the close', messages(), [target(15), target(5), target(10), target(25)]);
        expect('the menu stays open', ind().menu.isOpen, true);
    }],

    ['a change of the target during a long clean shows the refusal in the menu', async driver => {
        writeFile(`${FAKE}/busy`, '');
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Change');
        await clickButton(driver, box, '20%');
        await waitForCall('config set target_free_percent 20');
        expect('messages', messages(), [['error',
            'harava config set target_free_percent 20: another harava run is active']]);
        expect('the target stays', JSON.parse(readFile(`${FAKE}/config.json`)).target_free_percent, 15);
        findLabel(box, 'Keep 15% free · 300 GB');
    }],

    ['a change of the target is not a crossing and gives no scan', async driver => {
        setScenario('below-target');
        await ind().refresh();
        await waitForCall('scan');
        writeFile(`${FAKE}/calls.log`, '');
        // 12% free: 10% puts it above the target, 15% below it again.
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Change');
        await clickButton(driver, box, '10%');
        await waitForCall('config set target_free_percent 10');
        expect('above the target of 10%', levelClasses(panelLabel()), []);
        await clickButton(driver, box, 'Change');
        await clickButton(driver, box, '15%');
        await waitForCall('config set target_free_percent 15');
        expect('below the target of 15%', levelClasses(panelLabel()), ['harava-warning']);
        expect('actions', actions(), ['config set target_free_percent 10', 'config set target_free_percent 15']);
    }],

    ['below the target: orange text, one scan, one message, and a dot until the menu opens', async driver => {
        setScenario('below-target');
        await ind().refresh();
        await waitForCall('scan');
        await ind().refresh();
        await quiet();
        expect('text', panelLabel().text, '12%');
        expect('level classes', levelClasses(panelLabel()), ['harava-warning']);
        expect('scans', calls().filter(line => line === 'scan').length, 1);
        const text = '1 new suggested removal, 5.0 GB.\nFree space is 12%, below the target of 15%.';
        expect('messages', messages(), [['info', text]]);
        expectTrue('the dot on the icon', markerShown());
        await shot(driver, 'panel-marker', ind());
        const box = await openMenu(driver);
        findLabel(box, text);
        expect('the menu is open: no dot on the icon', markerShown(), false);
        await shot(driver, 'menu-message', ind().menu.actor);
        closeMenu();
        await sleep(300);
        expect('the message stays, and the dot does not come back', [messages().length, markerShown()], [1, false]);
    }],

    ['below the target in dry run mode: the status card offers Scan now', async driver => {
        setScenario('below-target');
        const box = await openMenu(driver);
        const card = ancestor(findLabel(box, 'Below target, 18 GB can be removed now'),
            actor => actor.has_style_class_name?.('harava-card'));
        findLabel(card, 'Dry run is on: Scan now lists the items and removes nothing.');
        expect('no Clean now', isShown(box, isLabel('Clean now')), false);
        await shot(driver, 'menu-below-target', ind().menu.actor);
        await clickButton(driver, card, 'Scan now');
        await waitFor('the call clean --dry-run', () => calls().includes('clean --dry-run'));
        await waitFor('the end of the scan', () => !ind()._cleaning, 6000);
        expect('no removal', calls().includes('clean'), false);
    }],

    ['below the target in apply mode: the status card offers Clean now', async driver => {
        setScenario('below-target');
        setMode('apply');
        const box = await openMenu(driver);
        const card = ancestor(findLabel(box, 'Below target, 18 GB can be removed now'),
            actor => actor.has_style_class_name?.('harava-card'));
        findLabel(card, 'Clean now removes the items that are safe to remove.');
        await clickButton(driver, card, 'Clean now');
        await waitFor('the call clean', () => calls().includes('clean'));
        await waitFor('the end of clean', () => !ind()._cleaning, 6000);
    }],

    ['each new crossing below the target gives one more scan', async () => {
        setScenario('below-target');
        await ind().refresh();
        await waitForCall('scan');
        setScenario('ok');
        await ind().refresh();
        setScenario('below-target');
        await ind().refresh();
        await waitFor('a second scan', () => calls().filter(line => line === 'scan').length === 2);
        await quiet();
        expect('scans', calls().filter(line => line === 'scan').length, 2);
    }],

    ['below half of the target: red text and no second scan', async () => {
        setScenario('below-target');
        await ind().refresh();
        await waitForCall('scan');
        setScenario('critical');
        await ind().refresh();
        await quiet();
        expect('text', panelLabel().text, '5%');
        expect('level classes', levelClasses(panelLabel()), ['harava-critical']);
        expect('scans', calls().filter(line => line === 'scan').length, 1);
    }],

    ['below half of the target: the card says that nothing is safe', async driver => {
        setScenario('critical');
        const box = await openMenu(driver);
        findLabel(box, 'Below target, nothing safe to remove right now');
        findLabel(box, 'Lower the target, or examine the suggestions.');
    }],

    ['the paused card and Resume', async driver => {
        setScenario('paused');
        let box = await openMenu(driver);
        findLabel(box, /^Paused until \d\d:\d\d$|^Paused until \w{3} \d+ \d\d:\d\d$/);
        await clickButton(driver, box, 'Resume');
        await waitForCall('resume');
        expect('messages', messages(), [['done', 'The automatic removal is on again.']]);
        setScenario('paused-forever');
        await ind().refresh();
        box = await openMenu(driver);
        findLabel(box, 'Paused');
        findLabel(box, 'The automatic removal is paused.');
    }],

    ['Pause offers three lengths', async driver => {
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Pause');
        findButton(box, '1 hour');
        findButton(box, 'Until I resume');
        await clickButton(driver, box, 'Until tomorrow');
        await waitForCall('pause until-tomorrow');
        expect('actions', actions(), ['pause until-tomorrow']);
        expect('messages', messages(), [['done', 'The automatic removal is paused until tomorrow.']]);
    }],

    ['Pause for 1 hour and until I resume', async driver => {
        for (const [text, duration] of [['1 hour', '1h'], ['Until I resume', 'forever']]) {
            const box = await openMenu(driver);
            await clickButton(driver, box, 'Pause');
            await clickButton(driver, box, text);
            await waitForCall(`pause ${duration}`);
        }
        expect('actions', actions(), ['pause 1h', 'pause forever']);
        expect('messages, the newest first', messages(), [
            ['done', 'The automatic removal is paused until you resume it.'],
            ['done', 'The automatic removal is paused for 1 hour.'],
        ]);
    }],

    ['the dry run card lists the plan, and Remove these approves that plan', async driver => {
        setScenario('dry-run');
        const box = await openMenu(driver);
        await shot(driver, 'menu-dry-run', ind().menu.actor);
        await clickText(driver, box, 'Dry run: 2 items, 18 GB would be removed');
        await waitForCall('pending --json');
        let dialog = await waitForDialog('the dry run list');
        await shot(driver, 'dialog-dry-run', dialog.dialogLayout);
        const content = dialogContent(dialog);
        expect('title', content.title, 'Dry run: 2 items, 18 GB would be removed');
        expect('buttons', content.buttons, ['Close', 'Remove these', 'Remove and turn on automatic removal']);
        findLabel(dialog, '/home/user/tmp/tmpk2j4h1x9');
        findLabel(dialog, '/home/user/.cache/go-build');
        await choose(driver, dialog, 'Remove these');
        dialog = await waitForDialog('the confirmation');
        expect('confirmation', dialogContent(dialog).title, 'Remove 2 items, 18 GB?');
        await choose(driver, dialog, 'Remove 18 GB');
        await waitForCall(`approve --plan ${PLAN}`);
        expect('actions', actions(), ['pending --json', `approve --plan ${PLAN}`]);
        expect('messages', messages(), [['done', 'The removal of the dry run list is done.']]);
        expectTrue('the dialog closed the menu: a dot on the icon', markerShown());
    }],

    ['Remove and turn on automatic removal approves with --apply', async driver => {
        setScenario('dry-run');
        const box = await openMenu(driver);
        await clickText(driver, box, 'Dry run: 2 items, 18 GB would be removed');
        await choose(driver, await waitForDialog('the dry run list'), 'Remove and turn on automatic removal');
        await choose(driver, await waitForDialog('the confirmation'), 'Remove 18 GB');
        await waitForCall(`approve --plan ${PLAN} --apply`);
        expect('actions', actions(), ['pending --json', `approve --plan ${PLAN} --apply`]);
        expect('messages', messages(), [['done', 'The removal of the dry run list is done. ' +
            'The mode is apply now: the automatic removal is on.']]);
    }],

    ['a plan that a new dry run replaced is refused, with a message in the menu', async driver => {
        setScenario('dry-run');
        let box = await openMenu(driver);
        await clickText(driver, box, 'Dry run: 2 items, 18 GB would be removed');
        const dialog = await waitForDialog('the dry run list');
        writeFile(`${FAKE}/plan_id`, 'feedfacecafebeef');
        await choose(driver, dialog, 'Remove these');
        await choose(driver, await waitForDialog('the confirmation'), 'Remove 18 GB');
        await waitForCall(`approve --plan ${PLAN}`);
        const [[kind, text]] = await waitFor('a message', () => messages().length > 0 ? messages() : null);
        expect('kind', kind, 'error');
        expectTrue(`the message of harava: ${text}`, text.startsWith(`harava approve --plan ${PLAN}: ` +
            'the pending plan is feedfacecafebeef'));
        expectTrue('the menu is closed: a dot on the icon', markerShown());
        box = await openMenu(driver);
        findLabel(box, text);
        expect('the menu is open: no dot on the icon', markerShown(), false);
    }],

    ['a dry run list with no plan ID offers no approval', async driver => {
        setScenario('dry-run');
        writeFile(`${FAKE}/plan_id`, 'missing');
        const box = await openMenu(driver);
        await clickText(driver, box, 'Dry run: 2 items, 18 GB would be removed');
        await waitForCall('pending --json');
        const dialog = await waitForDialog('the dry run list');
        const content = dialogContent(dialog);
        expect('buttons', content.buttons, ['Close']);
        expectTrue(`the description tells why: ${content.description}`,
            content.description.endsWith('The list has no plan ID, thus the menu cannot approve it. Update harava.'));
        findLabel(dialog, '/home/user/tmp/tmpk2j4h1x9');
        await choose(driver, dialog, 'Close');
        expect('actions', actions(), ['pending --json']);
    }],

    ['a dry run with no plan tells that the list is empty', async driver => {
        setScenario('dry-run');
        writeFile(`${FAKE}/plan_id`, 'null');
        const box = await openMenu(driver);
        await clickText(driver, box, 'Dry run: 2 items, 18 GB would be removed');
        await waitForCall('pending --json');
        expect('messages', messages(), [['info', 'The dry run list is empty.']]);
        expectTrue('the menu is closed: a dot on the icon', markerShown());
        expect('dialogs', dialogs().length, 0);
        expect('actions', actions(), ['pending --json']);
    }],

    ['Show all opens the history', async driver => {
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Show all');
        await waitForCall('history --json --limit 2000');
        const dialog = await waitForDialog('the history');
        await shot(driver, 'dialog-history', dialog.dialogLayout);
        const content = dialogContent(dialog);
        expect('title', content.title, 'Removal history');
        expect('description', content.description, 'The newest 6 removals.');
        findLabel(dialog, '/home/user/tmp/myapp-target');
        await choose(driver, dialog, 'Close');
    }],

    ['a button has the same place in each suggestion row', async driver => {
        // Each combination of buttons, also with and without a hint.
        setScenario('layout');
        const submenu = await openSubmenu(driver, /^Suggested removals/);
        await shot(driver, 'menu-layout', ind().menu.actor);
        const rows = [...descendants(submenu)].filter(actor =>
            actor.has_style_class_name?.('harava-suggestion'));
        // The left edge and the width of each button, and its distance from
        // the top of the row.
        const places = new Map();
        for (const suggestion of rows) {
            const [rowX, rowY] = suggestion.get_transformed_position();
            for (const widget of [...descendants(suggestion)].filter(actor => actor instanceof St.Button)) {
                const text = [...descendants(widget)].find(actor => actor instanceof Clutter.Text);
                expect(`the text of ${widget.label} is complete`, text.get_layout().is_ellipsized(), false);
                const [x, y] = widget.get_transformed_position();
                const column = widget.label.replace(/ all$/, '');
                const place = [x - rowX, y - rowY, widget.width].map(Math.round);
                places.set(column, [...places.get(column) ?? [], place]);
            }
        }
        expect('columns', [...places.keys()].sort(), ['Keep', 'Keep 7d', 'Open', 'Remove']);
        for (const [column, all] of places)
            expect(`one place of ${column}`, new Set(all.map(place => JSON.stringify(place))).size, 1);
        expect('a row for each button', [...places].map(([column, all]) => [column, all.length]).sort(),
            [['Keep 7d', 5], ['Keep', 5], ['Open', 2], ['Remove', 4]]);
        const edges = ['Remove', 'Keep 7d', 'Keep', 'Open'].map(column => places.get(column)[0][0]);
        expect('the order of the columns', [...edges].sort((a, b) => a - b), edges);
    }],

    ['Recent activity shows dry run one time, in its header', async driver => {
        setScenario('dry-run');
        const box = await openMenu(driver);
        const header = find(box, 'the header of the recent rows', actor =>
            actor.has_style_class_name?.('harava-recent-header'));
        findLabel(header, 'dry run');
        expect('no tag for removals', isShown(header, isLabel('removed')), false);
        const rows = [...descendants(box)].filter(actor =>
            actor.is_mapped() && actor.has_style_class_name?.('harava-recent'));
        expect('no tag in the rows', rows.some(recent => isShown(recent, isLabel('dry run'))), false);
        for (const column of ['harava-row-size', 'harava-recent-time']) {
            const edges = rows.map(recent => {
                const cell = find(recent, column, actor => actor.has_style_class_name?.(column));
                return [cell.get_transformed_position()[0], cell.width].map(Math.round);
            });
            expect(`one place of ${column}`, new Set(edges.map(edge => JSON.stringify(edge))).size, 1);
        }
    }],

    ['Recent activity with dry run lines and removals shows a tag for each kind', async driver => {
        const box = await openMenu(driver);
        const header = find(box, 'the header of the recent rows', actor =>
            actor.has_style_class_name?.('harava-recent-header'));
        findLabel(header, 'dry run');
        findLabel(header, 'removed');
    }],

    ['Add as cleaning path adds a suggest-only root', async driver => {
        const submenu = await openSubmenu(driver, /^Where is the rest\?/);
        await shot(driver, 'menu-usage', ind().menu.actor);
        findLabel(row(submenu, 'Podman volumes'), 'Only podman removes these. See the suggestions.');
        await clickButton(driver, row(submenu, '/home/user/.cache'), 'Add as cleaning path');
        const dialog = await waitForDialog('add a root');
        expect('title', dialogContent(dialog).title, 'Add /home/user/.cache as a cleaning path?');
        await choose(driver, dialog, 'Add');
        await waitForCall('root add --policy suggest-only -- /home/user/.cache');
        expect('actions', actions(), ['root add --policy suggest-only -- /home/user/.cache']);
        expect('messages', messages(), [['done',
            '/home/user/.cache is a cleaning path now, with the policy suggest-only.']]);
    }],

    ['the header has only the gear', async driver => {
        const box = await openMenu(driver);
        const header = find(box, 'the header', actor => actor.has_style_class_name?.('harava-header'));
        expect('buttons', [...descendants(header)].filter(actor => actor instanceof St.Button)
            .map(actor => actor.accessible_name), ['Preferences']);
    }],

    ['dry run mode: no Scan only', async driver => {
        const box = await openMenu(driver);
        expect('no Scan only', isShown(box, isButton('Scan only')), false);
    }],

    ['apply mode: Scan only runs a scan, removes nothing and shows the spinner', async driver => {
        setMode('apply');
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Scan only');
        await waitForCall('scan');
        expect('actions', actions(), ['scan']);
        expect('the menu stays open', ind().menu.isOpen, true);
        expect('messages', messages(), [['done', 'The scan is done. Nothing was removed.']]);
        expect('the menu is open: no dot on the icon', markerShown(), false);
        findButton(box, 'Clean now');
        expect('the spinner is hidden', ind()._spinner.visible, false);
    }],

    ['an error of harava shows in the menu, and the next good status hides it', async driver => {
        setScenario('error');
        await ind().refresh();
        expect('text', panelLabel().text, '!');
        const box = await openMenu(driver);
        findLabel(box, 'Cannot read the status. harava status: ' +
            'cannot read the state files: permission denied (fake error)');
        expect('no free space row', isShown(box, isLabel(/free of/)), false);
        expect('no mode tag, the mode is not known', isShown(box, isLabel('dry run')), false);
        expectTrue(`the message wraps: the menu is ${box.width} px wide`, box.width < 480);
        await shot(driver, 'menu-error', ind().menu.actor);
        setScenario('ok');
        await ind().refresh();
        expect('text', panelLabel().text, '31%');
        expect('no error', isShown(box, isLabel(/^Cannot read/)), false);
    }],

    ['a status that the menu cannot show is an error, and the next read works', async driver => {
        const noObject = 'Cannot read the status. harava status: ' +
            'the output is not a JSON object with a format version';
        for (const [scenario, message] of [
            ['not-an-object', noObject],
            ['no-version', noObject],
            ['no-fields', 'Cannot read the status. status.suggestions is undefined'],
        ]) {
            setScenario(scenario);
            await ind().refresh();
            expect(`${scenario}: text`, panelLabel().text, '!');
            const box = await openMenu(driver);
            findLabel(box, message);
            expect(`${scenario}: no free space row`, isShown(box, isLabel(/free of/)), false);
            closeMenu();
            setScenario('ok');
            await ind().refresh();
            expect(`${scenario}: the next read shows the status`, panelLabel().text, '31%');
        }
    }],

    ['a missing harava binary shows how to install it', async driver => {
        GLib.rename(HARAVA, `${HARAVA}.off`);
        // The PATH of the sandbox has no other harava (run-shell-test.sh).
        expect('harava in PATH', GLib.find_program_in_path('harava'), null);
        await ind().refresh();
        expect('text', panelLabel().text, '!');
        const box = await openMenu(driver);
        findLabel(box, /^harava is not installed\. Put the harava binary in PATH or in ~\/\.local\/bin\.$/);
    }],

    ['a newer JSON format asks for an update of the extension', async driver => {
        setScenario('future-version');
        await ind().refresh();
        const box = await openMenu(driver);
        findLabel(box, /has format version 2, but this extension knows version 1\. Update the extension\.$/);
    }],

    ['the gear opens the preferences window', async driver => {
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Preferences');
        const window = await waitFor('the preferences window', () => prefsWindow(), 30000, 200);
        await waitFor('the config reads', () => calls().includes('config get') &&
            calls().includes('rule list --json'));
        await sleep(1000);
        const actor = window.get_compositor_private();
        await shot(driver, 'prefs-window', actor);
        expect('menu closed', ind().menu.isOpen, false);
    }],

    ['disable removes the indicator, and enable adds it again', async () => {
        await setEnabled(false);
        expect('no indicator', ind(), null);
        await setEnabled(true);
        await waitFor('the indicator', () => ind());
        await waitFor('the status', () => panelLabel().text === '31%');
    }],

    ['disable during clean lets clean run to its end, then stops cleanly', async driver => {
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Scan now');
        await waitFor('the call clean --dry-run', () => calls().includes('clean --dry-run'));
        await setEnabled(false);
        const output = await waitFor('the end of clean', () => readFile(`${FAKE}/output.log`), 6000);
        expect('the pipes of clean stay open', output, 'clean: output written\n');
        await sleep(300);
        expect('no status read after disable', calls(), ['status', 'clean --dry-run']);
        await setEnabled(true);
        await waitFor('the status', () => ind() && panelLabel().text === '31%');
        expect('not cleaning', ind()._cleaning, false);
    }],

    ['a dialog that cannot get the input is not kept, and the next dialog opens', async driver => {
        // As when another grab is active: ModalDialog.open() gives false.
        const open = ModalDialog.ModalDialog.prototype.open;
        ModalDialog.ModalDialog.prototype.open = () => false;
        try {
            const box = await openMenu(driver);
            await clickButton(driver, box, 'Show all');
            await waitForCall('history --json --limit 2000');
        } finally {
            ModalDialog.ModalDialog.prototype.open = open;
        }
        expect('no dialog', dialogs().length, 0);
        expect('no dialog is kept', ind()._dialog === null, true);
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Show all');
        await choose(driver, await waitForDialog('the history'), 'Close');
    }],

    ['install-replace replaces the code and the style of the menu, two times', async driver => {
        for (const [title, width] of [['harava two', 222], ['harava three', 333]]) {
            await replaceExtension('stylesheet.css', text => `${text}.harava-title { width: ${width}px; }\n`);
            const output = await replaceExtension('indicator.js', text =>
                text.replace(/label\('harava[^']*', 'harava-title'\)/, `label('${title}', 'harava-title')`));
            expectTrue(`the output tells the replacement: ${output}`, /^The extension is replaced\./m.test(output));
            expect('state', extensionState(), ExtensionState.ACTIVE);
            const box = await openMenu(driver);
            expect('the new style', findLabel(box, title).get_theme_node().get_width(), width);
            closeMenu();
        }
        const code = readFile(`${EXTENSIONS_DIR}/${UUID}/code-dir`).trim();
        expectTrue(`the code directory ${code}`, /^code-[0-9a-f]{16}$/.test(code));
    }],

    ['install-replace repairs a version with an error', async driver => {
        const good = readFile(`${TEST_DIR}/source/indicator.js`);
        await replaceExtension('indicator.js', text => `${text}\nthis is not JavaScript\n`);
        expect('no indicator', ind(), null);
        expect('state', extensionState(), ExtensionState.ACTIVE);
        await replaceExtension('indicator.js', () => good);
        await waitFor('the indicator', () => ind());
        const box = await openMenu(driver);
        findLabel(box, '620 GB free of 2.0 TB');
    }],

    ['install-replace of a disabled extension does not enable it', async () => {
        await setEnabled(false);
        const output = await replaceExtension('stylesheet.css', text => `${text}/* disabled */\n`);
        expectTrue(`the output tells the state: ${output}`, /^The extension is not active/m.test(output));
        expect('state', extensionState(), ExtensionState.INACTIVE);
        expectTrue('the new file is installed',
            readFile(`${EXTENSIONS_DIR}/${UUID}/stylesheet.css`).includes('/* disabled */'));
    }],

    // After this test, the installed loader is newer than the shell. Thus the
    // test is the last of install-replace.
    ['install-replace with a new loader asks for a login, and the extension continues', async driver => {
        const indicator = ind();
        const output = await replaceExtension('extension.js', text => `${text}// A new loader.\n`);
        expectTrue(`the output asks for a login: ${output}`, /^Log out and log in/m.test(output));
        expect('state', extensionState(), ExtensionState.ACTIVE);
        expectTrue('the same indicator', ind() === indicator);
        await openMenu(driver);
    }],

    ['disable closes an open dialog, and after enable the menu has no message', async driver => {
        setScenario('below-target');
        await ind().refresh();
        await waitForCall('scan');
        expect('messages', messages().length, 1);
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Show all');
        await waitForDialog('the history');
        await setEnabled(false);
        await waitFor('no dialog', () => dialogs().length === 0, 3000);
        await setEnabled(true);
        await waitFor('the status', () => ind() && panelLabel().text === '12%');
        await quiet();
        expect('the first status is the base line: no message', messages(), []);
        expect('no dot on the icon', markerShown(), false);
    }],
];

export async function runTests(driver, only) {
    Main.overview.hide();
    await sleep(500);
    const report = [];
    for (const [name, test] of TESTS) {
        if (only && !name.includes(only))
            continue;
        const start = Date.now();
        let error = null;
        try {
            await setUp(driver);
            await test(driver);
        } catch (e) {
            error = `${e.message}\n${e.stack}`;
            try {
                await driver.screenshot(`fail-${report.length + 1}`,
                    [0, 0, global.stage.width, global.stage.height]);
            } catch (shotError) {
                console.log(`harava test: no screenshot: ${shotError}`);
            }
        }
        try {
            await tearDown();
        } catch (e) {
            error ??= `tear down: ${e.message}\n${e.stack}`;
        }
        console.log(`harava test: ${error === null ? 'ok  ' : 'FAIL'} ${name}`);
        report.push({name, ok: error === null, error, ms: Date.now() - start});
    }
    closeMenu();
    return report;
}
