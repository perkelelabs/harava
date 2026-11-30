// The decisions of the window: the questions, the commands that follow from
// an answer, and the rows of the lists. No GTK imports, so that test/unit.js
// can run them in plain gjs. docs/status.md has the commands.
import GLib from 'gi://GLib';

import {
    classLabel, details, formatAgeDays, formatBytes, formatClock, groupHistory, plural, tildePath,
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
// the arguments of harava and the text for the end of the command.
export function decide(suggestion, decision, home) {
    const ids = itemIds(suggestion);
    const names = itemNames(suggestion);
    const remove = decision === 'remove';
    const isGroup = suggestion.kind === 'group';
    const directory = isGroup ? suggestion.path : suggestion.path && GLib.path_get_dirname(suggestion.path);
    const similar = directory ? `similar items in ${tildePath(directory, home)}` : 'similar items';

    const command = scope => {
        const standing = scope === 'standing';
        if (remove) {
            return [['remove', ...standing ? ['--standing', suggestion.id] : [], ...ids],
                `The removal of ${names} is done.${standing ? ` A standing rule removes ${similar} later.` : ''}`];
        }
        return standing
            ? [['keep', '--standing', suggestion.id], `harava keeps ${names} and ${similar} now and later.`]
            : [['keep', ...ids], `harava keeps ${names}.`];
    };
    if (!remove && !suggestion.group_decision)
        return {question: null, command};

    const verb = remove ? 'Remove' : 'Keep';
    const size = formatBytes(suggestion.bytes);
    const where = suggestion.path ? tildePath(suggestion.path, home) : classLabel(suggestion.class);
    const text = [
        isGroup ? `${names} in ${where}.` : `${where}.`,
        remove
            ? 'The removal is final. harava examines each item again before it removes it.'
            : `harava keeps ${isGroup ? 'these items' : 'this item'}.`,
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

// The approval of the dry run list that the window shows. harava approves
// only the plan with this ID. With no ID, an approval can remove a plan of a
// later dry run that the person did not see. `scope` is 'approve' or 'apply'.
export function approveDialogs(pending, now) {
    const items = plural(pending.count, 'item', 'items');
    const size = formatBytes(pending.bytes);
    const canApprove = typeof pending.plan_id === 'string';
    return {
        canApprove,
        summary: `Dry run: ${items}, ${size} would be removed`,
        detail: `The dry run of ${formatClock(pending.created, now)} removed nothing.` +
            (canApprove ? '' : ' The list has no plan ID, thus the window cannot approve it. Update harava.'),
        question: scope => ({
            title: `Remove ${items}, ${size}?`,
            body: 'The removal is final. harava examines each item again and ' +
                'skips an item that changed. ' + (scope === 'apply'
                ? 'Then the mode changes to apply: the automatic removal removes items with no question.'
                : 'The mode stays dry run.'),
            rows: [],
            choices: [{label: `Remove ${size}`, value: 'remove', destructive: true}],
        }),
        command: scope => [
            ['approve', '--plan', pending.plan_id, ...scope === 'apply' ? ['--apply'] : []],
            'The removal of the dry run list is done.' +
                (scope === 'apply' ? ' The mode is apply now: the automatic removal is on.' : ''),
        ],
    };
}

// The approval of one entry of the dry run list. `command` gets the pending
// plan at the time of the command, because the approval of an earlier entry
// changes the plan ID. The entry must be in it as the window showed it.
export function approveOne(entry, home) {
    const place = entry.path ? tildePath(entry.path, home) : entry.name;
    return {
        question: {
            title: `Remove ${place}, ${formatBytes(entry.bytes)}?`,
            body: 'The removal is final. harava examines the item again and skips it when it ' +
                'changed. The other items of the list and the mode stay as they are.',
            rows: [],
            choices: [{label: 'Remove this item', value: 'remove', destructive: true}],
        },
        command: pending => {
            const shown = JSON.stringify(entry);
            if (typeof pending.plan_id !== 'string' ||
                !pending.entries.some(other => JSON.stringify(other) === shown))
                throw new Error('The item changed after the window showed it, thus harava did not remove it.');
            return ['approve', '--plan', pending.plan_id, '--only', entry.id];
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
