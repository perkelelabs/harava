// Unit tests for format.js. Run with: gjs -m extension/test/unit.js
// They need no GNOME Shell. The times are local times, so that the result
// does not depend on the time zone of the machine.
import Gio from 'gi://Gio';
import System from 'system';

import {
    crossedBelowTarget, formatAgeDays, formatAgo, formatBytes, formatClock, formatDay,
    freePercent, groupHistory, haravaVersion, historyName, isBelowTarget, recentTags, scanMessage, showAllPage, sizeBand, spaceLevel,
    suggestedItems, targetBytes, tildePath,
} from '../format.js';
import {
    GROUP_MAX_BYTES, GROUP_MIN_COUNT, approveGroup, approveOne, automaticText, decide, groupRuleEntry, historyRows,
    itemIds, keepEntry, keepGroupQuestion, keepImageCommand, keepImageQuestion, listRowKey, listRows, listSections,
    mergeRows,
    newScanMessage, newUnselected, notRemovedRows, progressStatus, removalGroups, sectionKey, removalList,
    removalQuestion, removalResult, ruleCommand, ruleQuestion, selection,
} from '../window/decide.js';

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
check('a day: the day, then the month', formatDay(local(2026, 11, 26, 15, 5)), '26 Nov');
check('clock on another day: the day, the month, then the clock', formatClock(local(2026, 11, 27, 0, 0), now),
    '27 Nov 00:00');
check('age unknown', formatAgeDays(null), 'age unknown');
check('age one day', formatAgeDays(1), '1 day old');
check('tilde path', tildePath('/home/user/tmp/x', '/home/user'), '~/tmp/x');
const DIGEST = `32dac941${'0'.repeat(56)}`;
check('a history name shows 8 characters of a digest',
    historyName({path: null, name: `ghcr.io/team/lint@sha256:${DIGEST}`}, '/home/user'),
    'ghcr.io/team/lint@sha256:32dac941');
check('a history name of a path has a tilde',
    historyName({path: '/home/user/tmp/x', name: 'x'}, '/home/user'), '~/tmp/x');
check('a history name with no digest stays',
    ['docker.io/library/alpine:3.20', '0123456789ab'].map(name => historyName({path: null, name}, '/home/user')),
    ['docker.io/library/alpine:3.20', '0123456789ab']);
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
check('remove a group one time', removeGroup.command('once'), [['remove', ...MEMBERS, '--json']]);
check('remove a group now and later', removeGroup.command('standing'),
    [['remove', '--standing', group.id, ...MEMBERS, '--json']]);

const keepGroup = decide(group, 'keep', '/home/user');
check('keep a group: the question', labels(keepGroup.question), ['Keep these 2', 'Keep now and later']);
check('keep a group one time', keepGroup.command('once'), [['keep', ...MEMBERS], 'Harava keeps 2 items.']);
check('keep a group now and later', keepGroup.command('standing'),
    [['keep', '--standing', group.id], 'Harava keeps 2 items and similar items in ~/tmp now and later.']);

const removeScratch = decide(scratch, 'remove', '/home/user');
check('remove an item: the question', [removeScratch.question.title, labels(removeScratch.question)],
    ['Remove build-scratch, 60 MB?', ['Remove this item', 'Remove now and later']]);
check('remove an item now and later', removeScratch.command('standing'),
    [['remove', '--standing', scratch.id, scratch.id, '--json']]);
check('keep an item: the question', labels(decide(scratch, 'keep', '/home/user').question),
    ['Keep this item', 'Keep now and later']);

const removeVolume = decide(volume, 'remove', '/home/user');
check('a removal with no group decision asks one question', labels(removeVolume.question), ['Remove this item']);
check('a removal with no group decision', removeVolume.command('once'), [['remove', volume.id, '--json']]);
const keepVolume = decide(volume, 'keep', '/home/user');
check('a keep with no group decision asks nothing', keepVolume.question, null);
check('a keep with no group decision', keepVolume.command('once'),
    [['keep', volume.id], 'Harava keeps myapp-cache.']);

const pending = fixture('pending.json');
const list = removalList({...pending, created: local(2026, 11, 26, 11, 42)}, new Set(), now);
check('the removal list has its selection and its scan', [list.summary, list.detail],
    ['Selected: 2 items, 18 GB', 'Scanned at 11:42']);
check('a list with an ID has an approval', list.canApprove, true);
check('a list with no ID has no approval', removalList({...pending, plan_id: undefined}, new Set(), now).canApprove,
    false);

// The question before the removal of the list.
const listed = (id, bytes, itemClass, reason, reasonText) =>
    ({id, name: `name-${id}`, path: null, bytes, class: itemClass, reason, reason_text: reasonText, evidence: null});
const four = {
    version: 1,
    plan_id: 'abcdef0123456789',
    created: local(2026, 11, 26, 11, 42),
    count: 5,
    bytes: 15000000000,
    entries: [
        listed('a', 5000000000, 'temporary', 'temp_name', 'name of a temporary-file program'),
        listed('b', 4000000000, 'container_image', 'dangling_image', 'dangling image'),
        listed('c', 3000000000, 'container_image', 'dangling_image', 'dangling image'),
        listed('d', 2000000000, 'container_image', 'pullable_image', 'unused image that can be pulled again'),
        listed('e', 1000000000, 'build_output', 'cargo_target', 'Cargo build output'),
    ],
};
const listGroups = removalGroups(four.entries);
check('one group for each class and reason, the largest first',
    listGroups.map(g => [g.key, g.title, g.count, g.bytes, g.entries.map(e => e.id).join('')]), [
        ['["container_image","dangling_image"]', 'Dangling image · container image', 2, 7000000000, 'bc'],
        ['["temporary","temp_name"]', 'Name of a temporary-file program', 1, 5000000000, 'a'],
        ['["container_image","pullable_image"]', 'Unused image that can be pulled again · container image', 1,
            2000000000, 'd'],
        ['["build_output","cargo_target"]', 'Cargo build output', 1, 1000000000, 'e'],
    ]);
