// Pure helpers for the menu: text formats and the decisions that follow from
// one `harava status` (docs/status.md). No GNOME imports, so that
// test/unit.js can run them in plain gjs.

const UNITS = ['B', 'kB', 'MB', 'GB', 'TB', 'PB'];
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun',
    'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

// The parts that are not empty, as one line.
export function details(...parts) {
    return parts.filter(part => part).join(' · ');
}

export function plural(count, one, many) {
    return `${count} ${count === 1 ? one : many}`;
}

// Decimal units, as the GNOME file manager shows them: "8.3 GB", "618 GB".
export function formatBytes(bytes) {
    let value = bytes;
    let unit = 0;
    while (value >= 1000 && unit < UNITS.length - 1) {
        value /= 1000;
        unit++;
    }
    if (unit === 0)
        return `${bytes} B`;
    const number = value < 10 ? value.toFixed(1) : Math.round(value).toString();
    return `${number} ${UNITS[unit]}`;
}

// The color band of the size of a history entry: null below 100 MB, then
// yellow, brown and orange at 100 MB, 1 GB and 10 GB.
export function sizeBand(bytes) {
    if (bytes >= 10e9)
        return 'orange';
    if (bytes >= 1e9)
        return 'brown';
    return bytes >= 100e6 ? 'yellow' : null;
}

export function freePercent(status) {
    if (status.total_bytes <= 0)
        return 0;
    return Math.floor(status.free_bytes * 100 / status.total_bytes);
}

export function targetBytes(status) {
    return Math.round(status.total_bytes * status.target_free_percent / 100);
}

export function isBelowTarget(status) {
    return status.free_bytes * 100 < status.target_free_percent * status.total_bytes;
}

// The color of the top bar text: orange below the target, red below half
// of the target (ADR 0003).
export function spaceLevel(status) {
    if (status.free_bytes * 200 < status.target_free_percent * status.total_bytes)
        return 'critical';
    return isBelowTarget(status) ? 'warning' : 'normal';
}

// The extension runs one `harava scan` each time free space crosses below
// the target. The first status after enable is the base line, not a crossing.
// A change of the target is not a crossing either: only two statuses with the
// same target count.
export function crossedBelowTarget(previous, status) {
    return previous !== null &&
        previous.target_free_percent === status.target_free_percent &&
        !isBelowTarget(previous) && isBelowTarget(status);
}

// Items of the suggestion list: a group gives its members.
export function suggestedItems(status) {
    return status.suggestions.flatMap(s => s.kind === 'group' ? s.members : [s]);
}

// The text of the menu message for a new `last_scan` (docs/status.md): it
// has new suggestions, or free space is below the target. Null when there
// is nothing to tell, and for the first status after enable.
export function scanMessage(previous, status) {
    if (previous === null || status.last_scan === null ||
        status.last_scan === previous.last_scan)
        return null;
    const known = new Set(suggestedItems(previous).map(s => s.id));
    const fresh = suggestedItems(status).filter(s => !known.has(s.id));
    const lines = [];
    if (fresh.length > 0) {
        const bytes = fresh.reduce((sum, s) => sum + s.bytes, 0);
        const noun = fresh.length === 1 ? 'suggested removal' : 'suggested removals';
        lines.push(`${fresh.length} new ${noun}, ${formatBytes(bytes)}.`);
    }
    if (isBelowTarget(status)) {
        lines.push(`Free space is ${freePercent(status)}%, below the target of ` +
            `${status.target_free_percent}%.`);
    }
    return lines.length > 0 ? lines.join('\n') : null;
}

export function formatAgo(time, now) {
    const seconds = Math.max(0, Math.floor((now - Date.parse(time)) / 1000));
    if (seconds < 60)
        return 'just now';
    if (seconds < 3600)
        return `${Math.floor(seconds / 60)}m ago`;
    if (seconds < 86400)
        return `${Math.floor(seconds / 3600)}h ago`;
    return `${Math.floor(seconds / 86400)}d ago`;
}

export function formatDay(time) {
    const date = new Date(time);
    return `${date.getDate()} ${MONTHS[date.getMonth()]}`;
}

function startOfDay(date) {
    const start = new Date(date);
    start.setHours(0, 0, 0, 0);
    return start;
}

// "14:05" for a time today, else "28 Nov 14:05": the month name stands
// between the numbers of the day and of the clock. Local time.
export function formatClock(time, now) {
    const date = new Date(time);
    const hours = String(date.getHours()).padStart(2, '0');
    const minutes = String(date.getMinutes()).padStart(2, '0');
    const clock = `${hours}:${minutes}`;
    if (startOfDay(date).getTime() === startOfDay(now).getTime())
        return clock;
    return `${formatDay(time)} ${clock}`;
}

export function formatAgeDays(days) {
    if (days === null)
        return 'age unknown';
    return days === 1 ? '1 day old' : `${days} days old`;
}

export function classLabel(name) {
    return name.replaceAll('_', ' ');
}

export function tildePath(path, home) {
    if (path === home)
        return '~';
    if (path.startsWith(`${home}/`))
        return `~${path.slice(home.length)}`;
    return path;
}

// An image name from a pull by digest with 8 characters of the digest, as
// harava names the image in a list.
export function shortImageName(name) {
    return name.replace(/@sha256:([0-9a-f]{8})[0-9a-f]+$/, '@sha256:$1');
}

// The name of a history entry: its path, or the name of an object. The
// history of an older harava has the full digest of an image.
export function historyName(entry, home) {
    return entry.path ? tildePath(entry.path, home) : shortImageName(entry.name);
}

// The tags of the "RECENT ACTIVITY" header. They tell what the icons of the
// rows mean. When all rows are removals, there is no tag.
export function recentTags(entries) {
    const dryRun = entries.some(entry => entry.dry_run);
    return {dryRun, removed: dryRun && entries.some(entry => !entry.dry_run)};
}

// The page of "Show all". When the recent rows are only a dry run, they are
// the items of the removal list, where a person can decide about them.
export function showAllPage(status) {
    const isList = status.pending_count > 0 && status.recent.every(entry => entry.dry_run);
    return isList ? 'list' : 'history';
}

// The version of harava, or "dev" when it is not known: harava is missing, or
// the status is not read yet.
export function haravaVersion(status) {
    return status?.harava_version || 'dev';
}

// "Today", "Yesterday", "This week" (since Monday) and "Older", in local
// time. Only groups with entries, the largest entry first. The sums leave out
// dry run lines, as the freed sums of `harava status` do.
export function groupHistory(entries, now) {
    const today = startOfDay(now);
    const yesterday = new Date(today);
    yesterday.setDate(today.getDate() - 1);
    const week = new Date(today);
    week.setDate(today.getDate() - (today.getDay() + 6) % 7);
    const groups = [
        {title: 'Today', from: today},
        {title: 'Yesterday', from: yesterday},
        {title: 'This week', from: week},
        {title: 'Older', from: new Date(0)},
    ].map(group => ({...group, entries: [], freedBytes: 0, dryRunBytes: 0}));
    for (const entry of entries) {
        const time = Date.parse(entry.time);
        const group = groups.find(g => time >= g.from.getTime());
        group.entries.push(entry);
        if (entry.dry_run)
            group.dryRunBytes += entry.bytes;
        else
            group.freedBytes += entry.bytes;
    }
    for (const group of groups)
        group.entries.sort((a, b) => b.bytes - a.bytes);
    return groups.filter(g => g.entries.length > 0);
}
