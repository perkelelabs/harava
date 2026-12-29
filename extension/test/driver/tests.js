// The tests of the harava extension in the headless test shell. The driver
// (extension.js) runs them. A test clicks with the virtual pointer, as a
// person does, and checks the calls in the log of the fake harava
// (../fake-harava), the widgets and the messages of the menu. Before each
// click, a stage pick makes sure that the point is on the widget.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import St from 'gi://St';

import {ensureActorVisibleInScrollView} from 'resource:///org/gnome/shell/misc/animationUtils.js';
import {ExtensionState} from 'resource:///org/gnome/shell/misc/extensionUtils.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const UUID = 'harava@repo.pet';
const FAKE = GLib.getenv('HARAVA_FAKE_STATE');
const TEST_DIR = GLib.getenv('HARAVA_TEST_DIR');
const HARAVA = `${TEST_DIR}/bin/harava`;
const EXTENSIONS_DIR = `${TEST_DIR}/data/gnome-shell/extensions`;
const SIGCONT = 18;
const SIGSTOP = 19;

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
    for (const name of ['plan_id', 'pending.json', 'busy', 'config.json', 'output.log'])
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

function panelLabel() {
    return find(ind(), 'the top bar text', actor =>
        actor instanceof St.Label && actor.has_style_class_name('harava-panel-label'));
}

function levelClasses(actor) {
    return ['harava-warning', 'harava-critical'].filter(name => actor.has_style_class_name(name));
}

// A click with the virtual pointer in the middle of the widget.
async function click(driver, actor, what, mouseButton = Clutter.BUTTON_PRIMARY) {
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
    driver.pointer.notify_button(GLib.get_monotonic_time(), mouseButton,
        Clutter.ButtonState.PRESSED);
    await sleep(40);
    driver.pointer.notify_button(GLib.get_monotonic_time(), mouseButton,
        Clutter.ButtonState.RELEASED);
    await sleep(250);
}