check('the key of a group is the section key of each of its entries',
    listGroups.every(group => group.entries.every(entry => sectionKey(entry) === group.key)), true);
check('one reason in two classes gives two groups', removalGroups([
    listed('a', 2, 'build_output', 'package_cache', 'package download cache'),
    listed('b', 1, 'package_cache', 'package_cache', 'package download cache'),
]).map(g => g.title), ['Package download cache · build output', 'Package download cache · package cache']);

// The message of the error that `run` throws, or its result.
const thrown = run => {
    try {
        return run();
    } catch (error) {
        return error.message;
    }
};

const statusOf = mode => ({...base, mode});
const ALL = new Set();
const DANGLING_KEY = JSON.stringify(['container_image', 'dangling_image']);
const TEMPORARY_KEY = JSON.stringify(['temporary', 'temp_name']);
const PULLABLE_KEY = JSON.stringify(['container_image', 'pullable_image']);
const CARGO_KEY = JSON.stringify(['build_output', 'cargo_target']);
const summary = chosen => [chosen.sections.map(section => section.key), chosen.notSelected.map(section => section.key),
    chosen.count, chosen.bytes, chosen.all];

// The selection of the sections of the page (decisions 2.1 and 2.4).
check('all sections are selected with an empty set', summary(selection(four, ALL)),
    [[DANGLING_KEY, TEMPORARY_KEY, PULLABLE_KEY, CARGO_KEY], [], 5, 15000000000, true]);
check('a section in the set is not selected', summary(selection(four, new Set([CARGO_KEY, TEMPORARY_KEY]))),
    [[DANGLING_KEY, PULLABLE_KEY], [TEMPORARY_KEY, CARGO_KEY], 3, 9000000000, false]);
check('no section is selected', summary(selection(four, new Set([DANGLING_KEY, TEMPORARY_KEY, PULLABLE_KEY,
    CARGO_KEY]))), [[], [DANGLING_KEY, TEMPORARY_KEY, PULLABLE_KEY, CARGO_KEY], 0, 0, false]);
const GONE_KEY = JSON.stringify(['worktree', 'merged_pull_request']);
check('the key of a section that is gone does not count: all sections are selected',
    summary(selection(four, new Set([GONE_KEY]))),
    [[DANGLING_KEY, TEMPORARY_KEY, PULLABLE_KEY, CARGO_KEY], [], 5, 15000000000, true]);
check('a selected section has its entries', selection(four, ALL).sections[0].entries.map(entry => entry.id),
    ['b', 'c']);

// A new list and the sections that are not selected (decision 2.2).
const OLD = [DANGLING_KEY, TEMPORARY_KEY];
const NEW = [DANGLING_KEY, TEMPORARY_KEY, CARGO_KEY];
check('with an empty set, a new section is selected', [...newUnselected(ALL, OLD, NEW)], []);
check('with a section that is not selected, a new section is not selected too',
    [...newUnselected(new Set([TEMPORARY_KEY]), OLD, NEW)], [TEMPORARY_KEY, CARGO_KEY]);
check('a section that is in the old and in the new list keeps its state',
    [...newUnselected(new Set([TEMPORARY_KEY]), OLD, OLD)], [TEMPORARY_KEY]);
check('the key of a section that is gone stays in the set', [...newUnselected(new Set([TEMPORARY_KEY]), OLD,
    [DANGLING_KEY])], [TEMPORARY_KEY]);
check('a cleared section that leaves the list and comes back later is not selected',
    [...newUnselected(newUnselected(new Set([TEMPORARY_KEY]), OLD, [DANGLING_KEY]), [DANGLING_KEY], OLD)],
    [TEMPORARY_KEY]);
check('only the keys of the old list make a selection partial',
    [...newUnselected(new Set([GONE_KEY]), OLD, NEW)], [GONE_KEY]);
check('the first list: all sections are selected', [...newUnselected(ALL, [], NEW)], []);
check('the set of the page does not change', (() => {
    const unselected = new Set([TEMPORARY_KEY]);
    newUnselected(unselected, OLD, NEW);
    return [...unselected];
})(), [TEMPORARY_KEY]);

// The summary of the page header (decision 1.7).
const pageText = unselected => {
    const page = removalList(four, unselected, now);
    return [page.summary, page.detail];
};
check('the summary with all sections selected', pageText(ALL), ['Selected: 5 items, 15 GB', 'Scanned at 11:42']);
check('the summary with a part of the sections', pageText(new Set([CARGO_KEY, TEMPORARY_KEY])),
    ['Selected: 3 items, 9.0 GB', 'Total 5 items, 15 GB. Scanned at 11:42']);
check('the summary with no selection', pageText(new Set(OLD.concat([PULLABLE_KEY, CARGO_KEY]))),
    ['Selected: 0 items, 0 B', 'Total 5 items, 15 GB. Scanned at 11:42']);
check('the summary of a scan of an earlier day', removalList({...four, created: local(2026, 11, 25, 13, 42)},
    ALL, now).detail, 'Scanned at 25 Nov 13:42');
check('the summary of a list with no ID has no selection',
    [removalList({...four, plan_id: undefined}, new Set([CARGO_KEY]), now)].map(page =>
        [page.summary, page.detail, page.canApprove, page.selection]), [['5 items, 15 GB',
        'Scanned at 11:42. The list has no plan ID, thus the window cannot approve it. Update Harava.', false,
        null]]);
check('the page has the selection', summary(removalList(four, new Set([CARGO_KEY]), now).selection),
    summary(selection(four, new Set([CARGO_KEY]))));

// The message when a read gives the list of a new scan (decision 2.5).
const later = {...four, created: local(2026, 11, 26, 13, 5)};
check('a new scan replaced the list', newScanMessage(four, later, now), 'A new scan at 13:05 replaced the list.');
check('the same scan gives no message', newScanMessage(four, {...four, plan_id: 'other'}, now), null);
check('the first list gives no message', newScanMessage(null, four, now), null);
check('an empty list gives no message',
    newScanMessage(four, {...four, plan_id: null, created: null, count: 0, entries: []}, now), null);
check('a list after an empty list gives no message',
    newScanMessage({...four, plan_id: null, created: null, count: 0, entries: []}, later, now), null);

