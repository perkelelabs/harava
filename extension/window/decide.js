// The decisions of the window: the questions, the commands that follow from
// an answer, and the rows of the lists. No GTK imports, so that test/unit.js
// can run them in plain gjs. docs/status.md has the commands.
import GLib from 'gi://GLib';

import {
    classLabel, details, formatAgeDays, formatBytes, formatClock, groupHistory, historyName, plural,
    shortImageName, sizeBand, tildePath,
} from '../format.js';

export function itemIds(suggestion) {
    return suggestion.kind === 'group'
        ? suggestion.members.map(member => member.id)
        : [suggestion.id];
}

// The name of an item, or "N items" for a group, for a message.
export function itemNames(suggestion) {
    return suggestion.kind === 'group'
        ? plural(suggestion.members.length, 'item', 'items')
        : suggestion.name;
}

// "remove" or "keep" for an item or for all members of a group: one time for
// the items that the window shows, or, with group_decision, also as a
// standing rule for similar items. A removal always asks, a keep asks only
// for this scope. `question` is null when nothing is asked. `command` gives
// the arguments of harava and, for a keep, the text for the end of the
// command. A removal tells its own result: removalResult().
export function decide(suggestion, decision, home) {
    const ids = itemIds(suggestion);
    const names = itemNames(suggestion);
    const remove = decision === 'remove';
    const isGroup = suggestion.kind === 'group';
    const directory = isGroup ? suggestion.path : suggestion.path && GLib.path_get_dirname(suggestion.path);
    const similar = directory ? `similar items in ${tildePath(directory, home)}` : 'similar items';

    const command = scope => {
        const standing = scope === 'standing';
        if (remove)
            return [['remove', ...standing ? ['--standing', suggestion.id] : [], ...ids, '--json']];
        return standing
            ? [['keep', '--standing', suggestion.id], `Harava keeps ${names} and ${similar} now and later.`]
            : [['keep', ...ids], `Harava keeps ${names}.`];
    };
    if (!remove && !suggestion.group_decision)
        return {question: null, command};

    const verb = remove ? 'Remove' : 'Keep';
    const size = formatBytes(suggestion.bytes);
    const where = suggestion.path ? tildePath(suggestion.path, home) : classLabel(suggestion.class);
    const text = [
        isGroup ? `${names} in ${where}.` : `${where}.`,
        remove
            ? 'The removal is final. Harava examines each item again before it removes it.'
            : `Harava keeps ${isGroup ? 'these items' : 'this item'}.`,
    ];
    const choices = [{label: isGroup ? `${verb} these ${ids.length}` : `${verb} this item`, value: 'once'}];
    if (suggestion.group_decision) {
        choices.push({label: `${verb} now and later`, value: 'standing'});
        text.push(`"${verb} now and later" also makes a standing rule for ${similar}` +
            (remove ? ': it removes them when they are older than the age limit of their class.' : '.') +
            ' You can cancel the rule in the preferences.');
    }
    return {
        command,
        question: {
            title: isGroup
                ? `${verb} ${ids.length} similar items, ${size}?`
                : `${verb} ${suggestion.name}, ${size}?`,
            body: text.join(' '),
            rows: suggestion.members.map(member => ({
                title: member.name,
                size: formatBytes(member.bytes),
                detail: details(member.reason_text, formatAgeDays(member.age_days)),
            })),
            choices: choices.map(choice => ({...choice, destructive: remove})),
        },
    };
}

function itemsText(count, bytes) {
    return `${plural(count, 'item', 'items')}, ${formatBytes(bytes)}`;
}

function scanText(pending, now) {
    return `Scanned at ${formatClock(pending.created, now)}`;
}