// Moves the pointer to the middle of the widget in small steps, so that GNOME
// Shell sees the hover.
async function movePointer(driver, actor) {
    const [startX, startY] = global.get_pointer();
    const [x, y] = actor.get_transformed_position();
    const [width, height] = actor.get_transformed_size();
    const steps = 20;
    for (let step = 1; step <= steps; step++) {
        driver.pointer.notify_absolute_motion(GLib.get_monotonic_time(),
            Math.round(startX + (x + width / 2 - startX) * step / steps),
            Math.round(startY + (y + height / 2 - startY) * step / steps));
        await sleep(30);
    }
    await sleep(400);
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

// The menu of the secondary button.
async function openContextMenu(driver) {
    const indicator = ind();
    await click(driver, indicator, 'the top bar button', Clutter.BUTTON_SECONDARY);
    await waitFor('the context menu opens', () => indicator._contextMenu.isOpen);
    return indicator._contextMenu.box;
}

function closeMenu() {
    const indicator = ind();
    for (const menu of [indicator?.menu, indicator?._contextMenu]) {
        if (menu?.isOpen)
            menu.close();
    }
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

// The text actors. An St.Button with a label has no St.Label for it.
function shownTexts(root) {
    return [...descendants(root)].filter(actor => actor instanceof Clutter.Text && actor.is_mapped());
}

// The texts of the button row, from left to right.
function actionButtons(box) {
    const row = find(box, 'the button row', actor => actor.has_style_class_name?.('harava-actions'));
    return shownTexts(row).map(actor => actor.text);
}

function foregroundColor(actor) {
    const color = actor.get_theme_node().get_foreground_color();
    return [color.red, color.green, color.blue, color.alpha];
}

// The list card has one text, its title. It is the first part of the button
// row, which is directly below the rows of RECENT ACTIVITY. The card, "Scan"
// and "Pause" have the same height, and the card text has the color of a
// menu item that a person can activate.
function expectListCard(box, title) {
    const text = findLabel(box, title);
    const card = ancestor(text, actor => actor.has_style_class_name?.('harava-list'));
    expect('the texts of the list card',
        [...descendants(card)].filter(actor => actor instanceof St.Label).map(actor => actor.text), [title]);
    expect('a text "Nothing is removed"', isShown(box, isLabel(/Nothing is removed/)), false);
    expect('no removal button', isShown(box, isButton(/^Remove/)), false);
    const row = find(box, 'the button row', actor => actor.has_style_class_name?.('harava-actions'));
    expectTrue('the list card is in the button row', row.contains(card));
    expect('the card and Scan in the button row', actionButtons(box).slice(0, 2), [title, 'Scan']);
    expectTrue('the button row is directly below the recent rows',
        row.get_previous_sibling() === ind()._recentSection.actor);
    expect('the heights of the card, Scan and Pause',
        [card, findButton(row, 'Scan'), findButton(row, /^(Pause|Resume)$/)].map(actor => Math.round(actor.height)),
        Array(3).fill(Math.round(card.height)));
    expect('the card text is not dim', foregroundColor(text),
        foregroundColor(findLabel(box, /^Suggested removals|^No suggested removals/)));
}

// The texts of the buttons that do not show in full: they are ellipsized,
// narrower than their text, or not completely in their button or in the menu.
function cutButtonTexts(box) {
    const isInside = (inner, outer) => {
        const a = inner.get_transformed_extents();
        const b = outer.get_transformed_extents();
        return a.get_x() > b.get_x() - 1 && a.get_x() + a.get_width() < b.get_x() + b.get_width() + 1;
    };
    return [...descendants(box)].filter(actor => actor instanceof St.Button && actor.is_mapped())
        .flatMap(button => shownTexts(button)
            .filter(text => text.get_layout().is_ellipsized() ||
                text.width + 1 < text.get_preferred_width(-1)[1] ||
                !isInside(text, button) || !isInside(button, box))
            .map(text => text.text));
}

// Shows the last status with changes, for a status with no scenario.
async function showStatus(changes) {
    ind()._showStatus({...ind()._status, ...changes});
    await sleep(300);
}

function modeTagShown(box) {
    const header = find(box, 'the header', actor => actor.has_style_class_name?.('harava-header'));
    return isShown(header, isLabel('dry run'));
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
    return Main.messageTray.getSources().filter(source => source.title === 'Harava' ||
        source.notifications.some(notification =>
            /harava/i.test(`${notification.title} ${notification.body}`)));
}

function prefsWindow() {
    return global.get_window_actors().map(actor => actor.meta_window)
        .find(window => window.get_title() === 'Harava') ?? null;
}

// The windows with the lists (extension/window/).
function listWindows() {
    return global.get_window_actors().map(actor => actor.meta_window)
        .filter(window => window.get_title() === 'Harava disk cleaner');
}

function listWindow() {
    return listWindows()[0] ?? null;
}

// The process ended: it is gone or a zombie.
function processEnded(pid) {
    return !/^\d+ \(.*\) [^Z]/.test(readFile(`/proc/${pid}/stat`));
}

// The questions of GNOME Shell that show.
function shellDialogs() {
    return Main.layoutManager.modalDialogGroup.get_children().filter(dialog => dialog.visible);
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

// Before each test: no menu, the extension active, the scenario
// "ok", one status read as the base line, no message, and an empty log.
async function setUp(driver) {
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
}

// After each test, also after a failure.
async function tearDown() {
    expect('the calls that remove', calls().filter(line =>
        /^(clean|approve|remove)\b/.test(line) && line !== 'clean --dry-run'), []);
    if (GLib.file_test(`${HARAVA}.off`, GLib.FileTest.EXISTS))
        GLib.rename(`${HARAVA}.off`, HARAVA);
    for (const window of [prefsWindow(), listWindow()].filter(open => open)) {
        // With an open question, the first close only cancels the question.
        await waitFor('the window closes', () => {
            const open = [prefsWindow(), listWindow()].includes(window);
            if (open)
                window.delete(global.get_current_time());
            return !open;
        }, 10000, 500);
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
        for (const text of ['Harava', 'dry run', '620 GB free of 2.0 TB', '31%',
            'Keep 15% free · 300 GB', 'FREED TODAY', 'TOTAL FREED', 'RECLAIMABLE',
            'Suggested removals: 13 GB in 3 places', 'Where is the rest? 185 GB in 4 places',
            'RECENT ACTIVITY'])
            findLabel(box, text);
        expect('recent rows', [...descendants(box)].filter(actor =>
            actor.is_mapped() && actor.has_style_class_name?.('harava-recent')).length, 4);
        expect('no status card', isShown(box, isLabel(/^Below target|^Paused/)), false);
        expect('no list card', isShown(box, isLabel(/^Removal list:/)), false);
        await shot(driver, 'menu-ok', ind().menu.actor);
    }],

    ...['dry-run', 'apply'].map(mode => [
        `${mode} mode, no list: Scan makes the list, removes nothing and shows the spinner`, async driver => {
            setMode(mode);
            const box = await openMenu(driver);
            expect('buttons', actionButtons(box), ['Scan', 'Pause']);
            expect('no list card', isShown(box, isLabel(/^Removal list:/)), false);
            expect('the tag of the mode', modeTagShown(box), mode === 'dry-run');
            await shot(driver, `menu-no-list-${mode}`, ind().menu.actor);
            await clickButton(driver, box, 'Scan');
            await waitFor('the call clean --dry-run', () => calls().includes('clean --dry-run'));
            // A status read during the scan shows the list card, but does
            // not change the buttons.
            setScenario('dry-run');
            await ind().refresh();
            expect('buttons during the scan', actionButtons(box), ['Removal list: 2 items, 18 GB', 'Scan', 'Pause']);
            expectTrue('the spinner shows', ind()._spinner.visible);
            expect('the button is not reactive', findButton(box, 'Scan').reactive, false);
            await waitFor('the end of the scan', () => !ind()._scanning, 6000);
            await quiet();
            expect('buttons', actionButtons(box), ['Removal list: 2 items, 18 GB', 'Scan', 'Pause']);
            expect('the button is reactive', findButton(box, 'Scan').reactive, true);
            expect('the spinner is hidden', ind()._spinner.visible, false);
            expect('actions', actions(), ['clean --dry-run']);
            expect('messages', messages(), [['done', 'The scan is done. Nothing was removed.']]);
            findLabel(box, 'The scan is done. Nothing was removed.');
            expect('the menu is open: no dot on the icon', markerShown(), false);
        }]),

    ...['dry-run', 'apply'].map(mode => [
        `${mode} mode, with a list: the card and Scan, and no removal button`, async driver => {
            setScenario('dry-run');
            setMode(mode);
            const box = await openMenu(driver);
            expect('buttons', actionButtons(box), ['Removal list: 2 items, 18 GB', 'Scan', 'Pause']);
            expectListCard(box, 'Removal list: 2 items, 18 GB');
            expect('the tag of the mode', modeTagShown(box), mode === 'dry-run');
            await shot(driver, `menu-list-${mode}`, ind().menu.actor);

            await clickButton(driver, box, 'Scan');
            await waitFor('the call clean --dry-run', () => calls().includes('clean --dry-run'));
            // The list goes away during the scan.
            setScenario('ok');
            await ind().refresh();
            expect('buttons during the scan', actionButtons(box), ['Scan', 'Pause']);
            expectTrue('the spinner shows', ind()._spinner.visible);
            expect('Scan is not reactive', findButton(box, 'Scan').reactive, false);
            await waitFor('the end of the scan', () => !ind()._scanning, 6000);
            await quiet();
            expect('buttons', actionButtons(box), ['Scan', 'Pause']);
            expect('the spinner is hidden', ind()._spinner.visible, false);
            expect('actions', actions(), ['clean --dry-run']);
            expect('messages', messages(), [['done', 'The scan is done. Nothing was removed.']]);
        }]),

    ['the mode changes after the menu read the status: Scan still removes nothing', async driver => {
        const box = await openMenu(driver);
        setMode('apply');
        await clickButton(driver, box, 'Scan');
        await waitFor('the call clean --dry-run', () => calls().includes('clean --dry-run'));
        await waitFor('the end of the scan', () => !ind()._scanning, 6000);
        await quiet();
        expect('actions', actions(), ['clean --dry-run']);
    }],

    ['a scan while harava is busy shows the refusal in the menu', async driver => {
        for (const scenario of ['ok', 'dry-run']) {
            setScenario(scenario);
            writeFile(`${FAKE}/busy`, '');
            const box = await openMenu(driver);
            const buttons = actionButtons(box);
            await clickButton(driver, box, 'Scan');
            await waitForCall('clean --dry-run');
            expect('messages', messages()[0], ['error', 'harava clean --dry-run: another harava run is active']);
            expect('buttons', actionButtons(box), buttons);
            expect(`${scenario}: Scan is reactive`, findButton(box, 'Scan').reactive, true);
            expect('the spinner is hidden', ind()._spinner.visible, false);
            writeFile(`${FAKE}/calls.log`, '');
            closeMenu();
        }
    }],

    ['the texts of the buttons show in full, and the menu stays narrow', async driver => {
        const box = await openMenu(driver);
        const list = {state: 'ok', pending_count: 950, pending_bytes: 108000000000};
        const examine = async (name, buttons) => {
            expect(`${name}: buttons`, actionButtons(box), buttons);
            expect(`${name}: texts that do not show in full`, cutButtonTexts(box), []);
            const row = find(box, 'the button row', actor => actor.has_style_class_name?.('harava-actions'));
            const [, natural] = row.get_preferred_width(-1);
            expectTrue(`${name}: the button row needs ${natural} px, the menu is ${box.width} px wide`,
                natural <= box.width && box.width < 480);
            await shot(driver, `menu-buttons-${name}`, ind().menu.actor);
        };
        await examine('no-list', ['Scan', 'Pause']);
        {
            const row = find(box, 'the button row', actor => actor.has_style_class_name?.('harava-actions'));
            const scan = findButton(row, 'Scan');
            const pause = findButton(row, 'Pause');
            const [rowX] = row.get_transformed_position();
            const [scanX] = scan.get_transformed_position();
            const [pauseX] = pause.get_transformed_position();
            const [, scanNatural] = scan.get_preferred_width(-1);
            expectTrue(`no-list: Scan stays narrow (${Math.round(scan.width)} px, natural ${Math.round(scanNatural)} px)`,
                scan.width <= scanNatural + 2 && scan.width < row.width / 2);
            expectTrue('no-list: Scan is next to Pause at the right end of the row',
                scanX > rowX + row.width / 2 && pauseX - (scanX + scan.width) >= 0 &&
                pauseX - (scanX + scan.width) <= 10);
            expect('no-list: Scan and Pause have the same height',
                Math.round(scan.height), Math.round(pause.height));
        }
        for (const [name, count, bytes, card] of [
            ['1', 1, 108000000000, 'Removal list: 1 item, 108 GB'],
            ['950', 950, 108000000000, 'Removal list: 950 items, 108 GB'],
            ['99999', 99999, 999000000000, 'Removal list: 99999 items, 999 GB'],
        ]) {
            await showStatus({...list, pending_count: count, pending_bytes: bytes});
            await examine(name, [card, 'Scan', 'Pause']);
        }
        await showStatus({...list, state: 'paused'});
        await examine('950-paused', ['Removal list: 950 items, 108 GB', 'Scan', 'Resume']);
        await showStatus(list);
        await clickButton(driver, box, 'Scan');
        await examine('950-scan', ['Removal list: 950 items, 108 GB', 'Scan', 'Pause']);
        expectTrue('950-scan: the spinner shows', ind()._spinner.visible);
        await waitFor('the end of the scan', () => !ind()._scanning, 6000);
        // The widest row: the spinner and "Resume". The scan state is set
        // directly, because the scan of the fake is short.
        ind()._setScanning(true);
        try {
            await showStatus({...list, state: 'paused'});
            await examine('950-scan-paused', ['Removal list: 950 items, 108 GB', 'Scan', 'Resume']);
            await showStatus({...list, state: 'paused', pending_count: 99999, pending_bytes: 999000000000});
            await examine('99999-scan-paused', ['Removal list: 99999 items, 999 GB', 'Scan', 'Resume']);
        } finally {
            ind()._setScanning(false);
        }
    }],

    ['a usual image name of a recent row shows complete, a long name is cut in the middle, and the menu stays narrow',
        async driver => {
            const box = await openMenu(driver);
            const usual = 'docker.io/curlimages/curl:8.11.1';
            const long = 'docker.io/kyuz0/amd-strix-halo-toolboxes:rocm-10.0';
            const digest = `ghcr.io/team/${'lint'.repeat(20)}@sha256:`;
            await showStatus({recent: [usual, long, `${digest}${'0'.repeat(64)}`]
                .map(name => ({...ind()._status.recent[0], path: null, name}))});
            const names = [...descendants(box)].filter(actor =>
                actor.is_mapped() && actor.has_style_class_name?.('harava-recent-name'));
            expect('the names', names.map(name => name.text), [usual, long, `${digest}00000000`]);
            expect('the cut names', names.map(name => name.clutter_text.get_layout().is_ellipsized()),
                [false, true, true]);
            expect('a cut is in the middle', names.map(name => name.clutter_text.ellipsize),
                names.map(() => Pango.EllipsizeMode.MIDDLE));
            expectTrue(`the menu stays narrow: it is ${box.width} px wide`, box.width < 480);
            await shot(driver, 'menu-recent-names', ind().menu.actor);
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

    ...['dry-run', 'apply'].map(mode => [
        `below the target in ${mode} mode: the status card tells what to do and has no button`, async driver => {
            setScenario('below-target');
            setMode(mode);
            const box = await openMenu(driver);
            const card = ancestor(findLabel(box, 'Below target, 18 GB can be removed now'),
                actor => actor.has_style_class_name?.('harava-card'));
            findLabel(card, 'Scan makes the removal list. It removes nothing.');
            await shot(driver, `menu-below-target-${mode}`, ind().menu.actor);
            await showStatus({pending_count: 2, pending_bytes: 18228445184});
            findLabel(card, 'Examine the removal list, then remove the listed items.');
            expectListCard(box, 'Removal list: 2 items, 18 GB');
            expect('no button', isShown(card, actor => actor instanceof St.Button), false);
            await shot(driver, `menu-below-target-list-${mode}`, ind().menu.actor);
        }]),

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
        findLabel(box, /^Paused until \d\d:\d\d$|^Paused until \d+ \w{3} \d\d:\d\d$/);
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

    ['the header has the window button and the gear', async driver => {
        const box = await openMenu(driver);
        const header = find(box, 'the header', actor => actor.has_style_class_name?.('harava-header'));
        expect('buttons', [...descendants(header)].filter(actor => actor instanceof St.Button)
            .map(actor => actor.accessible_name), ['Open the window', 'Preferences']);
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
        findLabel(box, /^Harava is not installed\. Put the harava binary in PATH or in ~\/\.local\/bin\.$/);
    }],

    ['a newer JSON format asks for an update of the extension', async driver => {
        setScenario('future-version');
        await ind().refresh();
        const box = await openMenu(driver);
        findLabel(box, /has format version 2, but this extension knows version 1\. Update the extension\.$/);
    }],

    ['the menu opens the window at a page, and a second time uses the same window', async driver => {
        setScenario('dry-run');
        let window = null;
        for (const [select, page, read] of [
            [box => clickText(driver, box, 'Removal list: 2 items, 18 GB'), 'list', 'pending --json'],
            [box => clickButton(driver, box, 'Open the window'), 'suggestions', 'status'],
            [box => clickText(driver, box, /^Where is the rest\?/), 'usage', 'status'],
            [box => clickButton(driver, box, 'Show all'), 'list', 'pending --json'],
            [box => {
                // With removals in the recent rows, as in apply mode.
                setScenario('ok');
                return ind().refresh().then(() => sleep(300))
                    .then(() => clickButton(driver, box, 'Show all'));
            }, 'history', 'history --json --limit 2000'],
            [box => clickText(driver, box, /^Suggested removals/), 'suggestions', 'status'],
        ]) {
            const box = await openMenu(driver);
            writeFile(`${FAKE}/calls.log`, '');
            await select(box);
            expect(`${page}: the menu closes`, ind().menu.isOpen, false);
            const open = await waitFor('the window', () => listWindow(), 20000, 200);
            await waitFor(`${page}: the read`, () => calls().includes(read));
            await quiet();
            await waitFor(`${page}: the window has the focus`, () => global.display.focus_window === open);
            window ??= open;
            expectTrue(`${page}: the same window`, open === window);
            await sleep(500);
            await shot(driver, `window-${page}`, open.get_compositor_private());
        }
        expect('one window', listWindows().length, 1);
        expect('the application ID of the desktop entry', window.get_wm_class(), 'pet.repo.harava');
        expect('actions', actions().filter(line => !/^(pending|history) /.test(line)), []);
    }],

    ['the keyboard reaches the list card, and Enter opens the window at the list', async driver => {
        setScenario('dry-run');
        const box = await openMenu(driver);
        writeFile(`${FAKE}/calls.log`, '');
        const card = ancestor(findLabel(box, 'Removal list: 2 items, 18 GB'),
            actor => actor.has_style_class_name?.('harava-list'));
        const row = find(box, 'the button row', actor => actor.has_style_class_name?.('harava-actions'));
        const keyboard = Clutter.get_default_backend().get_default_seat()
            .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        const press = async key => {
            for (const state of [Clutter.KeyState.PRESSED, Clutter.KeyState.RELEASED])
                keyboard.notify_keyval(GLib.get_monotonic_time(), key, state);
            await sleep(200);
        };
        const focus = () => global.stage.get_key_focus();
        // Down moves from the top bar button into the menu, then down to the
        // button row.
        for (let i = 0; i < 20 && !row.contains(focus()); i++)
            await press(Clutter.KEY_Down);
        for (let i = 0; i < 3 && focus() !== card; i++)
            await press(Clutter.KEY_Left);
        expect('the key focus', describe(focus()), describe(card));
        await press(Clutter.KEY_Return);
        expect('the menu closes', ind().menu.isOpen, false);
        const window = await waitFor('the window', () => listWindow(), 20000, 200);
        await waitFor('the read of the list', () => calls().includes('pending --json'));
        await quiet();
        expect('the argument of the window', readFile(`/proc/${window.get_pid()}/cmdline`)
            .split('\0').filter(argument => argument).at(-1), 'list');
        expect('actions', actions().filter(line => line !== 'pending --json'), []);
    }],

    ['the window stays open when another window gets the focus, and after disable', async driver => {
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Open the window');
        await waitFor('the window', () => listWindow(), 20000, 200);
        await openMenu(driver);
        closeMenu();
        await clickButton(driver, await openMenu(driver), 'Preferences');
        await waitFor('the preferences window', () => prefsWindow(), 30000, 200);
        expectTrue('the window is open', listWindow());
        await setEnabled(false);
        expectTrue('the window is open after disable', listWindow());
        expectTrue('the preferences window is open after disable', prefsWindow());
        await setEnabled(true);
        await waitFor('the indicator', () => ind());
    }],

    ['the gear opens the preferences window', async driver => {
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Preferences');
        const window = await waitFor('the preferences window', () => prefsWindow(), 30000, 200);
        expect('the application of the preferences window', window.get_wm_class(), 'org.gnome.Shell.Extensions');
        await waitFor('the preferences window has the focus', () => global.display.focus_window === window);
        await waitFor('the config reads', () => calls().includes('config get') &&
            calls().includes('rule list --json'));
        await sleep(1000);
        const actor = window.get_compositor_private();
        await shot(driver, 'prefs-window', actor);
        expect('menu closed', ind().menu.isOpen, false);
    }],

    // GNOME Shell 46 opens no second preferences window while one is open.
    ['the gear and Settings bring a preferences window behind the window with the lists to the front', async driver => {
        await clickButton(driver, await openMenu(driver), 'Preferences');
        const prefs = await waitFor('the preferences window', () => prefsWindow(), 30000, 200);
        await clickButton(driver, await openMenu(driver), 'Open the window');
        const window = await waitFor('the window', () => listWindow(), 20000, 200);
        for (const [name, open] of [
            ['the gear', async () => clickButton(driver, await openMenu(driver), 'Preferences')],
            ['Settings', async () => clickText(driver, await openContextMenu(driver), 'Settings')],
        ]) {
            Main.activateWindow(window);
            await waitFor(`${name}: the window has the focus`, () => global.display.focus_window === window);
            await open();
            await waitFor(`${name}: the preferences window has the focus`,
                () => global.display.focus_window === prefs);
            expect(`${name}: one preferences window`, global.get_window_actors()
                .filter(actor => actor.meta_window.get_title() === 'Harava').length, 1);
        }
    }],

    ['the secondary button opens a menu with Scan, Settings, About and Quit', async driver => {
        const box = await openContextMenu(driver);
        expect('the items', shownTexts(box).map(actor => actor.text), ['Scan', 'Settings', 'About', 'Quit']);
        expect('the other menu is closed', ind().menu.isOpen, false);
        expectTrue('the top bar button is active', ind().has_style_pseudo_class('active'));
        await shot(driver, 'context-menu', ind()._contextMenu.actor);
        await clickText(driver, box, 'Scan');
        await waitForCall('clean --dry-run');
        expect('the context menu closes', ind()._contextMenu.isOpen, false);
        expect('the top bar button is not active', ind().has_style_pseudo_class('active'), false);
        expect('actions', actions(), ['clean --dry-run']);
    }],

    ['a pointer that comes from the menu of a different button opens the menu, not the context menu', async driver => {
        const other = Main.panel.statusArea.dateMenu;
        await openMenu(driver);
        for (const [button, open] of [[other, [false, false, true]], [ind(), [true, false, false]]]) {
            await movePointer(driver, button);
            expect('the open menus', [ind().menu, ind()._contextMenu, other.menu].map(menu => menu.isOpen), open);
        }
        closeMenu();
        await sleep(300);
        await openContextMenu(driver);
        await movePointer(driver, other);
        await movePointer(driver, ind());
        expect('only the context menu is open', [ind().menu.isOpen, ind()._contextMenu.isOpen], [false, true]);
    }],

    ['Scan of the context menu does not start a second scan', async driver => {
        const first = await openContextMenu(driver);
        await clickText(driver, first, 'Scan');
        await waitFor('the call clean --dry-run', () => calls().includes('clean --dry-run'));
        const box = await openContextMenu(driver);
        expect('the item is not sensitive', find(box, 'the scan item', actor =>
            actor.has_style_class_name?.('popup-menu-item')).reactive, false);
        closeMenu();
        await waitFor('the end of the scan', () => !ind()._scanning, 6000);
        await quiet();
        expect('actions', actions(), ['clean --dry-run']);
        expect('messages', messages(), [['done', 'The scan is done. Nothing was removed.']]);
        expectTrue('the dot on the icon', markerShown());
        findLabel(await openContextMenu(driver), 'Scan');
    }],

    ['Settings of the context menu opens the preferences window', async driver => {
        await clickText(driver, await openContextMenu(driver), 'Settings');
        await waitFor('the preferences window', () => prefsWindow(), 30000, 200);
        expect('the context menu closes', ind()._contextMenu.isOpen, false);
        await sleep(1000);
    }],

    ['About of the context menu shows the version and opens the project page', async driver => {
        // The sandbox has no web browser: the test records the URI.
        const launch = Gio.AppInfo.launch_default_for_uri_async;
        const opened = [];
        Gio.AppInfo.launch_default_for_uri_async = uri => opened.push(uri);
        try {
            const box = await openContextMenu(driver);
            await clickText(driver, box, 'About');
            await waitFor('the version', () => isShown(box, isLabel('Version v0.1.0')));
            await shot(driver, 'context-menu-about', ind()._contextMenu.actor);
            await clickText(driver, box, 'View on GitHub');
            expect('the opened pages', opened, ['https://github.com/pre/harava/']);
            expect('the context menu closes', ind()._contextMenu.isOpen, false);
            expect('actions', actions(), []);
        } finally {
            Gio.AppInfo.launch_default_for_uri_async = launch;
        }
    }],

    ['Quit with no window disables the extension, and enable adds it again', async driver => {
        await clickText(driver, await openContextMenu(driver), 'Quit');
        await waitFor('the extension is off', () => extensionState() === ExtensionState.INACTIVE);
        expect('no indicator', ind(), null);
        expect('no question', shellDialogs().length, 0);
        expect('actions', actions(), []);
        await setEnabled(true);
        await waitFor('the status', () => ind() && panelLabel().text === '31%');
    }],

    ['Quit closes the window and the preferences window, and disables the extension', async driver => {
        await clickButton(driver, await openMenu(driver), 'Open the window');
        const window = await waitFor('the window', () => listWindow(), 20000, 200);
        const pid = window.get_pid();
        await clickButton(driver, await openMenu(driver), 'Preferences');
        await waitFor('the preferences window', () => prefsWindow(), 30000, 200);
        await clickText(driver, await openContextMenu(driver), 'Quit');
        await waitFor('the extension is off', () => extensionState() === ExtensionState.INACTIVE);
        expect('no question', shellDialogs().length, 0);
        await waitFor('the windows close', () => !listWindow() && !prefsWindow());
        await waitFor('the process of the window ends', () => processEnded(pid));
        expect('actions', actions().filter(line => !/^(--version|config get|rule list)/.test(line)), []);
        await setEnabled(true);
        await waitFor('the status', () => ind() && panelLabel().text === '31%');
    }],

    ['Quit asks when the window does not answer, and closes also a window of older code, which has no action quit', async driver => {
        // The application ID of the window, with no actions.
        const process = Gio.Subprocess.new(['gjs', '-c', `
            imports.gi.versions.Gtk = '4.0';
            const {Gio, Gtk} = imports.gi;
            const app = new Gtk.Application({application_id: 'pet.repo.harava', flags: Gio.ApplicationFlags.DEFAULT_FLAGS});
            app.connect('activate', () => new Gtk.ApplicationWindow({application: app, title: 'Harava disk cleaner'}).present());
            app.run([]);
        `], Gio.SubprocessFlags.NONE);
        await waitFor('the window', () => listWindow(), 20000, 200);
        // A stopped process does not answer, as a window that runs a long task.
        process.send_signal(SIGSTOP);
        try {
            await clickText(driver, await openContextMenu(driver), 'Quit');
            await waitFor('the question', () => shellDialogs().length === 1, 5000);
            await sleep(500);
            const [content] = shellDialogs()[0].contentLayout.get_children();
            expect('the question', [content.title, content.description], ['Stop the removal?',
                'The Harava window does not answer. It can remove files now. Quit stops the removal in the middle. ' +
                'An item can stay partly removed, and the history can miss items that the removal removed.']);
            await clickButton(driver, shellDialogs()[0], 'Cancel');
            await waitFor('the question closes', () => shellDialogs().length === 0);
        } finally {
            process.send_signal(SIGCONT);
        }
        expect('Cancel keeps the window and the extension',
            [Boolean(listWindow()), extensionState()], [true, ExtensionState.ACTIVE]);

        // The window answers that it has no action removing.
        await clickText(driver, await openContextMenu(driver), 'Quit');
        await waitFor('the extension is off', () => extensionState() === ExtensionState.INACTIVE);
        expect('no question', shellDialogs().length, 0);
        await waitFor('the window closes', () => !listWindow());
        await waitFor('the process of the window ends', () => processEnded(Number(process.get_identifier())));
        await setEnabled(true);
        await waitFor('the status', () => ind() && panelLabel().text === '31%');
    }],

    ['a start of the window adds the icon again after Quit, and after a disable when the window is open', async driver => {
        // As the desktop entry, which a launcher starts.
        const start = () => Gio.AppInfo.create_from_commandline(
            `gjs -m "${EXTENSIONS_DIR}/${UUID}/window/main.js"`, 'harava', Gio.AppInfoCreateFlags.NONE)
            .launch([], global.create_app_launch_context(0, -1));
        for (const [name, turnOff] of [
            ['Quit', async () => clickText(driver, await openContextMenu(driver), 'Quit')],
            ['an open window', () => Main.extensionManager.disableExtension(UUID)],
        ]) {
            await turnOff();
            await waitFor(`${name}: the extension is off`, () => extensionState() === ExtensionState.INACTIVE);
            start();
            await waitFor(`${name}: the window`, () => listWindow(), 20000, 200);
            await waitFor(`${name}: the extension is active`, () => extensionState() === ExtensionState.ACTIVE);
            await waitFor(`${name}: the status`, () => ind() && panelLabel().text === '31%');
        }
        expect('one window', listWindows().length, 1);
    }],

    ['disable removes the indicator, and enable adds it again', async () => {
        await setEnabled(false);
        expect('no indicator', ind(), null);
        await setEnabled(true);
        await waitFor('the indicator', () => ind());
        await waitFor('the status', () => panelLabel().text === '31%');
    }],

    ['disable during a scan lets the scan run to its end, then stops cleanly', async driver => {
        const box = await openMenu(driver);
        await clickButton(driver, box, 'Scan');
        await waitFor('the call clean --dry-run', () => calls().includes('clean --dry-run'));
        await setEnabled(false);
        const output = await waitFor('the end of the scan', () => readFile(`${FAKE}/output.log`), 6000);
        expect('the pipes of the scan stay open', output, 'clean: output written\n');
        await sleep(300);
        expect('no status read after disable', calls(), ['status', 'clean --dry-run']);
        await setEnabled(true);
        await waitFor('the status', () => ind() && panelLabel().text === '31%');
        expect('no scan runs', ind()._scanning, false);
    }],

    ['install-replace replaces the code and the style of the menu, two times', async driver => {
        for (const [title, width] of [['harava two', 222], ['harava three', 333]]) {
            await replaceExtension('stylesheet.css', text => `${text}.harava-title { width: ${width}px; }\n`);
            const output = await replaceExtension('indicator.js', text =>
                text.replace(/label\('[Hh]arava[^']*', 'harava-title'\)/, `label('${title}', 'harava-title')`));
            expectTrue(`the output tells the replacement: ${output}`, /^The extension is replaced\./m.test(output));
            expect('state', extensionState(), ExtensionState.ACTIVE);
            const box = await openMenu(driver);
            expect('the new style', findLabel(box, title).get_theme_node().get_width(), width);
            closeMenu();
        }
        const entry = readFile(`${TEST_DIR}/data/applications/pet.repo.harava.desktop`);
        expectTrue(`the desktop entry starts the window: ${entry}`,
            entry.includes(`Exec=gjs -m "${EXTENSIONS_DIR}/${UUID}/window/main.js"`));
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

    ['after disable and enable, the menu has no message', async () => {
        setScenario('below-target');
        await ind().refresh();
        await waitForCall('scan');
        expect('messages', messages().length, 1);
        await setEnabled(false);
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