// The question of the red button (decision 3.3).
const ask = (mode, timer, unselected = ALL) =>
    removalQuestion(four, selection(four, unselected), {status: statusOf(mode), timer, now});
const removeList = ask('dry-run', 'off');
check('the question of the list', [removeList.title, removeList.detail, removeList.canTurnOn, removeList.all],
    ['Remove 5 items, 15 GB?', 'Scanned at 11:42', true, true]);
check('the question has the selected sections as text rows', removeList.sections.map(section =>
    [section.title, section.count, section.bytes]), [
    ['Dangling image · container image', 2, 7000000000],
    ['Name of a temporary-file program', 1, 5000000000],
    ['Unused image that can be pulled again · container image', 1, 2000000000],
    ['Cargo build output', 1, 1000000000],
]);
check('with all sections, no line tells the sections that are not selected', removeList.notSelected, null);
check('the button of the question', removeList.button, 'Remove 5 items, 15 GB');
check('the question tells what happens next', removeList.next(false), [
    'Harava examines each item again and skips an item that changed.',
    'The removal is final. There is no trash.',
    'Suggestions and unselected items stay.',
    'Automatic removal stays off.',
]);
check('all sections: the plan with no --only', removeList.command(false),
    ['approve', '--plan', four.plan_id, '--json']);
const someSections = ask('dry-run', 'off', new Set([PULLABLE_KEY, CARGO_KEY]));
check('a part of the sections', [someSections.title, someSections.button, someSections.all,
    someSections.sections.map(section => section.title), someSections.notSelected], [
    'Remove 3 items, 12 GB?', 'Remove 3 items, 12 GB', false,
    ['Dangling image · container image', 'Name of a temporary-file program'],
    'Not selected: 2 groups, 2 items, 3.0 GB. They stay in the list.',
]);
check('a part of the sections: --only for each item of the selected sections', someSections.command(false),
    ['approve', '--plan', four.plan_id, '--only', 'b', '--only', 'c', '--only', 'a', '--json']);
check('one section is not selected', ask('dry-run', 'off', new Set([CARGO_KEY])).notSelected,
    'Not selected: 1 group, 1 item, 1.0 GB. They stay in the list.');
check('one item', ask('dry-run', 'off', new Set([DANGLING_KEY, PULLABLE_KEY, CARGO_KEY])).button,
    'Remove 1 item, 5.0 GB');
check('a key of a section that is gone: all sections and no --only',
    ask('dry-run', 'off', new Set([GONE_KEY])).command(false), ['approve', '--plan', four.plan_id, '--json']);
check('no selected section has no question, because a command with no --only removes all',
    ask('dry-run', 'off', new Set([DANGLING_KEY, TEMPORARY_KEY, PULLABLE_KEY, CARGO_KEY])), null);

// The check box "Turn on automatic removal".
check('in mode apply, the question cannot turn on automatic removal', ask('apply', 'on').canTurnOn, false);
check('all sections and the box on: --apply and no --only', removeList.command(true),
    ['approve', '--plan', four.plan_id, '--apply', '--json']);
check('the hint of the box', removeList.turnOnHint, 'Select all groups on the page to turn on automatic removal.');
check('a part of the sections and the box on is an error', thrown(() => someSections.command(true)),
    'Automatic removal turns on only with all groups.');
check('in mode apply, the box on is an error', thrown(() => ask('apply', 'on').command(true)),
    'The mode is apply already.');
for (const question of [removeList, someSections])
    check(`the box off never gives --apply: ${question.sections.length} sections`,
        question.command(false).includes('--apply'), false);
for (const [timer, text] of [
    ['on', 'Automatic removal turns on: the timer makes its own list and removes it with no question.'],
    ['off', 'The mode changes to apply. Harava removes nothing automatically until the timer runs.'],
    ['unknown', 'The mode changes to apply. Harava removes nothing automatically until the timer runs.'],
]) {
    const question = ask('dry-run', timer);
    check(`line 4 with the box on, timer ${timer}`, question.next(true)[3], text);
    check(`line 4 with the box off, timer ${timer}`, question.next(false)[3], 'Automatic removal stays off.');
    check(`the box changes only line 4, timer ${timer}`, question.next(true).slice(0, 3),
        question.next(false).slice(0, 3));
}

check('a list with no ID has no question', removalQuestion({...four, plan_id: undefined},
    selection(four, ALL), {status: base, timer: 'off', now}), null);
const empty = {...four, plan_id: null, count: 0, entries: []};
check('an empty list has no question', removalQuestion(empty, selection(empty, ALL),
    {status: base, timer: 'off', now}), null);

const automatic = (mode, timer, pause = {}) => automaticText({...statusOf(mode), ...pause}, timer, false, now);
const pauseUntil = {state: 'paused', paused_until: local(2026, 11, 26, 14, 5)};
const pauseForever = {state: 'paused', paused_until: null};
for (const timer of ['on', 'off', 'unknown']) {
    for (const pause of [{}, pauseUntil, pauseForever]) {
        check(`automatic removal in mode dry-run, timer ${timer}, ${JSON.stringify(pause)}`,
            automatic('dry-run', timer, pause), 'Automatic removal stays off.');
    }
}
check('automatic removal in mode apply, timer on', automatic('apply', 'on'),
    'Automatic removal is on: the timer makes its own list and removes it with no question.');
check('automatic removal in mode apply, timer off', automatic('apply', 'off'),
    'Automatic removal is off: the timer does not run.');
check('automatic removal in mode apply, timer unknown', automatic('apply', 'unknown'),
    'The mode is apply: when the timer runs, Harava removes its own list with no question.');
for (const timer of ['on', 'unknown']) {
    check(`automatic removal in mode apply, timer ${timer}, a pause with an end`,
        automatic('apply', timer, pauseUntil), 'Automatic removal is paused until 14:05.');
    check(`automatic removal in mode apply, timer ${timer}, a pause with no end`,
        automatic('apply', timer, pauseForever), 'Automatic removal is paused.');
}
check('automatic removal in mode apply, timer off, a pause', automatic('apply', 'off', pauseUntil),
    'Automatic removal is off: the timer does not run.');