// The texts of the page header of the removal list: the sums of the
// selected sections (`unselected` has the keys of the sections that are not
// selected), and in the second line the full list when the selection is a
// part of it. harava approves only the plan with this ID. With no ID, an
// approval can remove a plan of a later scan that the person did not see,
// thus there is no selection (`selection` is null).
export function removalList(pending, unselected, now) {
    const canApprove = typeof pending.plan_id === 'string';
    if (!canApprove) {
        return {
            canApprove,
            selection: null,
            summary: itemsText(pending.count, pending.bytes),
            detail: `${scanText(pending, now)}. The list has no plan ID, thus the window cannot approve it. ` +
                'Update Harava.',
        };
    }
    const chosen = selection(pending, unselected);
    return {
        canApprove,
        selection: chosen,
        summary: `Selected: ${itemsText(chosen.count, chosen.bytes)}`,
        detail: chosen.all ? scanText(pending, now) : `Total ${itemsText(pending.count, pending.bytes)}. ${scanText(pending, now)}`,
    };
}

// The message when a read gives the list of a different scan than the list
// that the page shows, or null. Only a scan changes `created`: approve,
// keep and config set keep it. An empty list has no scan time.
export function newScanMessage(shown, pending, now) {
    if (!shown?.created || !pending.created || shown.created === pending.created)
        return null;
    return `A new scan at ${formatClock(pending.created, now)} replaced the list.`;
}

function groupTitle(entry) {
    const reason = entry.reason_text;
    const itemClass = classLabel(entry.class);
    return details(reason.charAt(0).toUpperCase() + reason.slice(1),
        reason.toLowerCase().includes(itemClass) ? null : itemClass);
}

// The key of the section of an entry on the page with the removal list.
export function sectionKey(entry) {
    return JSON.stringify([entry.class, entry.reason]);
}

// The entries of the list by class and reason, the largest group first. The
// page shows each group as a section, and `key` identifies it.
export function removalGroups(entries) {
    const groups = new Map();
    for (const entry of entries) {
        const key = sectionKey(entry);
        if (!groups.has(key))
            groups.set(key, {key, title: groupTitle(entry), entries: [], count: 0, bytes: 0});
        const group = groups.get(key);
        group.entries.push(entry);
        group.count++;
        group.bytes += entry.bytes;
    }
    return [...groups.values()].sort((a, b) => b.bytes - a.bytes);
}

// The sections of the list that are selected and the sections that are
// not (their keys are in `unselected`), and the sums of the selection. `all`
// is true when no section of the list is in the set: a key of a section that
// is gone does not count.
export function selection(pending, unselected) {
    const groups = removalGroups(pending.entries);
    const sections = groups.filter(group => !unselected.has(group.key));
    const notSelected = groups.filter(group => unselected.has(group.key));
    return {
        sections,
        notSelected,
        count: sections.reduce((sum, section) => sum + section.count, 0),
        bytes: sections.reduce((sum, section) => sum + section.bytes, 0),
        all: notSelected.length === 0,
    };
}

// The set of the sections that are not selected for a new list. With a
// part of the old sections not selected, a new section is not selected
// either, so that a new scan does not add a section to a removal of some
// sections. With all old sections selected, a new section is selected. The
// keys of the sections that are gone stay in the set: a section that a
// person cleared stays clear when it leaves the list and comes back in a
// later scan. selection() ignores them.
export function newUnselected(unselected, oldKeys, newKeys) {
    const partial = oldKeys.some(key => unselected.has(key));
    const old = new Set(oldKeys);
    return new Set([...unselected, ...partial ? newKeys.filter(key => !old.has(key)) : []]);
}

// What the question tells about the automatic removal. `status` is the output
// of harava status, `timer` the result of timerState().
export function automaticText(status, timer, turnOn, now) {
    if (status.mode === 'dry-run' && !turnOn)
        return 'Automatic removal stays off.';
    if (timer === 'off' || timer === 'unknown' && turnOn) {
        return turnOn
            ? 'The mode changes to apply. Harava removes nothing automatically until the timer runs.'
            : 'Automatic removal is off: the timer does not run.';
    }
    if (status.state === 'paused') {
        const until = status.paused_until === null ? '' : ` until ${formatClock(status.paused_until, now)}`;
        return `Automatic removal is paused${until}.`;
    }
    if (timer === 'unknown')
        return 'The mode is apply: when the timer runs, Harava removes its own list with no question.';
    return `Automatic removal ${turnOn ? 'turns' : 'is'} on: ` +
        'the timer makes its own list and removes it with no question.';
}

