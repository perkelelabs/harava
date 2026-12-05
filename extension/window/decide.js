// The decisions of the window: the questions, the commands that follow from
// an answer, and the rows of the lists. No GTK imports, so that test/unit.js
// can run them in plain gjs. docs/status.md has the commands.
import GLib from 'gi://GLib';

import {
    classLabel, details, formatAgeDays, formatBytes, formatClock, groupHistory, plural, sizeBand, tildePath,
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
    return `The list is from the scan at ${formatClock(pending.created, now)}.`;
}

// The texts of the page with the removal list. harava approves only the plan
// with this ID. With no ID, an approval can remove a plan of a later scan
// that the person did not see.
export function removalList(pending, now) {
    const canApprove = typeof pending.plan_id === 'string';
    return {
        canApprove,
        summary: itemsText(pending.count, pending.bytes),
        detail: `${scanText(pending, now)} These items are not removed yet.` +
            (canApprove ? '' : ' The list has no plan ID, thus the window cannot approve it. Update Harava.'),
    };
}

function groupTitle(entry) {
    const reason = entry.reason_text;
    const itemClass = classLabel(entry.class);
    return details(reason.charAt(0).toUpperCase() + reason.slice(1),
        reason.toLowerCase().includes(itemClass) ? null : itemClass);
}

// The entries of the list by class and reason, the largest group first.
export function removalGroups(entries) {
    const groups = new Map();
    for (const entry of entries) {
        const key = JSON.stringify([entry.class, entry.reason]);
        if (!groups.has(key))
            groups.set(key, {title: groupTitle(entry), entries: [], count: 0, bytes: 0});
        const group = groups.get(key);
        group.entries.push(entry);
        group.count++;
        group.bytes += entry.bytes;
    }
    return [...groups.values()].sort((a, b) => b.bytes - a.bytes);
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

// The question before the removal of the list, or null when the list is
// empty or has no plan ID. `canTurnOn` tells if the question offers the check
// box "Turn on automatic removal": only in the mode dry-run. `next(turnOn)`
// gives the lines of "What happens next", `button` the text of the button
// that removes the selected groups, `command` the arguments of harava. With
// turnOn, the mode changes to apply. harava does this only for the full plan.
export function removalQuestion(pending, {status, timer, now}) {
    if (typeof pending.plan_id !== 'string' || pending.entries.length === 0)
        return null;
    const canTurnOn = status.mode === 'dry-run';
    const groups = removalGroups(pending.entries);
    const button = selected => `Remove ${itemsText(
        selected.reduce((sum, group) => sum + group.count, 0),
        selected.reduce((sum, group) => sum + group.bytes, 0))}`;
    return {
        title: `${button(groups)}?`,
        detail: scanText(pending, now),
        groups,
        canTurnOn,
        next: turnOn => [
            'Harava examines each item again and skips an item that changed.',
            'The removal is final. There is no trash.',
            'Suggestions and unselected items stay.',
            automaticText(status, timer, turnOn, now),
        ],
        button,
        command: (selected, turnOn) => {
            // A command with no --only removes all.
            if (selected.length === 0)
                throw new Error('No group is selected.');
            if (turnOn && !canTurnOn)
                throw new Error('The mode is apply already.');
            const all = selected.length === groups.length;
            if (turnOn && !all)
                throw new Error('Automatic removal turns on only with all groups.');
            const only = all ? [] : selected.flatMap(group => group.entries);
            return ['approve', '--plan', pending.plan_id, ...turnOn ? ['--apply'] : [],
                ...only.flatMap(entry => ['--only', entry.id]), '--json'];
        },
    };
}

// The message for the output of `harava approve --json` (`isList`) and
// `harava remove --json`. It stays when there is more to read than the sum.
// Its button shows the history, and on top of it the items that the removal
// did not remove (`notRemovedRows`).
export function removalResult(report, isList = false) {
    const {removed_count: count, removed_bytes: bytes, skipped, failed, notes} = report;
    const notRemoved = [...skipped, ...failed];
    const result = [
        count === 0 ? 'Removed 0 items.' : `Removed ${itemsText(count, bytes)}.`,
        ...skipped.length > 0 ? [`Skipped ${skipped.length}.`] : [],
        ...failed.length > 0 ? [`Failed ${failed.length}.`] : [],
        ...notRemoved.length === 1 ? [`${notRemoved[0].name}: ${notRemoved[0].why}`] : [],
    ].join(' ');
    const stay = isList && notRemoved.length > 0
        ? ['An item that was not removed stays in the list until the next scan.']
        : [];
    return {
        text: [result, ...stay, ...notes].join('\n'),
        stays: notRemoved.length > 0 || notes.length > 0,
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

// The rows of the page with the removal list, the largest first. A group is
// at the place of its sum. An open group (its key is in `openGroups`) has its
// members after its row. Rows: {entry, canApprove, member} or {group: {key,
// directory, entries, count, bytes}, canApprove, open}.
export function listRows(pending, openGroups) {
    const canApprove = typeof pending.plan_id === 'string';
    const candidates = new Map();
    for (const entry of pending.entries) {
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
    const blocks = pending.entries.filter(entry => !grouped.has(entry))
        .map(entry => ({bytes: entry.bytes, rows: [{entry, canApprove, member: false}]}));
    for (const {key, directory, entries} of groups) {
        const members = [...entries].sort((a, b) => b.bytes - a.bytes);
        const group = {
            key, directory, entries: members, count: members.length,
            bytes: members.reduce((sum, entry) => sum + entry.bytes, 0),
        };
        const open = openGroups.has(key);
        blocks.push({bytes: group.bytes, rows: [
            {group, canApprove, open},
            ...open ? members.map(entry => ({entry, canApprove, member: true})) : [],
        ]});
    }
    return blocks.sort((a, b) => b.bytes - a.bytes).flatMap(block => block.rows);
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

// One header for each group of the history, then its entries.
export function historyRows(entries, now, home) {
    return groupHistory(entries, now).flatMap(group => [
        {
            header: group.title,
            note: details(`${formatBytes(group.freedBytes)} freed`,
                group.dryRunBytes > 0 ? `${formatBytes(group.dryRunBytes)} in dry run` : null),
        },
        ...group.entries.map(entry => ({
            title: entry.path ? tildePath(entry.path, home) : entry.name,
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
