// The preferences window. It reads the config with `harava config get` and
// `harava rule list --json`, and changes it with `harava config set`,
// `harava root add|remove`, `harava rule cancel` and `harava unkeep`. It
// never writes config.json (ADR 0001). docs/config.md describes each key.
import Adw from 'gi://Adw';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk';

import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';

import {classLabel, details, formatDay, plural, tildePath} from './format.js';
import {isCancelled, runHarava, runHaravaConfig, runHaravaJson} from './harava.js';
import {timerState} from './timer.js';

const POLICIES = [
    ['all', 'All rules'],
    ['worktrees', 'Worktrees and build output'],
    ['build-output', 'Build output only'],
    ['suggest-only', 'Suggestions only'],
];

const AGE_LIMITS = [
    ['temporary', 'Temporary files', 'Names that temporary-file programs make'],
    ['model_cache', 'Model download caches', 'Hugging Face caches and hauler stores'],
    ['package_cache', 'Package download caches', 'Cargo registry, npm, pip, uv, Flatpak repository'],
    ['volume', 'Build output in container volumes', null],
    ['empty_volume', 'Empty anonymous volumes', null],
    ['image', 'Dangling images', 'Container images with no name'],
    ['pullable_image', 'Images with a registry digest',
        'Unused images that Harava can pull again. An image built here can also have a digest'],
    ['container', 'Stopped containers', null],
    ['unknown', 'Unknown items', 'A standing "remove" rule uses this limit'],
    ['suggestion', 'Suggestions', 'An item becomes a suggestion after this age'],
    ['worktree_without_pr', 'Worktree with no pull request', 'It becomes a suggestion after this age'],
];

const VOLUME_CLASSES = [
    ['build_output', 'Build output'],
    ['go_cache', 'Go build cache'],
    ['zig_cache', 'Zig cache'],
    ['package_cache', 'Package caches'],
    ['empty_anonymous', 'Empty anonymous volumes'],
];

// The results of timerState().
const TIMER_TEXTS = {
    on: 'On: it runs Harava one time each day.',
    off: 'Off: Harava makes no list and removes nothing automatically. ' +
        'To start it: systemctl --user enable --now harava.timer',
    unknown: 'Unknown: systemd does not answer.',
};

export default class HaravaPreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        new PreferencesController(window, this.metadata).load();
    }
}

class PreferencesController {
    constructor(window, metadata) {
        this._window = window;
        // Stops the reads of the config when the window closes.
        this._cancellable = new Gio.Cancellable();
        // The changes run one after the other, in the order of the clicks.
        this._queue = Promise.resolve();
        window.connect('close-request', () => {
            this._cancellable.cancel();
            return false;
        });
        // GNOME Shell requires a page when fillPreferencesWindow returns.
        // load() replaces it when harava answers.
        const loading = new Adw.PreferencesPage({name: 'loading', title: 'Harava'});
        const group = new Adw.PreferencesGroup();
        group.add(new Adw.ActionRow({title: 'Reading the config of Harava'}));
        loading.add(group);
        this._pages = [loading];
        window.add(loading);
        // Also with the loading page and the error page.
        this._about = this._aboutPage(metadata);
        window.add(this._about);
    }

    // A config that the pages cannot show is an error, as a failed command
    // is.
    async load() {
        this._readVersion();
        let pages;
        try {
            const [config, rules, timer] = await Promise.all([
                runHaravaConfig(['config', 'get'], this._cancellable),
                runHaravaJson(['rule', 'list', '--json'], this._cancellable),
                timerState(this._cancellable),
            ]);
            pages = [
                this._pathsPage(config),
                this._exceptionsPage(config, rules),
                this._limitsPage(config),
                this._volumesPage(config),
                this._modePage(config, timer),
            ];
        } catch (error) {
            if (isCancelled(error))
                return;
            pages = [this._errorPage(error)];
        }
        this._showPages(pages);
    }

    _showPages(pages) {
        const visible = this._window.get_visible_page_name();
        for (const page of [...this._pages, this._about])
            this._window.remove(page);
        this._pages = pages;
        for (const page of [...pages, this._about])
            this._window.add(page);
        if ([...pages, this._about].some(page => page.name === visible))
            this._window.set_visible_page_name(visible);
    }