// The question of the red button of the page, or null when the list is
// empty, has no plan ID or no selected section. `chosen` is the
// selection() of the page. `canTurnOn` tells if the question offers the
// check box "Turn on automatic removal": only in the mode dry-run, and it is
// active only when all sections are selected (`all`), because harava
// changes the mode only with the full plan. `next(turnOn)` gives the lines
// of "What happens next". `command(turnOn)` gives the arguments of harava:
// no --only for all sections, else --only for each entry of the selected
// sections.
export function removalQuestion(pending, chosen, {status, timer, now}) {
    if (typeof pending.plan_id !== 'string' || chosen.sections.length === 0)
        return null;
    const {sections, notSelected, all} = chosen;
    const canTurnOn = status.mode === 'dry-run';
    const button = `Remove ${itemsText(chosen.count, chosen.bytes)}`;
    return {
        title: `${button}?`,
        detail: scanText(pending, now),
        sections,
        notSelected: all ? null : `Not selected: ${plural(notSelected.length, 'group', 'groups')}, ${itemsText(
            notSelected.reduce((sum, section) => sum + section.count, 0),
            notSelected.reduce((sum, section) => sum + section.bytes, 0))}. They stay in the list.`,
        all,
        canTurnOn,
        turnOnHint: 'Select all groups on the page to turn on automatic removal.',
        next: turnOn => [
            'Harava examines each item again and skips an item that changed.',
            'The removal is final. There is no trash.',
            'Suggestions and unselected items stay.',
            automaticText(status, timer, turnOn, now),
        ],
        button,
        command: turnOn => {
            if (turnOn && !canTurnOn)
                throw new Error('The mode is apply already.');
            if (turnOn && !all)
                throw new Error('Automatic removal turns on only with all groups.');
            const only = all ? [] : sections.flatMap(section => section.entries);
            return ['approve', '--plan', pending.plan_id, ...turnOn ? ['--apply'] : [],
                ...only.flatMap(entry => ['--only', entry.id]), '--json'];
        },
    };
}

// Formats the tooltip text and short button label from the active task and
// the latest progress event. `task` has `{kind, label, total, stopping}`.
// `queued` is the number of tasks waiting behind the active task.
export function progressStatus(task, progress = null, queued = 0) {
    if (!task)
        return {tooltip: '', buttonTooltip: '', counter: null, button: ''};
    const waiting = queued > 0 ? `\n${queued} more waiting.` : '';
    if (task.kind !== 'remove') {
        const base = task.label ?? 'Working…';
        return {
            tooltip: `${base}${waiting}`,
            buttonTooltip: base,
            counter: null,
            button: base,
        };
    }
    const total = progress?.total ?? task.total ?? 0;
    const itemWord = total === 1 ? 'item' : 'items';
    if (task.stopping) {
        const base = progress && total > 0
            ? `Stopping after ${progress.done} of ${total} ${itemWord}…`
            : 'Stopping removal…';
        return {
            tooltip: `${base}${waiting}`,
            buttonTooltip: base,
            counter: null,
            button: 'Stopping…',
        };
    }
    if (progress && total > 0) {
        const shown = progress.current !== null ? Math.min(progress.done + 1, total) : progress.done;
        let base = `Removing ${shown} of ${total} ${itemWord}`;
        if (progress.current !== null)
            base += `: ${progress.current}`;
        if (progress.removed_bytes > 0)
            base += ` (${formatBytes(progress.removed_bytes)} freed)`;
        const counter = `${shown} / ${total}`;
        return {
            tooltip: `${base}${waiting}`,
            buttonTooltip: `${base}. Click to stop.`,
            counter,
            button: `Stop (${counter})`,
        };
    }
    const base = total > 0 ? `Removing ${plural(total, 'item', 'items')}…` : task.label ?? 'Removing…';
    return {
        tooltip: `${base}${waiting}`,
        buttonTooltip: `${base} Click to stop.`,
        counter: null,
        button: 'Stop',
    };
}

