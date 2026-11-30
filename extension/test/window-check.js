// Checks the window of extension/window/ with the fake harava.
// run-shell-test.sh runs it in the test sandbox, on the display of the
// headless test shell, with the files of the package. It calls the harava in
// PATH, thus it refuses to run without HARAVA_SANDBOX=1, which only the
// sandbox sets.
//
//   gjs -m window-check.js EXTENSION_DIR
import Adw from 'gi://Adw?version=1';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Graphene from 'gi://Graphene';
import Gtk from 'gi://Gtk?version=4.0';
import System from 'system';

if (GLib.getenv('HARAVA_SANDBOX') !== '1' || ARGV.length !== 1) {
    printerr('window-check.js runs only in the test sandbox. Use `just ext-test`.');
    System.exit(2);
}

const {HaravaApplication} = await import(`file://${ARGV[0]}/window/app.js`);
const FAKE = GLib.getenv('HARAVA_FAKE_STATE');
const SHELL_FAKE = `${GLib.getenv('HARAVA_TEST_DIR')}/fake`;

// IDs in fixtures/status.json and fixtures/pending.json.
const VOLUME = '6f1c2a9e0b7d4e35';
const GROUP = '3240e10a2d591cd1';
const MEMBERS = '1a2b3c4d5e6f7081 9e8d7c6b5a4f3021';
const SCRATCH = '4d3c2b1a09f8e7d6';
const PLAN = '5e2f8c1a9b7d4630';
const TEMPORARY = '0d9c8b7a6f5e4d3c';
const WORKTREES = '0a1b2c3d4e5f6071 1b2c3d4e5f607182';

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
    return button.label ?? button.child?.label;
}

// The row of a list, from its name: the parent of the row content.
function row(root, name) {
    for (let parent = find(root, `the row ${name}`, isLabel(name)); parent; parent = parent.get_parent()) {
        if (parent.get_css_name() === 'row')
            return parent;
    }
    throw new Error(`not in a row: ${name}`);
}

function rowNames(root) {
    return [...widgets(root)].filter(widget => widget instanceof Gtk.Label && widget.get_mapped() &&
        widget.has_css_class('heading')).map(widget => widget.label);
}

function buttons(root) {
    return [...widgets(root)].filter(widget => widget instanceof Gtk.Button && widget.get_mapped() &&
        buttonText(widget));
}