const turnsOn = (timer, pause = {}) => automaticText({...statusOf('dry-run'), ...pause}, timer, true, now);
check('turn on automatic removal, timer on', turnsOn('on'),
    'Automatic removal turns on: the timer makes its own list and removes it with no question.');
check('turn on automatic removal, timer on, a pause with an end', turnsOn('on', pauseUntil),
    'Automatic removal is paused until 14:05.');
check('turn on automatic removal, timer on, a pause with no end', turnsOn('on', pauseForever),
    'Automatic removal is paused.');
for (const timer of ['off', 'unknown']) {
    for (const pause of [{}, pauseUntil]) {
        check(`turn on automatic removal, timer ${timer}, ${JSON.stringify(pause)}`, turnsOn(timer, pause),
            'The mode changes to apply. Harava removes nothing automatically until the timer runs.');
    }
}

// The result of a removal.
const report = {
    version: 1, dry_run: false, removed_count: 60, removed_bytes: 101000000000, skipped: [], failed: [], notes: [],
};
const skip = name => ({id: name, name, path: null, why: 'it changed after the plan'});
const fail = name => ({id: name, name, path: null, why: 'podman: the image is in use'});
check('the result of a full removal', removalResult(report),
    {text: 'Removed 60 items, 101 GB.', stays: false, button: 'History'});
check('the result of one item', removalResult({...report, removed_count: 1}).text, 'Removed 1 item, 101 GB.');
check('a result with skipped and failed items stays',
    removalResult({...report, skipped: [skip('a'), skip('b')], failed: [fail('c')]}),
    {text: 'Removed 60 items, 101 GB. Skipped 2. Failed 1.', stays: true, button: 'Show details'});
check('the result tells why one item was skipped', removalResult({...report, skipped: [skip('tmpk2j4h1x9')]}),
    {text: 'Removed 60 items, 101 GB. Skipped 1. tmpk2j4h1x9: it changed after the plan', stays: true,
        button: 'Show details'});
check('the result tells why one item failed',
    removalResult({...report, removed_count: 0, removed_bytes: 0, failed: [fail('example')]}),
    {text: 'Removed 0 items. Failed 1. example: podman: the image is in use', stays: true, button: 'Show details'});
check('the result shows the notes of harava',
    removalResult({...report, notes: ['The mode is now apply.', '/home/user/src/a: the branch a stays']}),
    {text: 'Removed 60 items, 101 GB.\nThe mode is now apply.\n/home/user/src/a: the branch a stays', stays: true,
        button: 'History'});
const STAYS = 'An item that was not removed stays in the list until the next scan.';
check('the result of the list tells that a skipped item stays',
    removalResult({...report, skipped: [skip('a'), skip('b')], notes: ['A note.']}, true).text,
    `Removed 60 items, 101 GB. Skipped 2.\n${STAYS}\nA note.`);
check('the result of the list tells why one item stays',
    removalResult({...report, failed: [fail('a')]}, true).text,
    `Removed 60 items, 101 GB. Failed 1. a: podman: the image is in use\n${STAYS}`);
check('the result of the list with no skipped item', removalResult(report, true),
    {text: 'Removed 60 items, 101 GB.', stays: false, button: 'History'});

const removedAt = local(2026, 11, 26, 23, 47);
check('a full removal gives no rows above the history', notRemovedRows(report, removedAt, now, '/home/user'), []);
check('the items that a removal did not remove, the failed first', notRemovedRows({
    ...report,
    skipped: [{...skip('a'), path: '/home/user/tmp/a'}],
    failed: [fail('c3b1e0f2a9d4')],
}, removedAt, now, '/home/user'), [
    {header: 'Not removed', note: '23:47 · 1 failed · 1 skipped'},
    {title: 'c3b1e0f2a9d4', size: '', band: null, detail: 'Failed: podman: the image is in use'},
    {title: '~/tmp/a', size: '', band: null, detail: 'Skipped: it changed after the plan'},
]);

const [goCache, temporary] = pending.entries;
const one = approveOne(temporary, '/home/user');
check('the approval of one entry asks', [one.question.title, labels(one.question)],
    ['Remove ~/tmp/tmpk2j4h1x9, 1.0 GB?', ['Remove this item']]);
check('the approval of one entry', one.command(pending),
    ['approve', '--plan', pending.plan_id, '--only', temporary.id, '--json']);
check('the approval of one entry in a newer plan', one.command({...pending, plan_id: 'new', entries: [temporary]}),
    ['approve', '--plan', 'new', '--only', temporary.id, '--json']);
const refused = plan => {
    try {
        return one.command(plan);
    } catch (error) {
        return error.message;
    }
};
const changed = 'The item changed after the window showed it, thus Harava did not remove it.';
check('an entry that changed is refused', refused({...pending, entries: [goCache, {...temporary, bytes: 1}]}), changed);
check('an entry that is gone is refused', refused({...pending, entries: [goCache]}), changed);
check('an entry of a plan with no ID is refused', refused({...pending, plan_id: undefined}), changed);
check('an entry with no plan is refused', refused({...pending, plan_id: null, entries: []}), changed);


// One row for many small items of one directory.
const small = (id, {directory = '/home/user/tmp', bytes = 20000, itemClass = 'temporary', reason = 'temp_name'} = {}) =>
    ({...listed(id, bytes, itemClass, reason, 'name of a temporary-file program'), path: `${directory}/${id}`});
const many = (count, prefix, options = {}) =>
    Array.from({length: count}, (_, i) => small(`${prefix}${i}`, {...options, bytes: (options.bytes ?? 20000) + i}));
const planOf = entries => ({...four, entries});
const shape = rows => rows.map(row => row.group ? `group ${row.group.count}` : row.entry.id);
const closed = new Set();
// The rows of the entries of one section, in a list with a plan ID.
const rowsOf = (entries, openGroups = closed) => listRows(entries, openGroups, true);
const [groupOfTen] = rowsOf(many(10, 'n'));
check('10 small entries make one group row', shape([groupOfTen]), ['group 10']);
check('the group row', [groupOfTen.group.key, groupOfTen.group.directory, groupOfTen.group.bytes,
    groupOfTen.canApprove], [JSON.stringify(['/home/user/tmp', 'temporary', 'temp_name']), '/home/user/tmp',
    200045, true]);
