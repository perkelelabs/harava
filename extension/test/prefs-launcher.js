// Opens the preferences window of the extension with the window class of
// GNOME Shell 46 (ExtensionPrefsDialog of the org.gnome.Shell.Extensions
// service), so that prefs.js runs as in a real session. run-shell-test.sh
// runs it in the test sandbox, on the display of the headless test shell.
// It calls the harava that is in PATH, thus it refuses to run without
// HARAVA_SANDBOX=1, which only the sandbox sets.
//
//   gjs -m prefs-launcher.js [--check] EXTENSION_DIR
//
// With --check, it changes settings as a person does, checks the calls in
// the log of the fake harava ($HARAVA_FAKE_STATE/calls.log), prints one line
// for each check, closes the window and exits with 1 when a check fails.
import Adw from 'gi://Adw?version=1';
import Gio from 'gi://Gio';
import GIRepository from 'gi://GIRepository';
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk?version=4.0';
import System from 'system';

if (GLib.getenv('HARAVA_SANDBOX') !== '1') {
    printerr('prefs-launcher.js runs only in the test sandbox (HARAVA_SANDBOX=1): ' +
        'it calls the harava in PATH. Use `just ext-test`.');
    System.exit(2);
}

// The base class of prefs.js needs the Shew typelib and the code of the
// org.gnome.Shell.Extensions service.
GIRepository.Repository.prepend_search_path('/usr/lib/gnome-shell/girepository-1.0');
Gio.Resource.load('/usr/share/gnome-shell/org.gnome.Shell.Extensions.src.gresource')._register();
const {ExtensionPrefsDialog} = await import(
    'resource:///org/gnome/Shell/Extensions/js/extensionPrefsDialog.js');

const args = [...ARGV];
const check = args[0] === '--check';
if (check)
    args.shift();
if (args.length !== 1) {
    printerr('usage: gjs -m prefs-launcher.js [--check] EXTENSION_DIR');
    System.exit(2);
}
const dir = Gio.File.new_for_path(args[0]);
const metadata = JSON.parse(new TextDecoder().decode(dir.get_child('metadata.json').load_contents(null)[1]));
const extension = {uuid: metadata.uuid, dir, path: dir.get_path(), metadata};
const FAKE = GLib.getenv('HARAVA_FAKE_STATE');
const PAGES = ['paths', 'exceptions', 'limits', 'volumes', 'mode', 'about'];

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

function readFile(name) {
    try {
        return new TextDecoder().decode(GLib.file_get_contents(`${FAKE}/${name}`)[1]);
    } catch {
        return '';
    }
}

function calls() {
    return readFile('calls.log').split('\n').filter(line => line);
}

// Changes the config of the fake, as a change from outside the window does.
function editConfig(edit) {
    const config = JSON.parse(readFile('config.json'));
    edit(config);
    GLib.file_set_contents(`${FAKE}/config.json`, JSON.stringify(config));
}

// Makes the history file, and an application for it that writes the path of
// the file to the file "opened".
function makeHistoryFile() {
    const directory = `${GLib.get_user_state_dir()}/harava`;
    const history = `${directory}/history.jsonl`;
    GLib.mkdir_with_parents(directory, 0o755);
    GLib.file_set_contents(history, '{"name":"example"}\n');
    const opener = `${FAKE}/opener`;
    GLib.file_set_contents(opener, `#!/bin/sh\nprintf %s "$1" > "${FAKE}/opened"\n`);
    GLib.chmod(opener, 0o755);
    const applications = `${GLib.get_user_data_dir()}/applications`;
    GLib.mkdir_with_parents(applications, 0o755);
    GLib.file_set_contents(`${applications}/harava-test.desktop`, '[Desktop Entry]\nType=Application\n' +
        `Name=harava test\nExec=${opener} %f\nMimeType=text/plain;\n`);
    GLib.file_set_contents(`${GLib.get_user_config_dir()}/mimeapps.list`,
        '[Default Applications]\ntext/plain=harava-test.desktop\n');
    return history;
}

function clearCalls() {
    GLib.file_set_contents(`${FAKE}/calls.log`, '');
}

// The log: the change, then the two reads of load() in a fixed order. The
// two reads run at the same time, so their order in the log can change.
function changeThenReads() {
    const [change, ...reads] = calls();
    return [change, ...reads.sort()];
}