// The message for the output of `harava approve --json` (`isList`) and
// `harava remove --json`. It stays when there is more to read than the sum.
// Its button shows the history, and on top of it the items that the removal
// did not remove (`notRemovedRows`).
export function removalResult(report, isList = false) {
    const {
        removed_count: count,
        removed_bytes: bytes,
        skipped,
        failed,
        notes,
        stopped = false,
        remaining_count: remaining = 0,
    } = report;
    const notRemoved = [...skipped, ...failed];
    const result = [
        ...stopped ? ['Stopped.'] : [],
        count === 0 ? 'Removed 0 items.' : `Removed ${itemsText(count, bytes)}.`,
        ...stopped && remaining > 0
            ? [isList
                ? `${plural(remaining, 'item', 'items')} ${remaining === 1 ? 'stays' : 'stay'} in the list.`
                : `${plural(remaining, 'item', 'items')} remaining.`]
            : [],
        ...skipped.length > 0 ? [`Skipped ${skipped.length}.`] : [],
        ...failed.length > 0 ? [`Failed ${failed.length}.`] : [],
        ...notRemoved.length === 1 ? [`${notRemoved[0].name}: ${notRemoved[0].why}`] : [],
    ].join(' ');
    const stay = !stopped && isList && notRemoved.length > 0
        ? ['An item that was not removed stays in the list until the next scan.']
        : [];
    return {
        text: [result, ...stay, ...notes].join('\n'),
        stays: stopped || notRemoved.length > 0 || notes.length > 0,
        button: notRemoved.length > 0 ? 'Show details' : 'History',
    };
}

// The rows above the history for the items that the last removal of the
// window did not remove, the failed first. `time` is the end of that removal.
// history.jsonl has only removed items, thus the rows go when the window
// closes.
export function notRemovedRows(report, time, now, home) {
    const {skipped, failed} = report;
    if (skipped.length + failed.length === 0)
        return [];
    const row = outcome => item => ({
        title: item.path ? tildePath(item.path, home) : item.name,
        size: '',
        band: null,
        detail: `${outcome}: ${item.why}`,
    });
    return [
        {
            header: 'Not removed',
            note: details(formatClock(time, now), failed.length > 0 ? `${failed.length} failed` : null,
                skipped.length > 0 ? `${skipped.length} skipped` : null),
        },
        ...failed.map(row('Failed')),
        ...skipped.map(row('Skipped')),
    ];
}

// The approval of one entry of the removal list. `command` gets the pending
// plan at the time of the command, because the approval of an earlier entry
// changes the plan ID. The entry must be in it as the window showed it.
export function approveOne(entry, home) {
    const place = entry.path ? tildePath(entry.path, home) : entry.name;
    return {
        question: {
            title: `Remove ${place}, ${formatBytes(entry.bytes)}?`,
            body: 'The removal is final. Harava examines the item again and skips it when it ' +
                'changed. The other items of the list and the mode stay as they are.',
            rows: [],
            choices: [{label: 'Remove this item', value: 'remove', destructive: true}],
        },
        command: pending => {
            const shown = JSON.stringify(entry);
            if (typeof pending.plan_id !== 'string' ||
                !pending.entries.some(other => JSON.stringify(other) === shown))
                throw new Error('The item changed after the window showed it, thus Harava did not remove it.');
            return ['approve', '--plan', pending.plan_id, '--only', entry.id, '--json'];
        },
    };
}

// A group row of the removal list has 10 or more entries of one directory,
// class and reason, each smaller than 100 MB: the limit of the first size
// color (sizeBand). A larger entry keeps its own row, so that the group
// hides no large item.
export const GROUP_MIN_COUNT = 10;
export const GROUP_MAX_BYTES = 100e6;