    // The commands of a change have no cancellable, so that a change runs to
    // its end also when the window closes. A failed change shows the message
    // of harava and reads the config again, so that the window shows the
    // real values. After the window closes, a change touches no widget.
    _enqueue(task, reload) {
        this._queue = this._queue.then(async () => {
            let failure = null;
            try {
                await task();
            } catch (error) {
                failure = error;
            }
            if (this._cancellable.is_cancelled())
                return;
            // The newest message shows at once, the older ones after it.
            if (failure !== null)
                this._showToast(failure.message);
            if (failure !== null || reload)
                await this.load();
        });
    }

    _showToast(text) {
        this._window.add_toast(new Adw.Toast({
            title: text,
            use_markup: false,
            timeout: 0,
            priority: Adw.ToastPriority.HIGH,
        }));
    }

    _set(key, value) {
        this._enqueue(() => runHarava(['config', 'set', key, JSON.stringify(value)], null), false);
    }

    // Reads a list again before the change, so that a change of the list
    // since the window opened is not lost.
    _editList(key, edit) {
        this._enqueue(async () => {
            const list = await runHaravaConfig(['config', 'get', key], null);
            await runHarava(['config', 'set', key, JSON.stringify(edit(list))], null);
        }, true);
    }

    _command(args) {
        this._enqueue(() => runHarava(args, null), true);
    }

    // Changes a field of the root with this path. The index comes from the
    // config at the time of the change, because the list can change after
    // the window read it.
    _setRoot(path, field, value) {
        this._enqueue(async () => {
            const roots = await runHaravaConfig(['config', 'get', 'roots'], null);
            const index = roots.findIndex(root => root.path === path);
            if (index === -1)
                throw new Error(`${path} is not a cleaning path now. The window shows the paths again.`);
            await runHarava(['config', 'set', `roots.${index}.${field}`, JSON.stringify(value)], null);
        }, false);
    }

    _errorPage(error) {
        const page = new Adw.PreferencesPage({name: 'error', title: 'Harava', icon_name: 'dialog-error-symbolic'});
        const group = new Adw.PreferencesGroup({title: 'Cannot read the config of Harava'});
        const row = new Adw.ActionRow({title: error.message, use_markup: false, title_lines: 0});
        const retry = new Gtk.Button({label: 'Try again', valign: Gtk.Align.CENTER});
        retry.connect('clicked', () => this.load());
        row.add_suffix(retry);
        group.add(row);
        page.add(group);
        return page;
    }

    _buttonRow(title, subtitle, buttonLabel, onClick) {
        const row = new Adw.ActionRow({title, subtitle: subtitle ?? '', use_markup: false});
        const widget = new Gtk.Button({label: buttonLabel, valign: Gtk.Align.CENTER});
        widget.connect('clicked', () => onClick());
        row.add_suffix(widget);
        return row;
    }

    _emptyRow(title) {
        const row = new Adw.ActionRow({title});
        row.add_css_class('dim-label');
        return row;
    }

    _addRow(title, onAdd) {
        const row = new Adw.EntryRow({title, show_apply_button: true});
        row.connect('apply', () => {
            const text = row.text.trim();
            if (text)
                onAdd(text);
        });
        return row;
    }

    _spinRow(title, subtitle, value, lower, upper, onChange) {
        // GTK clamps the value to the limits that are set at that time, so
        // the value comes after the limits.
        const row = new Adw.SpinRow({
            title,
            subtitle: subtitle ?? '',
            adjustment: new Gtk.Adjustment({lower, upper, step_increment: 1, page_increment: 10, value}),
        });
        row.connect('notify::value', () => onChange(row.value));
        return row;
    }

    _pathsPage(config) {
        const page = new Adw.PreferencesPage({name: 'paths', title: 'Paths', icon_name: 'folder-symbolic'});
        const group = new Adw.PreferencesGroup({
            title: 'Cleaning paths',
            description: 'Harava examines the top-level items in these directories. ' +
                'A new path starts with the policy "Suggestions only".',
        });
        for (const root of config.roots)
            group.add(this._rootRow(root));
        group.add(this._addRow('Add a path, for example ~/src/worktrees', path =>
            this._command(['root', 'add', '--policy', 'suggest-only', '--', path])));
        page.add(group);
        return page;
    }

