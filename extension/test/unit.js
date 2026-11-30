// Unit tests for format.js. Run with: gjs -m extension/test/unit.js
// They need no GNOME Shell. The times are local times, so that the result
// does not depend on the time zone of the machine.
import Gio from 'gi://Gio';
import System from 'system';

import {
    crossedBelowTarget, formatAgeDays, formatAgo, formatBytes, formatClock,
    freePercent, groupHistory, isBelowTarget, recentTags, scanMessage, spaceLevel,
    suggestedItems, targetBytes, tildePath,
} from '../format.js';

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

const monday = new Date(2026, 10, 23, 12, 0);
check('on a Monday, Sunday is yesterday and nothing is "This week"',
    groupHistory([entry(local(2026, 11, 22, 9), 1), entry(local(2026, 11, 20, 9), 2)], monday)
        .map(g => g.title), ['Yesterday', 'Older']);

if (failures > 0) {
    print(`${failures} failed`);
    System.exit(1);
}
print('all passed');