// The rows of the entries of one section of the page with the removal list,
// the largest first. A group is at the place of its sum. An open group (its
// key is in `openGroups`) has its members after its row. Rows: {entry,
// canApprove, member} or {group: {key, directory, entries, count, bytes},
// canApprove}. The row data does not tell if a group is open: the widget
// asks, so that the arrow keeps its widget and the keyboard focus.
export function listRows(entries, openGroups, canApprove) {
    const candidates = new Map();
    for (const entry of entries) {
        if (entry.path === null || entry.bytes >= GROUP_MAX_BYTES)
            continue;
        const directory = GLib.path_get_dirname(entry.path);
        const key = JSON.stringify([directory, entry.class, entry.reason]);
        if (!candidates.has(key))
            candidates.set(key, {key, directory, entries: []});
        candidates.get(key).entries.push(entry);
    }
    const groups = [...candidates.values()].filter(group => group.entries.length >= GROUP_MIN_COUNT);
    const grouped = new Set(groups.flatMap(group => group.entries));
    // Each block is a single row, or a group row with its open members.
    const blocks = entries.filter(entry => !grouped.has(entry))
        .map(entry => ({bytes: entry.bytes, rows: [{entry, canApprove, member: false}]}));
    for (const candidate of groups) {
        const {key, directory} = candidate;
        const members = [...candidate.entries].sort((a, b) => b.bytes - a.bytes);
        const group = {
            key, directory, entries: members, count: members.length,
            bytes: members.reduce((sum, entry) => sum + entry.bytes, 0),
        };
        blocks.push({bytes: group.bytes, rows: [
            {group, canApprove},
            ...openGroups.has(key) ? members.map(entry => ({entry, canApprove, member: true})) : [],
        ]});
    }
    return blocks.sort((a, b) => b.bytes - a.bytes).flatMap(block => block.rows);
}

// The rows of the page with the removal list: a header row for each group
// of removalGroups, {section: {key, title, count, bytes}, canApprove}, and after the
// header of an open section (its key is in `openSections`) the rows of
// listRows for its entries. As for a group row, the row data does not tell
// if a section is open.
export function listSections(pending, openSections, openGroups) {
    const canApprove = typeof pending.plan_id === 'string';
    return removalGroups(pending.entries).flatMap(({key, title, count, bytes, entries}) => [
        {section: {key, title, count, bytes}, canApprove},
        ...openSections.has(key) ? listRows(entries, openGroups, canApprove) : [],
    ]);
}

// The identity of a row of listSections: the same for the row of one
// section, directory group or entry, also when its data changes.
export function listRowKey(row) {
    if (row.section)
        return `section ${row.section.key}`;
    return row.group ? `group ${row.group.key}` : `entry ${row.entry.id}`;
}

// The approval of the members of a group row, as approveOne: `command` gets
// the pending plan at the time of the command. Each member must be in it as
// the window showed it, and the command has `--only` for exactly these
// members, never none: a command with no --only removes the full list.
export function approveGroup(group, home) {
    const place = tildePath(group.directory, home);
    return {
        question: {
            title: `Remove ${group.count} items in ${place}, ${formatBytes(group.bytes)}?`,
            body: 'The removal is final. Harava examines each item again and skips an item that ' +
                'changed. The other items of the list and the mode stay as they are.',
            rows: group.entries.map(entry => ({
                title: tildePath(entry.path, home),
                size: formatBytes(entry.bytes),
                detail: details(entry.reason_text, entry.evidence),
            })),
            choices: [{label: `Remove these ${group.count}`, value: 'remove', destructive: true}],
        },
        command: pending => {
            const listed = new Set((pending.entries ?? []).map(entry => JSON.stringify(entry)));
            if (typeof pending.plan_id !== 'string' || group.entries.length === 0 ||
                !group.entries.every(entry => listed.has(JSON.stringify(entry))))
                throw new Error('An item changed after the window showed it, thus Harava removed nothing.');
            return ['approve', '--plan', pending.plan_id, ...group.entries.flatMap(entry => ['--only', entry.id]),
                '--json'];
        },
    };
}