check('the row data of a group does not tell if it is open, so that the arrow keeps its widget',
    Object.keys(groupOfTen).sort(), ['canApprove', 'group']);
check('the constants', [GROUP_MIN_COUNT, GROUP_MAX_BYTES], [10, 100e6]);
check('9 small entries make no group', shape(rowsOf(many(9, 'n'))).length, 9);
check('9 single rows are not members', rowsOf(many(9, 'n')).every(row => row.member === false), true);
const large = small('large', {bytes: 100e6});
check('an entry of 100 MB stays out of the group', shape(rowsOf([...many(10, 'n'), large])),
    ['large', 'group 10']);
check('9 small entries and one of 100 MB make no group',
    shape(rowsOf([...many(9, 'n'), large])).filter(text => text.startsWith('group')), []);
check('a different directory makes a different group',
    shape(rowsOf([...many(10, 'a'), ...many(10, 'b', {directory: '/home/user/other', bytes: 30000})])),
    ['group 10', 'group 10']);
check('a different class makes a different group', rowsOf([...many(10, 'a'),
    ...many(10, 'b', {itemClass: 'build_output', bytes: 30000})]).map(row => row.group.key), [
    JSON.stringify(['/home/user/tmp', 'build_output', 'temp_name']),
    JSON.stringify(['/home/user/tmp', 'temporary', 'temp_name']),
]);
check('a different reason makes a different group', rowsOf([...many(10, 'a'),
    ...many(10, 'b', {reason: 'cachedir_tag', bytes: 10})]).map(row => row.group.count), [10, 10]);
check('an entry with no path is never in a group',
    shape(rowsOf(Array.from({length: 12}, (_, i) => listed(`p${i}`, 1000, 'container_image',
        'dangling_image', 'dangling image')))).length, 12);
const ordered = rowsOf([small('mid', {bytes: 150e6}), ...many(10, 'n'), small('top', {bytes: 5e9}),
    small('low', {bytes: 100, directory: '/home/user/other'})]);
check('the rows by size, a group at the place of its sum', shape(ordered), ['top', 'mid', 'group 10', 'low']);
const opened = rowsOf([small('top', {bytes: 5e9}), ...many(10, 'n')], new Set([groupOfTen.group.key]));
check('an open group gives its members after its row, the largest first', [shape(opened.slice(0, 2)),
    ...opened.slice(2).map(row => [row.entry.id, row.member])].flat(2), ['top', 'group 10',
    ...Array.from({length: 10}, (_, i) => [`n${9 - i}`, true])].flat());
check('a group of a list with no ID has no approval', listRows(many(10, 'n'), closed, false)[0].canApprove, false);

// The sections of the page: one for each class and reason, the largest
// first. Only an open section gives the rows of its entries.
const sectionList = planOf([
    small('top', {bytes: 5e9}),
    ...many(10, 'n'),
    listed('b', 4000000000, 'container_image', 'dangling_image', 'dangling image'),
    listed('c', 3000000000, 'container_image', 'dangling_image', 'dangling image'),
    listed('e', 1000000000, 'build_output', 'cargo_target', 'Cargo build output'),
]);
const sectionShape = rows => rows.map(row => row.section ? `section ${row.section.key}` : shape([row])[0]);
check('closed sections: one header row for each class and reason, the largest first',
    listSections(sectionList, closed, closed), [
        {section: {key: DANGLING_KEY, title: 'Dangling image · container image', count: 2, bytes: 7000000000},
            canApprove: true},
        {section: {key: TEMPORARY_KEY, title: 'Name of a temporary-file program', count: 11, bytes: 5000200045},
            canApprove: true},
        {section: {key: CARGO_KEY, title: 'Cargo build output', count: 1, bytes: 1000000000}, canApprove: true},
    ]);
check('the keys of the sections are the keys of the groups of the question',
    listSections(sectionList, closed, closed).map(row => row.section.key),
    removalGroups(sectionList.entries).map(group => group.key));
check('an open section gives the rows of its entries after its header, with its directory group',
    sectionShape(listSections(sectionList, new Set([TEMPORARY_KEY]), closed)),
    [`section ${DANGLING_KEY}`, `section ${TEMPORARY_KEY}`, 'top', 'group 10', `section ${CARGO_KEY}`]);
check('the rows of an open section are the rows of listRows for its entries',
    listSections(sectionList, new Set([TEMPORARY_KEY]), closed).slice(2, 4),
    rowsOf(sectionList.entries.filter(entry => entry.class === 'temporary')));
check('all sections open, and an open directory group with its members',
    sectionShape(listSections(sectionList, new Set([DANGLING_KEY, TEMPORARY_KEY, CARGO_KEY]),
        new Set([groupOfTen.group.key]))), [
        `section ${DANGLING_KEY}`, 'b', 'c',
        `section ${TEMPORARY_KEY}`, 'top', 'group 10', ...Array.from({length: 10}, (_, i) => `n${9 - i}`),
        `section ${CARGO_KEY}`, 'e',
    ]);
check('an open directory group of a closed section gives no rows',
    sectionShape(listSections(sectionList, closed, new Set([groupOfTen.group.key]))).length, 3);
check('the key of an open section that is gone changes nothing',
    sectionShape(listSections(sectionList, new Set([JSON.stringify(['worktree', 'merged_pull_request'])]), closed))
        .length, 3);
check('the header and the rows of a section of a list with no ID have no approval',
    listSections({...sectionList, plan_id: undefined}, new Set([CARGO_KEY]), closed).slice(-2)
        .map(row => row.canApprove), [false, false]);

