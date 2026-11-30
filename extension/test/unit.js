// Unit tests for format.js. Run with: gjs -m extension/test/unit.js
// They need no GNOME Shell. The times are local times, so that the result
// does not depend on the time zone of the machine.
import Gio from 'gi://Gio';
import System from 'system';

import {
    crossedBelowTarget, formatAgeDays, formatAgo, formatBytes, formatClock,
    freePercent, groupHistory, isBelowTarget, recentTags, scanMessage, showAllPage, spaceLevel,
    suggestedItems, targetBytes, tildePath,
} from '../format.js';
import {approveDialogs, approveOne, decide, historyRows, itemIds, mergeRows} from '../window/decide.js';

let failures = 0;

function check(name, actual, expected) {
    const a = JSON.stringify(actual);
    const e = JSON.stringify(expected);
    if (a === e) {
        print(`ok   ${name}`);
    } else {
        failures++;
        print(`FAIL ${name}\n     expected ${e}\n     actual   ${a}`);
    }
}

function fixture(name) {
    const file = Gio.File.new_for_uri(import.meta.url).get_parent().get_child('fixtures').get_child(name);
    const [, bytes] = file.load_contents(null);
    return JSON.parse(new TextDecoder().decode(bytes));
}

function local(year, month, day, hours = 0, minutes = 0) {
    return new Date(year, month - 1, day, hours, minutes).toISOString();
}

const base = fixture('status.json');
const withFree = (status, free) => ({...status, free_bytes: free});

check('bytes below 1 kB', formatBytes(512), '512 B');
check('bytes with one decimal below 10', formatBytes(8300000000), '8.3 GB');
check('bytes with no decimal from 10', formatBytes(18228445184), '18 GB');
check('bytes in TB', formatBytes(2000000000000), '2.0 TB');

check('free percent rounds down', freePercent(withFree(base, 299000000000)), 14);
check('target bytes', targetBytes(base), 300000000000);
check('31% free is not below 15%', isBelowTarget(base), false);
check('exactly at the target is not below', isBelowTarget(withFree(base, 300000000000)), false);
check('level normal', spaceLevel(base), 'normal');
check('level warning below the target', spaceLevel(withFree(base, 250000000000)), 'warning');
check('level critical below half of the target', spaceLevel(withFree(base, 149000000000)), 'critical');

check('the first status is not a crossing', crossedBelowTarget(null, withFree(base, 1)), false);
check('a crossing below the target', crossedBelowTarget(base, withFree(base, 1)), true);
check('staying below is not a crossing',
    crossedBelowTarget(withFree(base, 2), withFree(base, 1)), false);
check('a higher target is not a crossing',
    crossedBelowTarget(base, {...base, target_free_percent: 35}), false);
const target35 = {...base, target_free_percent: 35};
check('a crossing after a change of the target',
    crossedBelowTarget(withFree(target35, 800000000000), withFree(target35, 1)), true);

check('group members count as items', suggestedItems(base).map(s => s.id),
    ['6f1c2a9e0b7d4e35', '1a2b3c4d5e6f7081', '9e8d7c6b5a4f3021', '4d3c2b1a09f8e7d6']);

const newScan = {...base, last_scan: '2026-11-26T12:30:00Z'};
const newItem = {...base.suggestions[2], id: 'ffffffffffffffff', bytes: 5000000000};
check('no message for the first status', scanMessage(null, base), null);
check('no message for the same last_scan', scanMessage(base, base), null);
check('no message for a new scan with nothing new', scanMessage(base, newScan), null);
check('a new scan with a new suggestion',
    scanMessage(base, {...newScan, suggestions: [...base.suggestions, newItem]}),
    '1 new suggested removal, 5.0 GB.');
check('a new scan below the target',
    scanMessage(base, withFree(newScan, 250000000000)),
    'Free space is 12%, below the target of 15%.');
check('a new scan with a new suggestion, below the target',
    scanMessage(base, withFree({...newScan, suggestions: [...base.suggestions, newItem]}, 250000000000)),
    '1 new suggested removal, 5.0 GB.\nFree space is 12%, below the target of 15%.');
check('a new member of a group is new',
    scanMessage(base, {
        ...newScan,
        suggestions: [{...base.suggestions[1], members: [...base.suggestions[1].members, newItem]}],
    }), '1 new suggested removal, 5.0 GB.');