// Waits for a call, then for the read of the config that follows a change.
async function waitForCall(line, reload) {
    await waitFor(`the call "harava ${line}"`, () => calls().includes(line));
    if (reload)
        await waitFor('the new read of the config', () => calls().includes('rule list --json'));
    await sleep(300);
}

function* widgets(root) {
    for (let child = root.get_first_child(); child; child = child.get_next_sibling()) {
        yield child;
        yield* widgets(child);
    }
}

function find(root, what, predicate) {
    const widget = [...widgets(root)].find(predicate);
    if (!widget)
        throw new Error(`not found: ${what}`);
    return widget;
}

function page(window, name) {
    return find(window, `the page ${name}`, w => w instanceof Adw.PreferencesPage && w.name === name);
}

// The pages that prefs.js added. Adw.PreferencesWindow also has an internal
// page in a Gtk.Stack.
function pageNames(window) {
    return [...widgets(window)]
        .filter(w => w instanceof Adw.PreferencesPage && w.get_parent() instanceof Adw.ViewStack)
        .map(w => w.name);
}

function row(root, title) {
    return find(root, `the row ${title}`, w => w instanceof Adw.PreferencesRow && w.title === title);
}

function hasRow(root, title) {
    return [...widgets(root)].some(w => w instanceof Adw.PreferencesRow && w.title === title);
}

// The toast that the window shows now.
function hasToast(window, pattern) {
    return [...widgets(window)].some(w => w instanceof Gtk.Label && pattern.test(w.label));
}

function rowButton(root, title, label) {
    return find(row(root, title), `the button ${label}`, w => w instanceof Gtk.Button && w.label === label);
}

function tryAgain(errorRow) {
    find(errorRow, 'the button Try again', w => w instanceof Gtk.Button && w.label === 'Try again')
        .emit('clicked');
}