// The identity of a row: the same for the row of the same section, group
// or entry also when its data changes, for example the count of a section.
const allOpen = new Set([DANGLING_KEY, TEMPORARY_KEY, CARGO_KEY]);
const identities = rows => rows.map(listRowKey);
const sectionRows = listSections(sectionList, allOpen, closed);
check('each row of the page has its own identity', new Set(identities(sectionRows)).size, sectionRows.length);
const smallerC = listSections(planOf(sectionList.entries.map(entry => entry.id === 'c'
    ? {...entry, bytes: 2500000000} : entry)), allOpen, closed);
check('a section and an entry keep their identity when their size changes',
    [identities(smallerC), smallerC.map(row => JSON.stringify(row)).filter((key, i) =>
        key !== JSON.stringify(sectionRows[i])).length], [identities(sectionRows), 2]);

// The removal of a group row.
const groupRow = rowsOf([...many(12, 'g'), small('top', {bytes: 5e9})])
    .find(row => row.group).group;
const removeGroupRow = approveGroup(groupRow, '/home/user');
check('the removal of a group asks', [removeGroupRow.question.title, labels(removeGroupRow.question),
    removeGroupRow.question.rows.length, removeGroupRow.question.rows[0]], [
    'Remove 12 items in ~/tmp, 240 kB?', ['Remove these 12'], 12,
    {title: '~/tmp/g11', size: '20 kB', detail: 'name of a temporary-file program'},
]);
const groupPlan = planOf([small('top', {bytes: 5e9}), ...groupRow.entries]);
const groupOnly = groupRow.entries.flatMap(entry => ['--only', entry.id]);
check('the removal of a group: --only for exactly the shown members', removeGroupRow.command(groupPlan),
    ['approve', '--plan', four.plan_id, ...groupOnly, '--json']);
check('the removal of a group takes the plan ID of the time of the command',
    removeGroupRow.command({...groupPlan, plan_id: 'newer'}), ['approve', '--plan', 'newer', ...groupOnly, '--json']);
check('the removal of a group ignores new entries of the plan',
    removeGroupRow.command({...groupPlan, entries: [...groupPlan.entries, small('new')]}).filter(word => word === 'new'),
    []);
const GROUP_CHANGED = 'An item changed after the window showed it, thus Harava removed nothing.';
const refusedGroup = (group, plan) => thrown(() => approveGroup(group, '/home/user').command(plan));
check('a member that changed is refused', refusedGroup(groupRow,
    planOf(groupRow.entries.map((entry, i) => i === 3 ? {...entry, bytes: 1} : entry))), GROUP_CHANGED);
check('a member that is gone is refused', refusedGroup(groupRow, planOf(groupRow.entries.slice(1))), GROUP_CHANGED);
check('a plan with no ID is refused', refusedGroup(groupRow, {...groupPlan, plan_id: undefined}), GROUP_CHANGED);
check('no plan is refused', refusedGroup(groupRow, {...groupPlan, plan_id: null, entries: []}), GROUP_CHANGED);
check('a group with no members never gives a command with no --only',
    refusedGroup({...groupRow, entries: [], count: 0}, groupPlan), GROUP_CHANGED);

// "Keep" of a row of the removal list.
const KEPT_ITEM = 'Harava keeps ~/tmp/tmpk2j4h1x9. The removal list does not show it. You can cancel the ' +
    'decision on the page Exceptions of the settings. Then the next scan lists it again.';
check('Keep of an entry asks nothing and keeps its ID', keepEntry(temporary, '/home/user'),
    {args: ['keep', temporary.id], message: KEPT_ITEM});
check('Keep of an entry with no path tells its name',
    keepEntry({...temporary, path: null, name: 'example-volume'}, '/home/user').message
        .startsWith('Harava keeps example-volume. '), true);
const keepGroupRow = keepGroupQuestion(groupRow, '/home/user');
check('Keep of a directory group asks', keepGroupRow.question, {
    title: 'Keep 12 items in ~/tmp?',
    body: 'Harava does not remove these items and does not list them. The page Exceptions of the settings ' +
        'shows them as one decision, and "Cancel" there lists them again at the next scan. New items in ' +
        '~/tmp are not kept.',
    rows: [],
    choices: [{label: 'Keep these 12', value: 'keep', destructive: false}],
});
check('Keep of a directory group: one group decision for exactly the shown members', keepGroupRow.args,
    ['keep', '--group', '12 items in ~/tmp', ...groupRow.entries.map(entry => entry.id)]);
check('the message after Keep of a directory group', keepGroupRow.message,
    'Harava keeps 12 items in ~/tmp. The removal list does not show them. You can cancel the decision on ' +
    'the page Exceptions of the settings. Then the next scan lists them again.');

// From a list row to the rule setting.
const GO_SETTING = {key: 'go_cache_limit', root: null, kind: 'size', title: 'Go build cache limit'};
const TEMPORARY_SETTING = {key: 'age_days.temporary', root: null, kind: 'days', title: 'Temporary file age limit'};
const ROOT_SETTING = {key: 'build_output_age_days', root: '~/tmp', kind: 'days', title: 'Build output age limit'};
check('the fixture has the setting field', pending.entries.map(entry => entry.setting),
    [GO_SETTING, TEMPORARY_SETTING]);
const ruleOf = (entry, setting) => ruleQuestion({...entry, setting}, '/home/user');
check('the rule question of a size', ruleOf(goCache, GO_SETTING), {
    title: 'Rule for ~/.cache/go-build',
    body: 'Go build cache is larger than its limit: 16G is more than the limit 15G.\n\n' +
        'A new value does not change the list until the next scan.',
    setting: GO_SETTING,
    name: 'Go build cache limit',
    hint: 'A size with K, M, G or T, for example 15G.',
});
check('the rule question of days', ruleOf(temporary, TEMPORARY_SETTING), {
    title: 'Rule for ~/tmp/tmpk2j4h1x9',
    body: 'Name of a temporary-file program: the name matches tmp followed by 8 characters.\n\n' +
        'A new value does not change the list until the next scan.',
    setting: TEMPORARY_SETTING,
    name: 'Temporary file age limit',
    hint: 'A number of days, 1 or more.',
});
check('the rule question of the days of a root', [ruleOf(temporary, ROOT_SETTING).name,
    ruleOf(temporary, ROOT_SETTING).hint], [
    'Build output age limit of ~/tmp',
    'A number of days. 0 uses the default of the policy of the cleaning path.',
]);
const noSetting = reason => ruleQuestion({...temporary, reason, setting: null}, '/home/user');
check('a standing rule has no setting', [noSetting('standing_remove').setting,
    noSetting('standing_remove').body.split('\n\n')[1]],
[null, 'A standing rule puts this item in the list. Cancel the rule on the page Exceptions of the settings.']);
check('a merged pull request has no limit', noSetting('merged_pull_request').body.split('\n\n')[1],
    'This rule has no limit. Only the policy of the cleaning path decides it. ' +
    'Change the policy on the page Paths of the settings.');