    _rootRow(root) {
        const policyIndex = POLICIES.findIndex(([value]) => value === root.policy);
        const row = new Adw.ExpanderRow({
            title: root.path,
            subtitle: POLICIES[policyIndex]?.[1] ?? root.policy,
            use_markup: false,
        });

        const policy = new Adw.ComboRow({
            title: 'Policy',
            model: Gtk.StringList.new(POLICIES.map(([, text]) => text)),
            selected: policyIndex === -1 ? Gtk.INVALID_LIST_POSITION : policyIndex,
        });
        policy.connect('notify::selected', () => {
            const [value, text] = POLICIES[policy.selected];
            row.subtitle = text;
            this._setRoot(root.path, 'policy', value);
        });
        row.add_row(policy);

        row.add_row(this._spinRow('Build output age in days',
            '0 uses the default of the policy: 3 days for "All rules", else 7 days',
            root.build_output_age_days ?? 0, 0, 365,
            value => this._setRoot(root.path, 'build_output_age_days', value === 0 ? null : value)));

        row.add_row(this._buttonRow('Remove this path', 'Harava stops to examine it', 'Remove',
            () => this._command(['root', 'remove', root.path])));
        return row;
    }

    _exceptionsPage(config, rules) {
        const page = new Adw.PreferencesPage({
            name: 'exceptions',
            title: 'Exceptions',
            icon_name: 'action-unavailable-symbolic',
        });

        const globs = new Adw.PreferencesGroup({
            title: 'Exceptions',
            description: 'Harava always keeps the paths that match these glob patterns.',
        });
        for (const pattern of config.exceptions) {
            globs.add(this._buttonRow(pattern, null, 'Remove',
                () => this._editList('exceptions', list => list.filter(p => p !== pattern))));
        }
        globs.add(this._addRow('Add a pattern, for example ~/tmp/data-*', pattern =>
            this._editList('exceptions', list => [...list, pattern])));
        page.add(globs);

        const images = new Adw.PreferencesGroup({
            title: 'Kept images',
            description: 'Harava never removes or suggests the container images with these ' +
                'names or IDs. A name with no tag, for example fedora, keeps all tags.',
        });
        for (const image of config.keep_images) {
            images.add(this._buttonRow(image, null, 'Remove',
                () => this._editList('keep_images', list => list.filter(i => i !== image))));
        }
        images.add(this._addRow('Add an image name or ID, for example fedora:44', image =>
            this._editList('keep_images', list => [...list, image])));
        page.add(images);

        const standing = new Adw.PreferencesGroup({
            title: 'Standing rules',
            description: 'Decisions from the menu for similar suggestions: the same ' +
                'directory, class and reason.',
        });
        for (const rule of rules.rules) {
            const verb = rule.decision === 'remove' ? 'Remove' : 'Keep';
            standing.add(this._buttonRow(
                `${verb} ${classLabel(rule.class)} items: ${classLabel(rule.reason)}`,
                details(rule.directory, `since ${formatDay(rule.created)}`),
                'Cancel', () => this._command(['rule', 'cancel', rule.id])));
        }
        if (rules.rules.length === 0)
            standing.add(this._emptyRow('No standing rules'));
        page.add(standing);

        const keeps = new Adw.PreferencesGroup({
            title: 'Keep decisions',
            description: 'Items that you keep in the window. A group decision is one row for the items ' +
                'of a group row of the removal list.',
        });
        for (const keep of rules.keeps) {
            const members = keep.members ?? [];
            keeps.add(this._buttonRow(keep.name,
                details(keep.path, members.length > 0 ? `a group of ${plural(members.length, 'item', 'items')}` : null,
                    keep.until ? `until ${formatDay(keep.until)}` : 'always'),
                'Cancel', () => this._command(['unkeep', keep.id])));
        }
        if (rules.keeps.length === 0)
            keeps.add(this._emptyRow('No keep decisions'));
        page.add(keeps);
        return page;
    }

    _limitsPage(config) {
        const page = new Adw.PreferencesPage({
            name: 'limits',
            title: 'Limits',
            icon_name: 'preferences-system-time-symbolic',
        });

        const ages = new Adw.PreferencesGroup({
            title: 'Age limits in days',
            description: 'Harava removes or suggests an item only when it is older ' +
                'than the limit of its class.',
        });
        for (const [key, title, subtitle] of AGE_LIMITS) {
            ages.add(this._spinRow(title, subtitle, config.age_days[key], 1, 3650,
                value => this._set(`age_days.${key}`, value)));
        }
        page.add(ages);

        const sizes = new Adw.PreferencesGroup({
            title: 'Sizes',
            description: 'A number with K, M, G or T, for example 100M.',
        });
        for (const [key, title] of [
            ['unknown_size_limit', 'Large unknown item'],
            ['go_cache_limit', 'Go build cache limit'],
        ]) {
            const row = new Adw.EntryRow({title, text: String(config[key]), show_apply_button: true});
            row.connect('apply', () => this._set(key, row.text.trim()));
            sizes.add(row);
        }
        page.add(sizes);

        const space = new Adw.PreferencesGroup({
            title: 'Free space',
            description: 'The target changes only the color in the top bar, the status ' +
                'card and the messages in the menu. The removal rules stay the same.',
        });
        space.add(this._spinRow('Free space target in percent', null,
            config.target_free_percent, 1, 90, value => this._set('target_free_percent', value)));
        page.add(space);
        return page;
    }