async function runChecks(window) {
    // The fake starts with the scenario "error".
    const error = find(page(window, 'error'), 'the error row', w =>
        w instanceof Adw.PreferencesRow && w.title.endsWith(': cannot read the state files: ' +
            'permission denied (fake error)'));
    expect('the error page shows the message of harava', error.title.startsWith('harava '), true);
    expect('no harava version while harava fails',
        row(page(window, 'about'), 'Harava version').subtitle, 'unknown');

    // The pages show the fixture config with one kept image, which the
    // checks of "Kept images" remove.
    const fixtureConfig = JSON.parse(readFile('config.json'));
    fixtureConfig.keep_images = ['fedora:44'];

    // A config that the pages cannot show gives the error page, not the
    // loading page.
    GLib.file_set_contents(`${FAKE}/scenario`, 'ok');
    GLib.file_set_contents(`${FAKE}/config.json`, '{}');
    tryAgain(error);
    const pageError = await waitFor('the error page for a config with no roots', () =>
        [...widgets(window)].find(w => w instanceof Adw.PreferencesRow && w.title === 'config.roots is undefined'));
    expect('a config with no roots shows the error page', pageNames(window), ['error', 'about']);

    GLib.file_set_contents(`${FAKE}/config.json`, JSON.stringify(fixtureConfig));
    tryAgain(pageError);
    await waitFor('the pages', () => PAGES.every(name => pageNames(window).includes(name)));
    expect('pages', pageNames(window), PAGES);

    const about = page(window, 'about');
    expect('the About page shows the version of the extension',
        row(about, 'Extension version').subtitle, '0.1.0');
    await waitFor('the version of harava', () => row(about, 'Harava version').subtitle === 'v0.1.0');
    clearCalls();
    rowButton(about, 'History file', 'Show history file').emit('clicked');
    await waitFor('a toast for the missing file', () => hasToast(window, /^There is no history file yet\./));
    expect('the history file needs no call of harava', calls(), []);

    const history = makeHistoryFile();
    rowButton(about, 'History file', 'Show history file').emit('clicked');
    await waitFor('the default application opens the history file', () => readFile('opened') === history);

    const limits = page(window, 'limits');
    expect('age limits show the config', [
        row(limits, 'Temporary files').value,
        row(limits, 'Unknown items').value,
        row(limits, 'Dangling images').value,
        row(limits, 'Images with a registry digest').value,
    ], [1, 14, 7, 14]);
    const ages = find(limits, 'the age limits', w =>
        w instanceof Adw.PreferencesGroup && w.title === 'Age limits in days');
    expect('one row for each age limit of the config',
        [...widgets(ages)].filter(w => w instanceof Adw.SpinRow).length,
        Object.keys(JSON.parse(readFile('config.json')).age_days).length);
    expect('the target shows the config', row(limits, 'Free space target in percent').value, 15);
    expect('the build output age of a root shows the config',
        row(row(page(window, 'paths'), '~/src/worktrees'), 'Build output age in days').value, 5);

    clearCalls();
    row(page(window, 'volumes'), 'Build output').active = true;
    await waitForCall('config set volume_classes.build_output "auto"', false);
    expect('the switch changes the volume class', JSON.parse(readFile('config.json')).volume_classes.build_output, 'auto');

    clearCalls();
    row(page(window, 'limits'), 'Temporary files').value = 3;
    await waitForCall('config set age_days.temporary 3', false);

    clearCalls();
    row(row(page(window, 'paths'), '~/tmp'), 'Policy').selected = 3;
    await waitForCall('config set roots.0.policy "suggest-only"', false);

    clearCalls();
    rowButton(page(window, 'exceptions'), 'example-dataset', 'Cancel').emit('clicked');
    await waitForCall('unkeep a1b2c3d4e5f60718', true);
    expect('Cancel of a keep decision reads the config again', changeThenReads(),
        ['unkeep a1b2c3d4e5f60718', 'config get', 'rule list --json']);

    const keeps = find(page(window, 'exceptions'), 'the group Keep decisions',
        w => w instanceof Adw.PreferencesGroup && w.title === 'Keep decisions');
    expect('a group decision is one row with the count of its members',
        [[...widgets(keeps)].filter(w => w instanceof Adw.ActionRow).map(w => w.title),
            row(keeps, '12 items in ~/tmp').subtitle],
        [['example-dataset', 'example-volume', '12 items in ~/tmp'], '/home/user/tmp · a group of 12 items · always']);
    clearCalls();
    rowButton(keeps, '12 items in ~/tmp', 'Cancel').emit('clicked');
    await waitForCall('unkeep c3d4e5f607182930', true);
    expect('Cancel of a group decision runs unkeep with its ID', calls()[0], 'unkeep c3d4e5f607182930');

    clearCalls();
    rowButton(page(window, 'exceptions'), 'Keep unknown items: work files', 'Cancel').emit('clicked');
    await waitForCall('rule cancel 7e6d5c4b3a291807', true);

    expect('the kept images show the config', hasRow(page(window, 'exceptions'), 'fedora:44'), true);
    clearCalls();
    const addImage = row(page(window, 'exceptions'), 'Add an image name or ID, for example fedora:44');
    addImage.text = ' quay.io/example/tool ';
    addImage.emit('apply');
    const added = 'config set keep_images ["fedora:44","quay.io/example/tool"]';
    await waitForCall(added, true);
    expect('Add reads the list, then sets the new list', calls().slice(0, 2),
        ['config get keep_images', added]);
    expect('the new image shows after the change', hasRow(page(window, 'exceptions'), 'quay.io/example/tool'), true);

    clearCalls();
    rowButton(page(window, 'exceptions'), 'fedora:44', 'Remove').emit('clicked');
    await waitForCall('config set keep_images ["quay.io/example/tool"]', true);
    expect('the removed image is gone', hasRow(page(window, 'exceptions'), 'fedora:44'), false);

    clearCalls();
    const add = row(page(window, 'paths'), 'Add a path, for example ~/src/worktrees');
    add.text = '~/src/new';
    add.emit('apply');
    await waitForCall('root add --policy suggest-only -- ~/src/new', true);
    expect('the new path shows after the change', hasRow(page(window, 'paths'), '~/src/new'), true);

    // A typed path that starts with "-" goes to harava as a path, not as an
    // option. harava refuses it, because it is not absolute.
    clearCalls();
    const addDash = row(page(window, 'paths'), 'Add a path, for example ~/src/worktrees');
    addDash.text = '--policy=all';
    addDash.emit('apply');
    await waitForCall('root add --policy suggest-only -- --policy=all', true);
    expect('harava gets the dash path as a path', hasToast(window, /: --policy=all is not an absolute path/), true);

    clearCalls();
    rowButton(row(page(window, 'paths'), '~/src/worktrees'), 'Remove this path', 'Remove').emit('clicked');
    await waitForCall('root remove ~/src/worktrees', true);
    expect('the removed path is gone', hasRow(page(window, 'paths'), '~/src/worktrees'), false);

    clearCalls();
    const mode = page(window, 'mode');
    const modeCheck = title => find(row(mode, title), `the check button ${title}`, w => w instanceof Gtk.CheckButton);
    expect('the mode shows the config', [modeCheck('Off (dry run)').active, modeCheck('On (apply)').active],
        [true, false]);
    expect('the page tells that the buttons work in the same way', find(mode, 'the group Automatic removal',
        w => w instanceof Adw.PreferencesGroup && w.title === 'Automatic removal').description,
    'The buttons of the menu and the window work in the same way in the two modes: ' +
        'they remove only what you select and confirm in a question.');
    expect('the page tells the state of the timer', row(mode, 'Timer').subtitle,
        'Unknown: systemd does not answer.');
    modeCheck('On (apply)').active = true;
    await waitForCall('config set mode "apply"', false);
    expect('only one mode change', calls(), ['config set mode "apply"']);

    clearCalls();
    GLib.file_set_contents(`${FAKE}/busy`, '');
    rowButton(page(window, 'exceptions'), 'example-volume', 'Cancel').emit('clicked');
    await waitForCall('unkeep b2c3d4e5f6071829', true);
    GLib.unlink(`${FAKE}/busy`);
    expect('a refused change reads the config again', changeThenReads(),
        ['unkeep b2c3d4e5f6071829', 'config get', 'rule list --json']);
    expect('a toast shows the message of harava', hasToast(window, /another harava run is active$/), true);

    // `config set` also takes the run lock. After the refused change, the
    // window shows the real value again.
    clearCalls();
    GLib.file_set_contents(`${FAKE}/busy`, '');
    row(page(window, 'volumes'), 'Go build cache').active = true;
    await waitForCall('config set volume_classes.go_cache "auto"', true);
    GLib.unlink(`${FAKE}/busy`);
    expect('a refused config set reads the config again', changeThenReads(),
        ['config set volume_classes.go_cache "auto"', 'config get', 'rule list --json']);
    expect('the switch shows the real value again', row(page(window, 'volumes'), 'Go build cache').active, false);
    expect('a toast shows the refused config set',
        hasToast(window, /^harava config set volume_classes\.go_cache "auto": another harava run is active$/), true);

    // A root change finds the index of the root by its path in the config
    // at the time of the change, not in the config that the window read.
    // The window shows ~/tmp and ~/src/new.
    editConfig(config => config.roots.unshift({path: '~/added-later', policy: 'all', build_output_age_days: null}));
    clearCalls();
    row(row(page(window, 'paths'), '~/src/new'), 'Policy').selected = 0;
    await waitForCall('config set roots.2.policy "all"', false);
    expect('a policy change reads the roots, then sets the root with the path', calls(),
        ['config get roots', 'config set roots.2.policy "all"']);
    expect('the policy of the path changes', JSON.parse(readFile('config.json')).roots[2],
        {path: '~/src/new', policy: 'all', build_output_age_days: null});

    editConfig(config => {
        config.roots = config.roots.filter(root => root.path !== '~/tmp');
    });
    clearCalls();
    row(row(page(window, 'paths'), '~/tmp'), 'Build output age in days').value = 9;
    await waitForCall('config get roots', true);
    expect('a change of a path that is gone sets nothing and reads the config again', changeThenReads(),
        ['config get roots', 'config get', 'rule list --json']);
    expect('a toast tells that the path is gone', hasToast(window, /^~\/tmp is not a cleaning path now\./), true);
    expect('the path that is gone is not shown', hasRow(page(window, 'paths'), '~/tmp'), false);
}

async function main() {
    const window = new ExtensionPrefsDialog(extension);
    const loaded = new Promise(resolve => window.connect('loaded', resolve));
    const closed = new Promise(resolve => window.connect('close-request', () => {
        resolve();
        return false;
    }));
    window.present();
    await loaded;
    if (!check) {
        await closed;
        return;
    }
    await waitFor('the error page', () => pageNames(window).includes('error'));
    try {
        await runChecks(window);
    } finally {
        window.close();
    }
}

Adw.init();
const loop = new GLib.MainLoop(null, false);
GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
    main().catch(error => {
        failures++;
        print(`FAIL ${error.message}\n${error.stack}`);
    }).finally(() => loop.quit());
    return GLib.SOURCE_REMOVE;
});
await loop.runAsync();
if (check)
    print(failures === 0 ? 'prefs check: all passed' : `prefs check: ${failures} failed`);
System.exit(failures === 0 ? 0 : 1);