check('an entry of an older harava has no setting', ruleQuestion({...temporary, setting: undefined}, '/home/user'),
    {
        title: 'Rule for ~/tmp/tmpk2j4h1x9',
        body: 'Name of a temporary-file program: the name matches tmp followed by 8 characters.\n\n' +
            'The window does not know the setting of this rule. Change it in the settings.',
        setting: null,
        name: null,
        hint: null,
    });
const ruleGroup = groupRuleEntry({...groupRow, entries: groupRow.entries.map(entry =>
    ({...entry, setting: TEMPORARY_SETTING}))}, '/home/user');
check('the rule question of a group row', [ruleQuestion(ruleGroup, '/home/user').title, ruleGroup.evidence,
    ruleGroup.setting], ['Rule for 12 items in ~/tmp', 'each smaller than 100 MB', TEMPORARY_SETTING]);

const STALE = 'The list is from the scan before this change.';
check('the command of a size', ruleCommand(GO_SETTING, '20G', null),
    {args: ['config', 'set', 'go_cache_limit', '20G'], message: `Go build cache limit is 20G now. ${STALE}`});
check('the command of days', ruleCommand(TEMPORARY_SETTING, 2, null),
    {args: ['config', 'set', 'age_days.temporary', '2'], message: `Temporary file age limit is 2 days now. ${STALE}`});
check('one day', ruleCommand(TEMPORARY_SETTING, 1, null).message, `Temporary file age limit is 1 day now. ${STALE}`);
const rootsNow = [{path: '~/src/worktrees'}, {path: '~/tmp'}];
check('the command of a root uses the index of the roots at the time of the command',
    ruleCommand(ROOT_SETTING, 5, rootsNow), {
        args: ['config', 'set', 'roots.1.build_output_age_days', '5'],
        message: `Build output age limit of ~/tmp is 5 days now. ${STALE}`,
    });
check('0 days of a root saves null', ruleCommand(ROOT_SETTING, 0, rootsNow), {
    args: ['config', 'set', 'roots.1.build_output_age_days', 'null'],
    message: `Build output age limit of ~/tmp is the default of the policy now. ${STALE}`,
});
check('a root that is gone gives no command', thrown(() => ruleCommand(ROOT_SETTING, 5, [{path: '~/src'}])),
    '~/tmp is not a cleaning path now. Harava did not change the setting.');
check('days below 1 give no command', thrown(() => ruleCommand(TEMPORARY_SETTING, 0, null)),
    '0 is not a number of days of 1 or more. Harava did not change the setting.');
check('days below 0 of a root give no command', thrown(() => ruleCommand(ROOT_SETTING, -1, rootsNow)),
    '-1 is not a number of days of 0 or more. Harava did not change the setting.');
check('a size with no unit gives no command', thrown(() => ruleCommand(GO_SETTING, '20', null)),
    '"20" is not a size, for example 15G. Harava did not change the setting.');
check('an empty size gives no command', thrown(() => ruleCommand(GO_SETTING, ' ', null)),
    '"" is not a size, for example 15G. Harava did not change the setting.');

// "Keep…" of an image row of the removal list.
const IMAGE_ID = '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef';
const image = (names, reason) => ({
    ...listed('image', 620000000, 'container_image', reason, 'image'),
    action: {type: 'podman_image_rm', id: IMAGE_ID, names, repo_digests: []},
});
const namedImage = image(['registry.fedoraproject.org/fedora:44', 'localhost/fedora:mine'], 'pullable_image');
const danglingImage = image([], 'dangling_image');
check('the keep question of a named image', keepImageQuestion(namedImage), {
    title: 'Keep registry.fedoraproject.org/fedora:44?',
    body: 'Harava never removes or suggests this image. The rule follows the name: a new pull of the name ' +
        'moves the rule to the new image. You can remove the rule on the page Exceptions of the settings.',
    value: 'registry.fedoraproject.org/fedora:44',
    added: 'Harava keeps registry.fedoraproject.org/fedora:44 now. The removal list does not show it.',
    already: 'Harava keeps registry.fedoraproject.org/fedora:44 already. The removal list does not show it now.',
});
check('the keep question of an image from a pull by digest saves the full name', (({title, value}) => [title, value])(
    keepImageQuestion(image([`ghcr.io/team/lint@sha256:${DIGEST}`], 'pullable_image'))),
['Keep ghcr.io/team/lint@sha256:32dac941?', `ghcr.io/team/lint@sha256:${DIGEST}`]);
check('the keep question of a dangling image saves the full ID', keepImageQuestion(danglingImage), {
    title: 'Keep image 0123456789ab?',
    body: 'Harava never removes or suggests this image. ' +
        'You can remove the rule on the page Exceptions of the settings.',
    value: IMAGE_ID,
    added: 'Harava keeps image 0123456789ab now. The removal list does not show it.',
    already: 'Harava keeps image 0123456789ab already. The removal list does not show it now.',
});
check('an ID with sha256: has a short ID with no prefix',
    keepImageQuestion({...danglingImage, action: {...danglingImage.action, id: `sha256:${IMAGE_ID}`}}).title,
    'Keep image 0123456789ab?');
check('only an image has a keep question', [goCache, temporary, {...namedImage, action: {type: 'podman_volume_rm',
    name: 'myapp-cache', created: '2026-11-20T12:00:00Z'}}, {...namedImage, action: null}].map(keepImageQuestion),
[null, null, null, null]);
check('Keep adds the value to the kept images of the time of the command',
    keepImageCommand('fedora:44', ['quay.io/example/tool']),
    ['config', 'set', 'keep_images', '["quay.io/example/tool","fedora:44"]']);