// The texts of the rules that have no setting: where a person changes the
// rule. The rules of the other reasons have a `setting`.
const NO_SETTING = {
    standing_remove: 'A standing rule puts this item in the list. Cancel the rule on the page Exceptions ' +
        'of the settings.',
    merged_pull_request: 'This rule has no limit. Only the policy of the cleaning path decides it. ' +
        'Change the policy on the page Paths of the settings.',
};

// The name of a group row, for example "1567 items in ~/tmp".
export function groupName(group, home) {
    return `${group.count} items in ${tildePath(group.directory, home)}`;
}

// The message after "Keep" of a row of the removal list. It stays until a
// person closes it.
function keptMessage(place, it) {
    return `Harava keeps ${place}. The removal list does not show ${it}. You can cancel the decision on ` +
        `the page Exceptions of the settings. Then the next scan lists ${it} again.`;
}

// "Keep" of an entry of the removal list asks nothing. harava takes the
// entry out of the list.
export function keepEntry(entry, home) {
    return {
        args: ['keep', entry.id],
        message: keptMessage(entry.path ? tildePath(entry.path, home) : entry.name, 'it'),
    };
}

// "Keep" of a group row: one group decision for exactly the members that
// the row showed. harava refuses the command when a member is not in the
// list now. A new item in the directory is not kept.
export function keepGroupQuestion(group, home) {
    const name = groupName(group, home);
    return {
        question: {
            title: `Keep ${name}?`,
            body: 'Harava does not remove these items and does not list them. The page Exceptions of the ' +
                'settings shows them as one decision, and "Cancel" there lists them again at the next scan. ' +
                `New items in ${tildePath(group.directory, home)} are not kept.`,
            rows: [],
            choices: [{label: `Keep these ${group.count}`, value: 'keep', destructive: false}],
        },
        args: ['keep', '--group', name, ...group.entries.map(entry => entry.id)],
        message: keptMessage(name, 'them'),
    };
}

// The entry of the rule question of a group row: its members have the same
// directory, class, reason and setting.
export function groupRuleEntry(group, home) {
    const [first] = group.entries;
    return {
        name: groupName(group, home),
        path: null,
        reason: first.reason,
        reason_text: first.reason_text,
        evidence: `each smaller than ${formatBytes(GROUP_MAX_BYTES)}`,
        setting: first.setting ?? null,
    };
}

// The question of "Rule…" of a list row: the item, why it is in the list,
// and the setting of its rule. `setting` is null when harava does not tell a
// setting (an older harava, or a rule with no limit): then the person
// changes the rule in the settings. `name` and `hint` are the texts of the
// editor.
export function ruleQuestion(entry, home) {
    const setting = entry.setting ?? null;
    const place = entry.path ? tildePath(entry.path, home) : entry.name;
    const reason = entry.reason_text.charAt(0).toUpperCase() + entry.reason_text.slice(1);
    const why = entry.evidence ? `${reason}: ${entry.evidence}.` : `${reason}.`;
    if (setting === null) {
        return {
            title: `Rule for ${place}`,
            body: `${why}\n\n${NO_SETTING[entry.reason] ??
                'The window does not know the setting of this rule. Change it in the settings.'}`,
            setting,
            name: null,
            hint: null,
        };
    }
    const hints = {
        days: setting.root === null ? 'A number of days, 1 or more.'
            : 'A number of days. 0 uses the default of the policy of the cleaning path.',
        size: 'A size with K, M, G or T, for example 15G.',
    };
    return {
        title: `Rule for ${place}`,
        body: `${why}\n\nA new value does not change the list until the next scan.`,
        setting,
        name: settingName(setting),
        hint: hints[setting.kind],
    };
}

function settingName(setting) {
    return setting.root === null ? setting.title : `${setting.title} of ${setting.root}`;
}