function click(root, text) {
    const button = buttons(root).find(widget => buttonText(widget) === text);
    if (!button)
        throw new Error(`no button ${text}`);
    if (!button.is_sensitive())
        throw new Error(`the button ${text} is not sensitive`);
    button.emit('clicked');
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
        for (const name of ['plan_id', 'busy', 'slow', 'output.log', 'config.json'])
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
        title: dialog().heading,
        buttons: buttons(dialog()).map(buttonText),
    });

    // Suggestions.
    let root = await open('layout', 'suggestions');
    expect('the suggestions show', rowNames(root), ['myapp-cache', 'myapp-* (2)', 'build-scratch',
        'localhost/example-image-with-a-long-name:latest', 'kind cluster example']);
    const places = new Map();
    for (const name of rowNames(root)) {
        const content = row(root, name);
        for (const button of buttons(content)) {
            const text = buttonText(button);
            expect(`the text of ${text} of ${name} is complete`, button.child.get_layout().is_ellipsized(), false);
            const [, point] = button.compute_point(content, new Graphene.Point({x: 0, y: 0}));
            const column = text.replace(/ all$/, '');
            const place = [point.x, point.y, button.get_width()].map(Math.round);
            places.set(column, [...places.get(column) ?? [], JSON.stringify(place)]);
        }
    }
    expect('a button has the same place in each row',
        [...places].map(([column, all]) => [column, all.length, new Set(all).size]),
        [['Remove', 4, 1], ['Keep 7d', 5, 1], ['Keep', 5, 1], ['Open', 2, 1]]);
    expect('the row of a kind cluster has no removal and shows the command',
        [buttons(row(root, 'kind cluster example')).map(buttonText),
            shows(root, 'kind delete cluster --name example')], [['Keep 7d', 'Keep'], true]);

    root = await open('ok', 'suggestions');
    click(row(root, 'myapp-* (2)'), 'Remove all');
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
    click(row(root, 'myapp-* (2)'), 'Remove all');
    await waitForDialog();
    await answer('Remove these 2');
    await waitForCall(`remove ${MEMBERS}`);
    expect('remove a group one time', actions(), [`remove ${MEMBERS}`]);
    expect('the end of the removal shows', shows(root, 'The removal of 2 items is done.'), true);
    await waitFor('the menu reads the status', () => readFile(`${SHELL_FAKE}/calls.log`).includes('status'));

    await open('ok', 'suggestions');
    click(row(root, 'myapp-* (2)'), 'Remove all');
    await waitForDialog();
    await answer('Remove now and later');
    await waitForCall(`remove --standing ${GROUP} ${MEMBERS}`);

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
    expect('a group with an item that harava cannot remove has no removal',
        buttons(group).map(buttonText), ['Keep 7d', 'Keep all', 'Open']);
    expect('it tells why', [shows(group, 'harava cannot remove 1 of these 2 items.'),
        shows(group, /^feature-b: git -C /)], [true, true]);
    click(group, 'Keep all');
    await waitForDialog();
    await answer('Keep these 2');
    await waitForCall(`keep ${WORKTREES}`);

    root = await open('many', 'suggestions');
    expect('a long list has all rows', current()._pages.get('suggestions').view.list.length, 34);
    click(row(root, 'run-* (120)'), 'Remove all');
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

    // Dry run.
    const summary = 'Dry run: 2 items, 18 GB would be removed';
    root = await open('dry-run', 'dry-run');
    expect('the plan shows, the largest first', [shows(root, summary), rowNames(root)],
        [true, ['/home/user/.cache/go-build', '/home/user/tmp/tmpk2j4h1x9']]);
    click(root, 'Remove all');
    await waitForDialog();
    expect('the approval asks', question(), {title: 'Remove 2 items, 18 GB?', buttons: ['Cancel', 'Remove 18 GB']});
    await answer('Cancel');
    await quiet();
    expect('Cancel approves nothing', actions(), []);
    click(root, 'Remove all');
    await waitForDialog();
    await answer('Remove 18 GB');
    await waitForCall(`approve --plan ${PLAN}`);

    // One entry. The plan is new when the command runs.
    await open('dry-run', 'dry-run');
    expect('the buttons of a plan entry', buttons(row(root, '/home/user/tmp/tmpk2j4h1x9')).map(buttonText),
        ['Remove', 'Open']);
    expect('a plan entry shows its proof', shows(root, 'the name matches tmp followed by 8 characters'), true);
    click(row(root, '/home/user/tmp/tmpk2j4h1x9'), 'Remove');
    await waitForDialog();
    expect('the removal of one entry asks', question(),
        {title: 'Remove /home/user/tmp/tmpk2j4h1x9, 1.0 GB?', buttons: ['Cancel', 'Remove this item']});
    await answer('Cancel');
    await quiet();
    expect('Cancel removes no entry', actions(), []);
    click(row(root, '/home/user/tmp/tmpk2j4h1x9'), 'Remove');
    await waitForDialog();
    writeFake('plan_id', 'feedfacecafebeef');
    await answer('Remove this item');
    await waitForCall(`approve --plan feedfacecafebeef --only ${TEMPORARY}`);
    expect('only one command', actions(), [`approve --plan feedfacecafebeef --only ${TEMPORARY}`]);
    expect('the result of harava shows', shows(root, `Skipped ${TEMPORARY}: fake harava`), true);

    await open('dry-run', 'dry-run');
    click(root, 'Remove all and turn on automatic removal');
    await waitForDialog();
    await answer('Remove 18 GB');
    await waitForCall(`approve --plan ${PLAN} --apply`);

    await open('dry-run', 'dry-run');
    click(root, 'Remove all');
    await waitForDialog();
    writeFake('plan_id', 'feedfacecafebeef');
    await current().reload();
    await answer('Remove 18 GB');
    await waitForCall(`approve --plan ${PLAN}`);
    expect('a plan that a new dry run replaced is refused',
        shows(root, /^the pending plan is feedfacecafebeef, not /), true);

    root = await open('dry-run', 'dry-run');
    writeFake('plan_id', 'missing');
    await current().reload();
    expect('a plan with no ID has no approval', [shows(root, /thus the window cannot approve it\. Update harava\.$/),
        buttons(root).some(button => /^Remove/.test(buttonText(button)))], [true, false]);
    writeFake('plan_id', 'null');
    await current().reload();
    expect('no plan', [shows(root, 'The dry run list is empty'), shows(root, summary)], [true, false]);
    GLib.unlink(`${FAKE}/plan_id`);

    // Where is the rest?
    root = await open('ok', 'usage');
    expect('the usage shows', rowNames(root), ['Podman volumes', 'Podman images', '/home/user/.cache',
        '/home/user/.cache/example-tool']);
    expect('podman has no buttons', buttons(row(root, 'Podman volumes')).length, 0);
    click(row(root, '/home/user/.cache'), 'Add as path');
    await waitForDialog();
    expect('a new path asks', question().title, 'Add /home/user/.cache as a cleaning path?');
    await answer('Add');
    await waitForCall('root add --policy suggest-only -- /home/user/.cache');

    // History.
    root = await open('ok', 'history');
    expect('the history', [shows(root, 'The newest 6 removals'), shows(root, '/home/user/tmp/myapp-target')],
        [true, true]);

    // The test driver owns org.freedesktop.FileManager1 on the sandbox bus
    // and records the calls.
    const fileManagerCalls = () => new Promise(resolve => Gio.DBus.session.call('org.gnome.Shell',
        '/org/gnome/Shell/Extensions/HaravaTest', 'org.gnome.Shell.Extensions.HaravaTest', 'Eval',
        new GLib.Variant('(s)', ['return ext.fileManagerCalls']), null, Gio.DBusCallFlags.NONE, -1, null,
        (connection, result) => resolve(JSON.parse(connection.call_finish(result).deepUnpack()[0]).result)));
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

    // The window closes while a removal runs: the removal runs to its end.
    root = await open('ok', 'suggestions');
    writeFake('slow', '');
    click(row(root, 'myapp-cache'), 'Remove');
    await waitForDialog();
    await answer('Remove this item');
    await waitFor('the removal starts', () => actions().includes(`remove ${VOLUME}`));
    expect('the spinner shows during the removal', current()._spinner.spinning, true);
    window().close();
    await sleep(200);
    expect('the window is closed', app._current, null);
}

Adw.init();
const app = new HaravaApplication();
const finished = app.runAsync(['window-check', 'suggestions']);
try {
    await waitFor('the window', () => app._current);
    await runChecks(app);
} catch (error) {
    failures++;
    print(`FAIL ${error.message}\n${error.stack}`);
    app._current?.window.close();
}
await finished;
expect('the application waits for the end of the removal', readFile(`${FAKE}/output.log`), 'remove: output written\n');
print(failures === 0 ? 'window check: all passed' : `window check: ${failures} failed`);
System.exit(failures === 0 ? 0 : 1);
