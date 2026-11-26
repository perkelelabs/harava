//! `history.jsonl`: one `HistoryEntry` for each line, the oldest first.
//!
//! The lines are the history entry object of docs/status.md, with no version
//! field of their own: the format version of docs/status.md applies. A
//! reader skips a line that is not valid, for example a line that a crash
//! cut, with a note that names its line number. It does not change the
//! file.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::model::HistoryEntry;
use crate::paths::Paths;

/// The size of a block that [`tail_lines`] reads from the end of the file.
const TAIL_BLOCK: usize = 64 * 1024;

/// Adds the entries at the end of the history. The engine calls it while it
/// holds the lock, so that two runs do not write at the same time.
pub fn append_history(paths: &Paths, entries: &[HistoryEntry]) -> anyhow::Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let path = paths.history_file();
    let mut text = Vec::new();
    for entry in entries {
        serde_json::to_writer(&mut text, entry)?;
        text.push(b'\n');
    }
    let mut append = || -> io::Result<()> {
        fs::create_dir_all(paths.state_dir())?;
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)?;
        let length = file.metadata()?.len();
        if length > 0 {
            let mut last = [0];
            file.read_exact_at(&mut last, length - 1)?;
            if last != *b"\n" {
                // A crash cut the last line. The new entries start on a new
                // line, so that they stay valid.
                text.insert(0, b'\n');
            }
        }
        let result = file.write_all(&text).and_then(|()| file.sync_data());
        if result.is_err() {
            // A full disk can write a part of a line. Remove the part, so that
            // the file stays valid.
            let _ = file.set_len(length);
        }
        result
    };
    append().with_context(|| format!("cannot write {}", path.display()))
}

/// The history, the newest first. With `limit`, only the newest `limit`
/// lines; then only the end of the file is read. A line that is not valid is
/// skipped, with a note on standard error.
pub fn read_history(paths: &Paths, limit: Option<usize>) -> anyhow::Result<Vec<HistoryEntry>> {
    let history = load_history(paths, limit)?;
    print_notes(&history.notes);
    Ok(history.entries)
}

/// The entries of the history, and a note for each line that is not valid.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct History {
    /// The newest first.
    pub entries: Vec<HistoryEntry>,
    pub notes: Vec<String>,
}

/// [`read_history`], with the notes for the caller.
pub fn load_history(paths: &Paths, limit: Option<usize>) -> anyhow::Result<History> {
    let path = paths.history_file();
    let mut history = History::default();
    let Some(mut file) = open(&path)? else {
        return Ok(history);
    };
    let Some(limit) = limit else {
        history.notes = for_each_entry(&path, file, |entry| history.entries.push(entry))?;
        history.entries.reverse();
        return Ok(history);
    };
    let lines = tail_lines(&mut file, limit, TAIL_BLOCK)
        .with_context(|| format!("cannot read {}", path.display()))?;
    for (index, line) in lines.iter().enumerate() {
        match serde_json::from_slice(line) {
            Ok(entry) => history.entries.push(entry),
            Err(_) => history.notes.push(format!(
                "{}: line {} from the end is not a valid history entry: harava skips it",
                path.display(),
                index + 1
            )),
        }
    }
    Ok(history)
}

fn print_notes(notes: &[String]) {
    for note in notes {
        eprintln!("harava: note: {note}");
    }
}

/// The sums of the removals. Dry run lines are not included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FreedSums {
    /// Since 00:00 local time.
    pub today_bytes: u64,
    pub total_bytes: u64,
    /// The time of the first removal.
    pub since: Option<Timestamp>,
}

/// Reads the whole history one line at a time, and adds up the removals.
/// "Today" starts at 00:00 of `now` in `time_zone`.
pub fn freed_sums(
    paths: &Paths,
    now: Timestamp,
    time_zone: &TimeZone,
) -> anyhow::Result<FreedSums> {
    let start_of_today = now
        .to_zoned_datetime(time_zone.clone())
        .start_of_day()?
        .timestamp();
    let path = paths.history_file();
    let mut sums = FreedSums::default();
    let Some(file) = open(&path)? else {
        return Ok(sums);
    };
    let notes = for_each_entry(&path, file, |entry| {
        if entry.dry_run {
            return;
        }
        sums.total_bytes += entry.bytes;
        if entry.time >= start_of_today {
            sums.today_bytes += entry.bytes;
        }
        sums.since = Some(sums.since.map_or(entry.time, |since| since.min(entry.time)));
    })?;
    print_notes(&notes);
    Ok(sums)
}