// The arguments of `harava config set` for a new value of the setting, and
// the message for the end of the command. `roots` is the output of `harava
// config get roots` at the time of the command, because the list of roots
// can change after the window read it: a setting of a root has the index of
// the root in the config. For a root, 0 days saves null, the default of its
// policy. Throws for a value that harava must not get.
export function ruleCommand(setting, value, roots) {
    let text;
    if (setting.kind === 'days') {
        const least = setting.root === null ? 1 : 0;
        if (!Number.isInteger(value) || value < least)
            throw new Error(`${value} is not a number of days of ${least} or more. Harava did not change the setting.`);
        text = setting.root !== null && value === 0 ? 'null' : String(value);
    } else {
        text = String(value).trim();
        if (!/^[0-9]+[KMGT]$/i.test(text))
            throw new Error(`"${text}" is not a size, for example 15G. Harava did not change the setting.`);
    }
    let key = setting.key;
    if (setting.root !== null) {
        const index = roots.findIndex(root => root.path === setting.root);
        if (index === -1)
            throw new Error(`${setting.root} is not a cleaning path now. Harava did not change the setting.`);
        key = `roots.${index}.${setting.key}`;
    }
    const shown = text === 'null' ? 'the default of the policy'
        : setting.kind === 'days' ? plural(value, 'day', 'days') : text;
    return {
        args: ['config', 'set', key, text],
        message: `${settingName(setting)} is ${shown} now. The list is from the scan before this change.`,
    };
}

export function isImage(entry) {
    return entry.action?.type === 'podman_image_rm';
}

// The question of "Keep…" of an image row of the removal list, or null for
// an entry that is not an image. `value` goes to keep_images: the first
// name of the image, or the full ID of a dangling image, which has no name.
// A name rule follows the name to a new pull (docs/containers.md).
export function keepImageQuestion(entry) {
    if (!isImage(entry))
        return null;
    const {id, names} = entry.action;
    const named = names.length > 0;
    const image = named ? shortImageName(names[0]) : `image ${id.replace(/^sha256:/, '').slice(0, 12)}`;
    return {
        title: `Keep ${image}?`,
        body: [
            'Harava never removes or suggests this image.',
            ...named ? ['The rule follows the name: a new pull of the name moves the rule to the new image.'] : [],
            'You can remove the rule on the page Exceptions of the settings.',
        ].join(' '),
        value: named ? names[0] : id,
        added: `Harava keeps ${image} now. The removal list does not show it.`,
        already: `Harava keeps ${image} already. The removal list does not show it now.`,
    };
}

// The arguments of `harava config set` that add the value to `current`, the
// kept images at the time of the command. When `current` has the value, the
// list stays the same, but the command takes the image out of a removal list
// from before the rule.
export function keepImageCommand(value, current) {
    const values = current.includes(value) ? current : [...current, value];
    return ['config', 'set', 'keep_images', JSON.stringify(values)];
}

// One header for each group of the history, then its entries.
export function historyRows(entries, now, home) {
    return groupHistory(entries, now).flatMap(group => [
        {
            header: group.title,
            note: details(`${formatBytes(group.freedBytes)} freed`,
                group.dryRunBytes > 0 ? `${formatBytes(group.dryRunBytes)} in dry run` : null),
        },
        ...group.entries.map(entry => ({
            title: historyName(entry, home),
            size: formatBytes(entry.bytes),
            band: sizeBand(entry.bytes),
            detail: details(formatClock(entry.time, now), classLabel(entry.class),
                entry.trigger === 'auto' ? 'automatic' : 'manual',
                entry.dry_run ? 'dry run, nothing removed' : null),
        })),
    ]);
}

// The smallest single splice from the old keys to the new ones, as
// [position, removed, added], or null when nothing changed. A list that
// changes only there keeps its other rows, and thus its scroll position.
export function mergeRows(oldKeys, newKeys) {
    const shorter = Math.min(oldKeys.length, newKeys.length);
    let start = 0;
    while (start < shorter && oldKeys[start] === newKeys[start])
        start++;
    let end = 0;
    while (end < shorter - start &&
        oldKeys[oldKeys.length - 1 - end] === newKeys[newKeys.length - 1 - end])
        end++;
    const removed = oldKeys.length - start - end;
    const added = newKeys.slice(start, newKeys.length - end);
    return removed === 0 && added.length === 0 ? null : [start, removed, added];
}