const now = new Date(2026, 10, 26, 12, 0);
check('ago just now', formatAgo(new Date(now - 30000).toISOString(), now), 'just now');
check('ago minutes', formatAgo(new Date(now - 18 * 60000).toISOString(), now), '18m ago');
check('ago hours', formatAgo(new Date(now - 2 * 3600000).toISOString(), now), '2h ago');
check('ago days', formatAgo(new Date(now - 3 * 86400000).toISOString(), now), '3d ago');
check('clock today', formatClock(local(2026, 11, 26, 15, 5), now), '15:05');
check('clock on another day', formatClock(local(2026, 11, 27, 0, 0), now), 'Nov 27 00:00');
check('age unknown', formatAgeDays(null), 'age unknown');
check('age one day', formatAgeDays(1), '1 day old');
check('tilde path', tildePath('/home/user/tmp/x', '/home/user'), '~/tmp/x');
check('tilde path of a sibling home', tildePath('/home/user2/x', '/home/user'), '/home/user2/x');

// 2026-11-26 is a Thursday, so "This week" starts on Monday 2026-11-23.
const entry = (time, bytes, dryRun = false) => ({time, bytes, dry_run: dryRun});
const groups = groupHistory([
    entry(local(2026, 11, 26, 11), 100, true),
    entry(local(2026, 11, 26, 8), 200),
    entry(local(2026, 11, 25, 18), 300),
    entry(local(2026, 11, 23, 9), 400),
    entry(local(2026, 11, 22, 23), 500),
], now);
check('history groups', groups.map(g => [g.title, g.entries.length, g.freedBytes, g.dryRunBytes]), [
    ['Today', 2, 200, 100],
    ['Yesterday', 1, 300, 0],
    ['This week', 1, 400, 0],
    ['Older', 1, 500, 0],
]);
check('a history group shows the largest entry first', groupHistory([
    entry(local(2026, 11, 26, 11), 100),
    entry(local(2026, 11, 26, 10), 300, true),
    entry(local(2026, 11, 26, 9), 200),
], now)[0].entries.map(e => e.bytes), [300, 200, 100]);

const tags = (...dryRuns) => recentTags(dryRuns.map(dryRun => entry(local(2026, 11, 26, 11), 1, dryRun)));
check('no tag for no activity', tags(), {dryRun: false, removed: false});
check('no tag when all rows are removals', tags(false, false), {dryRun: false, removed: false});
check('one tag when all rows are dry run', tags(true, true), {dryRun: true, removed: false});
check('two tags when the rows are mixed', tags(true, false), {dryRun: true, removed: true});

// The decisions of the window: the question and the commands.
const [volume, group, scratch] = base.suggestions;
const MEMBERS = ['1a2b3c4d5e6f7081', '9e8d7c6b5a4f3021'];
const labels = question => question.choices.map(choice => choice.label);
check('the IDs of a group are its members', itemIds(group), MEMBERS);
check('the ID of an item', itemIds(volume), [volume.id]);

const removeGroup = decide(group, 'remove', '/home/user');
check('remove a group: the question', [removeGroup.question.title, labels(removeGroup.question)],
    ['Remove 2 similar items, 4.4 GB?', ['Remove these 2', 'Remove now and later']]);
check('remove a group: the members show', removeGroup.question.rows.map(row => row.title),
    ['myapp-data', 'myapp-logs']);
check('remove a group one time', removeGroup.command('once'),
    [['remove', ...MEMBERS], 'The removal of 2 items is done.']);
check('remove a group now and later', removeGroup.command('standing'),
    [['remove', '--standing', group.id, ...MEMBERS],
        'The removal of 2 items is done. A standing rule removes similar items in ~/tmp later.']);

const keepGroup = decide(group, 'keep', '/home/user');
check('keep a group: the question', labels(keepGroup.question), ['Keep these 2', 'Keep now and later']);
check('keep a group one time', keepGroup.command('once'), [['keep', ...MEMBERS], 'harava keeps 2 items.']);
check('keep a group now and later', keepGroup.command('standing'),
    [['keep', '--standing', group.id], 'harava keeps 2 items and similar items in ~/tmp now and later.']);

const removeScratch = decide(scratch, 'remove', '/home/user');
check('remove an item: the question', [removeScratch.question.title, labels(removeScratch.question)],
    ['Remove build-scratch, 60 MB?', ['Remove this item', 'Remove now and later']]);
check('remove an item now and later', removeScratch.command('standing')[0],
    ['remove', '--standing', scratch.id, scratch.id]);