check('Keep with no kept images', keepImageCommand(IMAGE_ID, []),
    ['config', 'set', 'keep_images', `["${IMAGE_ID}"]`]);
check('a value that is in the kept images keeps the list',
    keepImageCommand('fedora:44', ['quay.io/example/tool', 'fedora:44']),
    ['config', 'set', 'keep_images', '["quay.io/example/tool","fedora:44"]']);
const dryRun = {...base, mode: 'dry-run', pending_count: 2, recent: base.recent.map(e => ({...e, dry_run: true}))};
check('Show all of a dry run shows its list', showAllPage(dryRun), 'list');
check('Show all with removals shows the history', showAllPage({...dryRun, recent: base.recent}), 'history');
check('Show all with no list shows the history', showAllPage({...dryRun, pending_count: 0}), 'history');
check('Show all of a dry run in apply mode shows its list', showAllPage({...dryRun, mode: 'apply'}), 'list');
check('Show all with removals in apply mode shows the history',
    showAllPage({...dryRun, mode: 'apply', recent: base.recent}), 'history');

check('the version is the version of harava', haravaVersion(base), 'v0.1.0');
check('the version is dev with no status', haravaVersion(null), 'dev');
check('the version is dev with no version in the status', haravaVersion({}), 'dev');

check('the history has a header for each group', historyRows([
    entry(local(2026, 11, 26, 11), 100, true),
    entry(local(2026, 11, 25, 18), 300),
].map(e => ({...e, name: 'x', path: null, class: 'temporary', trigger: 'auto'})), now, '/home/user')
    .map(row => row.header ?? row.title), ['Today', 'x', 'Yesterday', 'x']);

for (const [bytes, band] of [[0, null], [99_999_999, null], [100e6, 'yellow'], [999_999_999, 'yellow'],
    [1e9, 'brown'], [9_999_999_999, 'brown'], [1e10, 'orange']])
    check(`the size band of ${bytes} bytes`, sizeBand(bytes), band);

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

// Live removal progress formatting.
check('progressStatus before first event with known total',
    progressStatus({kind: 'remove', total: 1585, stopping: false}, null, 0), {
        tooltip: 'Removing 1585 items…',
        buttonTooltip: 'Removing 1585 items… Click to stop.',
        counter: null,
        button: 'Stop',
    });
check('progressStatus for non-removal task with queued items',
    progressStatus({kind: 'scan', label: 'Scanning…'}, null, 2), {
        tooltip: 'Scanning…\n2 more waiting.',
        buttonTooltip: 'Scanning…',
        counter: null,
        button: 'Scanning…',
    });
check('progressStatus with active item and freed bytes',
    progressStatus({kind: 'remove', total: 1585, stopping: false}, {
        done: 41, total: 1585, current: 'myapp-cache', removed_bytes: 2.4e9,
    }, 0), {
        tooltip: 'Removing 42 of 1585 items: myapp-cache (2.4 GB freed)',
        buttonTooltip: 'Removing 42 of 1585 items: myapp-cache (2.4 GB freed). Click to stop.',
        counter: '42 / 1585',
        button: 'Stop (42 / 1585)',
    });
check('progressStatus singular item with 0 freed bytes omits bytes',
    progressStatus({kind: 'remove', total: 1, stopping: false}, {
        done: 0, total: 1, current: 'myapp-cache', removed_bytes: 0,
    }, 0), {
        tooltip: 'Removing 1 of 1 item: myapp-cache',
        buttonTooltip: 'Removing 1 of 1 item: myapp-cache. Click to stop.',
        counter: '1 / 1',
        button: 'Stop (1 / 1)',
    });
check('progressStatus after item finishes with current null shows done count',
    progressStatus({kind: 'remove', total: 1585, stopping: false}, {
        done: 42, total: 1585, current: null, removed_bytes: 12e9,
    }, 1), {
        tooltip: 'Removing 42 of 1585 items (12 GB freed)\n1 more waiting.',
        buttonTooltip: 'Removing 42 of 1585 items (12 GB freed). Click to stop.',
        counter: '42 / 1585',
        button: 'Stop (42 / 1585)',
    });
check('progressStatus while stopping',
    progressStatus({kind: 'remove', total: 1585, stopping: true}, {
        done: 42, total: 1585, current: 'myapp-cache', removed_bytes: 12e9,
    }, 0), {
        tooltip: 'Stopping after 42 of 1585 items…',
        buttonTooltip: 'Stopping after 42 of 1585 items…',
        counter: null,
        button: 'Stopping…',
    });
check('progressStatus while stopping before first event',
    progressStatus({kind: 'remove', total: 0, stopping: true}, null, 0), {
        tooltip: 'Stopping removal…',
        buttonTooltip: 'Stopping removal…',
        counter: null,
        button: 'Stopping…',
    });

// Stopped removalResult formatting.
check('removalResult when list approval stopped early',
    removalResult({
        version: 1, dry_run: false, stopped: true, remaining_count: 1543,
        removed_count: 42, removed_bytes: 12e9, skipped: [], failed: [], notes: [],
    }, true), {
        text: 'Stopped. Removed 42 items, 12 GB. 1543 items stay in the list.',
        stays: true,
        button: 'History',
    });
check('removalResult when suggestion removal stopped with one failed item',
    removalResult({
        version: 1, dry_run: false, stopped: true, remaining_count: 1,
        removed_count: 1, removed_bytes: 1e6, skipped: [],
        failed: [{id: 'x', name: 'myapp-cache', path: null, why: 'stopped before removal finished'}],
        notes: [],
    }, false), {
        text: 'Stopped. Removed 1 item, 1.0 MB. 1 item remaining. Failed 1. myapp-cache: stopped before removal finished',
        stays: true,
        button: 'Show details',
    });

if (failures > 0) {
    print(`${failures} failed`);
    System.exit(1);
}
print('all passed');