fn open(path: &Path) -> anyhow::Result<Option<File>> {
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Calls `f` for each entry, the oldest first. Empty lines are skipped.
/// Returns a note for each line that is not valid.
fn for_each_entry(
    path: &Path,
    file: File,
    mut f: impl FnMut(HistoryEntry),
) -> anyhow::Result<Vec<String>> {
    let mut notes = Vec::new();
    for (index, line) in BufReader::new(file).split(b'\n').enumerate() {
        let line = line.with_context(|| format!("cannot read {}", path.display()))?;
        if line.trim_ascii().is_empty() {
            continue;
        }
        match serde_json::from_slice(&line) {
            Ok(entry) => f(entry),
            Err(_) => notes.push(format!(
                "{}: line {} is not a valid history entry: harava skips it",
                path.display(),
                index + 1
            )),
        }
    }
    Ok(notes)
}

/// The last `count` lines that are not empty, the newest first. Reads blocks
/// of `block` bytes from the end, so that the memory use depends on `count`
/// and not on the size of the file.
fn tail_lines<R: Read + Seek>(
    reader: &mut R,
    count: usize,
    block: usize,
) -> io::Result<Vec<Vec<u8>>> {
    fn push(lines: &mut Vec<Vec<u8>>, line: &[u8]) {
        if !line.trim_ascii().is_empty() {
            lines.push(line.to_vec());
        }
    }
    let mut lines = Vec::new();
    let mut position = reader.seek(SeekFrom::End(0))?;
    // The bytes from `position` to the start of the lines in `lines`: the end
    // of a line whose start is not read yet.
    let mut rest = Vec::new();
    while lines.len() < count && position > 0 {
        let start = position.saturating_sub(block as u64);
        let mut chunk = vec![0; (position - start) as usize];
        reader.seek(SeekFrom::Start(start))?;
        reader.read_exact(&mut chunk)?;
        position = start;
        chunk.extend_from_slice(&rest);
        let mut end = chunk.len();
        while lines.len() < count {
            let Some(newline) = chunk[..end].iter().rposition(|&b| b == b'\n') else {
                break;
            };
            push(&mut lines, &chunk[newline + 1..end]);
            end = newline;
        }
        chunk.truncate(end);
        rest = chunk;
    }
    if position == 0 && lines.len() < count {
        push(&mut lines, &rest);
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Class, Reason, Trigger};
    use jiff::tz;
    use std::io::Cursor;
    use tempfile::TempDir;

    fn time(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn entry(at: &str, bytes: u64, dry_run: bool) -> HistoryEntry {
        HistoryEntry {
            time: time(at),
            name: format!("item-{bytes}"),
            path: Some(format!("/h/tmp/item-{bytes}").into()),
            class: Class::Temporary,
            rule: Reason::TempName,
            bytes,
            trigger: Trigger::Auto,
            dry_run,
        }
    }

    fn home() -> (TempDir, Paths) {
        let dir = TempDir::new().unwrap();
        let paths = Paths::for_home(dir.path());
        (dir, paths)
    }

    #[test]
    fn a_missing_history_is_empty() {
        let (_dir, paths) = home();
        assert_eq!(read_history(&paths, None).unwrap(), []);
        assert_eq!(read_history(&paths, Some(3)).unwrap(), []);
        let sums = freed_sums(&paths, time("2026-11-26T12:00:00Z"), &TimeZone::UTC).unwrap();
        assert_eq!(sums, FreedSums::default());
    }

    #[test]
    fn appended_entries_come_back_the_newest_first() {
        let (_dir, paths) = home();
        let first = entry("2026-11-25T10:00:00Z", 1, false);
        let second = entry("2026-11-25T11:00:00Z", 2, true);
        let third = entry("2026-11-26T09:00:00Z", 3, false);
        append_history(&paths, &[first.clone(), second.clone()]).unwrap();
        append_history(&paths, &[]).unwrap();
        append_history(&paths, std::slice::from_ref(&third)).unwrap();
        let all = [third.clone(), second.clone(), first];
        assert_eq!(read_history(&paths, None).unwrap(), all);
        assert_eq!(read_history(&paths, Some(2)).unwrap(), all[..2]);
        assert_eq!(read_history(&paths, Some(10)).unwrap(), all);
        assert_eq!(read_history(&paths, Some(0)).unwrap(), []);
        let text = fs::read_to_string(paths.history_file()).unwrap();
        assert_eq!(text.lines().count(), 3);
    }

    #[test]
    fn sums_leave_out_dry_runs_and_start_today_at_local_midnight() {
        let (_dir, paths) = home();
        // Local time is UTC+2: today starts at 2026-11-25T22:00:00Z.
        let zone = TimeZone::fixed(tz::offset(2));
        let now = time("2026-11-26T12:00:00Z");
        append_history(
            &paths,
            &[
                entry("2026-11-20T08:00:00Z", 1_000, true),
                entry("2026-11-21T08:00:00Z", 100, false),
                entry("2026-11-25T21:59:59Z", 20, false),
                entry("2026-11-25T22:00:00Z", 3, false),
                entry("2026-11-26T11:00:00Z", 50_000, true),
                entry("2026-11-26T11:30:00Z", 4, false),
            ],
        )
        .unwrap();
        let sums = freed_sums(&paths, now, &zone).unwrap();
        assert_eq!(
            sums,
            FreedSums {
                today_bytes: 7,
                total_bytes: 127,
                since: Some(time("2026-11-21T08:00:00Z")),
            }
        );
        // In UTC, today starts 2 hours later.
        let sums = freed_sums(&paths, now, &TimeZone::UTC).unwrap();
        assert_eq!(sums.today_bytes, 4);
    }

    #[test]
    fn a_corrupt_line_is_skipped_with_a_note_and_kept() {
        let (_dir, paths) = home();
        let first = entry("2026-11-25T10:00:00Z", 1, false);
        let second = entry("2026-11-25T11:00:00Z", 2, false);
        append_history(&paths, std::slice::from_ref(&first)).unwrap();
        let mut file = OpenOptions::new()
            .append(true)
            .open(paths.history_file())
            .unwrap();
        file.write_all(b"{\"time\": \"broken\n").unwrap();
        append_history(&paths, std::slice::from_ref(&second)).unwrap();
        let before = fs::read(paths.history_file()).unwrap();

        let all = load_history(&paths, None).unwrap();
        assert_eq!(all.entries, [second.clone(), first.clone()]);
        assert_eq!(all.notes.len(), 1, "{:?}", all.notes);
        assert!(
            all.notes[0].contains("line 2 is not a valid"),
            "{:?}",
            all.notes
        );
        let tail = load_history(&paths, Some(2)).unwrap();
        assert_eq!(tail.entries, std::slice::from_ref(&second));
        assert!(
            tail.notes[0].contains("line 2 from the end"),
            "{:?}",
            tail.notes
        );
        assert_eq!(read_history(&paths, Some(1)).unwrap(), [second]);
        let sums = freed_sums(&paths, time("2026-11-26T00:00:00Z"), &TimeZone::UTC).unwrap();
        assert_eq!(sums.total_bytes, 3);
        assert_eq!(fs::read(paths.history_file()).unwrap(), before);
    }

    #[test]
    fn an_append_after_a_torn_line_starts_a_new_line() {
        let (_dir, paths) = home();
        let first = entry("2026-11-25T10:00:00Z", 1, false);
        let second = entry("2026-11-25T11:00:00Z", 2, false);
        append_history(&paths, std::slice::from_ref(&first)).unwrap();
        // A crash stopped a write in the middle of a line.
        let mut file = OpenOptions::new()
            .append(true)
            .open(paths.history_file())
            .unwrap();
        file.write_all(b"{\"time\": \"2026-11-25T10:3").unwrap();
        append_history(&paths, std::slice::from_ref(&second)).unwrap();

        let text = fs::read_to_string(paths.history_file()).unwrap();
        assert_eq!(text.lines().count(), 3, "{text}");
        assert!(text.ends_with('\n'));
        assert_eq!(read_history(&paths, None).unwrap(), [second.clone(), first]);
        assert_eq!(read_history(&paths, Some(1)).unwrap(), [second]);
    }

    #[test]
    fn tail_lines_handles_block_borders_and_lines_without_end() {
        let text = b"one\n\ntwo\nthree is longer\nfour";
        for block in [1, 2, 3, 5, 7, 64] {
            let tail = |count| tail_lines(&mut Cursor::new(&text[..]), count, block).unwrap();
            let expected: [&[u8]; 4] = [b"four", b"three is longer", b"two", b"one"];
            assert_eq!(tail(2), expected[..2], "block {block}");
            assert_eq!(tail(4), expected, "block {block}");
            assert_eq!(tail(9), expected, "block {block}");
        }
        let empty = tail_lines(&mut Cursor::new(&b""[..]), 3, 4).unwrap();
        assert!(empty.is_empty());
    }

    /// Counts the bytes that are read.
    struct Counting<R> {
        inner: R,
        read: usize,
    }

    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read += n;
            Ok(n)
        }
    }

    impl<R: Seek> Seek for Counting<R> {
        fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
            self.inner.seek(position)
        }
    }

    #[test]
    fn the_tail_of_a_large_history_reads_only_the_end() {
        let (_dir, paths) = home();
        let entries: Vec<HistoryEntry> = (0..20_000)
            .map(|i| {
                let at = Timestamp::from_second(1_700_000_000 + i).unwrap();
                HistoryEntry {
                    time: at,
                    ..entry("2026-11-26T00:00:00Z", i as u64, false)
                }
            })
            .collect();
        append_history(&paths, &entries).unwrap();
        let size = fs::metadata(paths.history_file()).unwrap().len();
        assert!(size > 3_000_000, "{size}");

        let newest = read_history(&paths, Some(5)).unwrap();
        let bytes: Vec<u64> = newest.iter().map(|e| e.bytes).collect();
        assert_eq!(bytes, [19_999, 19_998, 19_997, 19_996, 19_995]);

        let mut file = Counting {
            inner: File::open(paths.history_file()).unwrap(),
            read: 0,
        };
        let lines = tail_lines(&mut file, 5, TAIL_BLOCK).unwrap();
        assert_eq!(lines.len(), 5);
        assert!(file.read <= TAIL_BLOCK, "read {} bytes", file.read);
    }
}