    _volumesPage(config) {
        const page = new Adw.PreferencesPage({
            name: 'volumes',
            title: 'Volumes',
            icon_name: 'drive-harddisk-symbolic',
        });
        const group = new Adw.PreferencesGroup({
            title: 'Container volumes',
            description: 'Off: Harava only suggests the removal. On: Harava removes an ' +
                'unused volume of this class automatically, when its content proves the class.',
        });
        for (const [key, title] of VOLUME_CLASSES) {
            const row = new Adw.SwitchRow({title, active: config.volume_classes[key] === 'auto'});
            row.connect('notify::active', () =>
                this._set(`volume_classes.${key}`, row.active ? 'auto' : 'suggest'));
            group.add(row);
        }
        page.add(group);
        return page;
    }

    _modePage(config, timer) {
        const page = new Adw.PreferencesPage({
            name: 'mode',
            title: 'Mode',
            icon_name: 'media-playback-start-symbolic',
        });
        const group = new Adw.PreferencesGroup({
            title: 'Automatic removal',
            description: 'The buttons of the menu and the window work in the same way in the two modes: ' +
                'they remove only what you select and confirm in a question.',
        });
        const dryRun = new Gtk.CheckButton({active: config.mode === 'dry-run'});
        const apply = new Gtk.CheckButton({group: dryRun, active: config.mode === 'apply'});
        for (const [check, mode, title, subtitle] of [
            [dryRun, 'dry-run', 'Off (dry run)',
                'The timer makes the removal list, and removes nothing. You examine the list in the window.'],
            [apply, 'apply', 'On (apply)',
                'The timer makes its own list, and removes the items that a rule proves safe to remove, ' +
                'with no question.'],
        ]) {
            const row = new Adw.ActionRow({title, subtitle, activatable_widget: check});
            row.add_prefix(check);
            check.connect('toggled', () => {
                if (check.active)
                    this._set('mode', mode);
            });
            group.add(row);
        }
        group.add(new Adw.ActionRow({title: 'Timer', subtitle: TIMER_TEXTS[timer], subtitle_selectable: true}));
        page.add(group);
        return page;
    }

    _aboutPage(metadata) {
        const page = new Adw.PreferencesPage({
            name: 'about',
            title: 'About',
            icon_name: 'help-about-symbolic',
        });
        const versions = new Adw.PreferencesGroup({
            title: 'Harava',
            description: 'Disk cleaner for developer machines.',
        });
        versions.add(new Adw.ActionRow({
            title: 'Extension version',
            subtitle: String(metadata['version-name'] ?? metadata.version ?? 'unknown'),
        }));
        this._version = new Adw.ActionRow({title: 'Harava version', subtitle: 'unknown'});
        versions.add(this._version);
        page.add(versions);

        const history = new Adw.PreferencesGroup({title: 'History'});
        const path = GLib.build_filenamev([GLib.get_user_state_dir(), 'harava', 'history.jsonl']);
        history.add(this._buttonRow('History file', tildePath(path, GLib.get_home_dir()),
            'Show history file', () => this._showHistoryFile(path)));
        page.add(history);
        return page;
    }

    // The output is "harava 0.1.0". After a failed read, the next load()
    // reads it again.
    async _readVersion() {
        if (this._version.subtitle !== 'unknown')
            return;
        try {
            const version = await runHarava(['--version'], this._cancellable);
            this._version.subtitle = version.trim().replace(/^harava /, '');
        } catch {
            // The error page tells why harava fails.
        }
    }

    _showHistoryFile(path) {
        const file = Gio.File.new_for_path(path);
        if (!file.query_exists(null)) {
            this._showToast('There is no history file yet. Harava makes it at the first ' +
                'removal or dry run.');
            return;
        }
        const context = this._window.get_display().get_app_launch_context();
        Gio.AppInfo.launch_default_for_uri_async(file.get_uri(), context, this._cancellable, (_source, result) => {
            try {
                Gio.AppInfo.launch_default_for_uri_finish(result);
            } catch (error) {
                if (!isCancelled(error))
                    this._showToast(`Cannot open the history file. ${error.message}`);
            }
        });
    }
}