check('keep an item: the question', labels(decide(scratch, 'keep', '/home/user').question),
    ['Keep this item', 'Keep now and later']);

const removeVolume = decide(volume, 'remove', '/home/user');
check('a removal with no group decision asks one question', labels(removeVolume.question), ['Remove this item']);
check('a removal with no group decision', removeVolume.command('once')[0], ['remove', volume.id]);
const keepVolume = decide(volume, 'keep', '/home/user');
check('a keep with no group decision asks nothing', keepVolume.question, null);
check('a keep with no group decision', keepVolume.command('once'),
    [['keep', volume.id], 'harava keeps myapp-cache.']);

const pending = fixture('pending.json');
const approve = approveDialogs(pending, now);
check('the approval names the plan', approve.command('approve'),
    [['approve', '--plan', pending.plan_id], 'The removal of the dry run list is done.']);
check('the approval with the mode apply', approve.command('apply'),
    [['approve', '--plan', pending.plan_id, '--apply'],
        'The removal of the dry run list is done. The mode is apply now: the automatic removal is on.']);
check('the approval asks with the size', [approve.question('approve').title, labels(approve.question('approve'))],
    ['Remove 2 items, 18 GB?', ['Remove 18 GB']]);
check('a plan with an ID has an approval', approve.canApprove, true);
check('a plan with no ID has no approval', approveDialogs({...pending, plan_id: undefined}, now).canApprove, false);

const [goCache, temporary] = pending.entries;
const one = approveOne(temporary, '/home/user');
check('the approval of one entry asks', [one.question.title, labels(one.question)],
    ['Remove ~/tmp/tmpk2j4h1x9, 1.0 GB?', ['Remove this item']]);
check('the approval of one entry', one.command(pending),
    ['approve', '--plan', pending.plan_id, '--only', temporary.id]);
check('the approval of one entry in a newer plan', one.command({...pending, plan_id: 'new', entries: [temporary]}),
    ['approve', '--plan', 'new', '--only', temporary.id]);
const refused = plan => {
    try {
        return one.command(plan);
    } catch (error) {
        return error.message;
    }
};
const changed = 'The item changed after the window showed it, thus harava did not remove it.';
check('an entry that changed is refused', refused({...pending, entries: [goCache, {...temporary, bytes: 1}]}), changed);
check('an entry that is gone is refused', refused({...pending, entries: [goCache]}), changed);
check('an entry of a plan with no ID is refused', refused({...pending, plan_id: undefined}), changed);
check('an entry with no plan is refused', refused({...pending, plan_id: null, entries: []}), changed);

const dryRun = {...base, mode: 'dry-run', pending_count: 2, recent: base.recent.map(e => ({...e, dry_run: true}))};
check('Show all of a dry run shows its list', showAllPage(dryRun), 'dry-run');
check('Show all with removals shows the history', showAllPage({...dryRun, recent: base.recent}), 'history');
check('Show all with no list shows the history', showAllPage({...dryRun, pending_count: 0}), 'history');
check('Show all in apply mode shows the history', showAllPage({...dryRun, mode: 'apply'}), 'history');

check('the history has a header for each group', historyRows([
    entry(local(2026, 11, 26, 11), 100, true),
    entry(local(2026, 11, 25, 18), 300),
].map(e => ({...e, name: 'x', path: null, class: 'temporary', trigger: 'auto'})), now, '/home/user')
    .map(row => row.header ?? row.title), ['Today', 'x', 'Yesterday', 'x']);

// [position, the number of removed rows, the added rows] of one splice.
check('no change of the rows', mergeRows(['a', 'b'], ['a', 'b']), null);
check('a row in the middle goes away', mergeRows(['a', 'b', 'c'], ['a', 'c']), [1, 1, []]);
check('a row changes', mergeRows(['a', 'b', 'c'], ['a', 'x', 'c']), [1, 1, ['x']]);
check('the first rows', mergeRows([], ['a', 'b']), [0, 0, ['a', 'b']]);
check('equal rows next to each other', mergeRows(['a', 'a'], ['a']), [1, 1, []]);

const monday = new Date(2026, 10, 23, 12, 0);
check('on a Monday, Sunday is yesterday and nothing is "This week"',
    groupHistory([entry(local(2026, 11, 22, 9), 1), entry(local(2026, 11, 20, 9), 2)], monday)
        .map(g => g.title), ['Yesterday', 'Older']);

if (failures > 0) {
    print(`${failures} failed`);
    System.exit(1);
}
print('all passed');
