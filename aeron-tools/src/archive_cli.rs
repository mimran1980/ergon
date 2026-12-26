//! The archive tabs' command-line forms (spec 8.5): `archive-dir`,
//! `recordings`, `recording` and `recording-lag`. Each prints the core's
//! rows as it reads them, so memory stays flat however long the catalogue.

use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use serde_json::json;

#[cfg(feature = "archive")]
use crate::archive::replay::{ReplayFrom, Wanted};
#[cfg(feature = "archive")]
use crate::archive::{ArchiveError, Control, MAX_LIST, Online, detail, find_lag};
use crate::archive::{LAG_COLUMNS, lag_line, lags};
use crate::archive_dir::{
    Catalog, DISK_COLUMNS, Descriptor, DiskScan, FRAME_COLUMNS, Frames, Limits, Mark,
    RECORDING_COLUMNS, SEGMENT_COLUMNS, State, Verified, VerifyOptions, disk_line, disk_rows,
    disk_scan, frame_row, mark_fields, recording_cells, segment_row, segments_with,
    try_verify_each,
};
use crate::cli::{ArchiveDirAction, Args, Command, Format, report, report_gone};
#[cfg(feature = "archive")]
use crate::cli::{builtin, interpreter, print_batch, schemas};
use crate::log::DEFAULT_DUMP;
#[cfg(feature = "archive")]
use crate::messages::Schemas;
use crate::snapshot::{now_ms, read};
use crate::style::{Look, fixed_row, render_table};
use crate::tables::{Tab, Table, clean};
#[cfg(feature = "archive")]
use crate::tap::{Feed, TapError};

/// How long a control session may take to connect.
#[cfg(feature = "archive")]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

fn format(args: &Args, terminal: bool, what: &str) -> Option<Format> {
    let f = args.format.unwrap_or(if terminal {
        Format::Table
    } else {
        Format::Json
    });
    if !matches!(f, Format::Table | Format::Json) || args.watch.is_some() {
        report(format_args!(
            "{what} prints --format table or json, once (no --watch)"
        ));
        return None;
    }
    Some(f)
}

fn fields_table(rows: Vec<(String, String)>) -> Table {
    Table {
        columns: vec!["field", "value"],
        numeric: vec![false, false],
        rows: rows.into_iter().map(|(k, v)| vec![k, v]).collect(),
    }
}

/// A fixed-width table's header line, dressed by `look`; `tab` says whether
/// the rows under it carry an icon column.
fn fixed_header(look: Look, tab: Option<Tab>, columns: &[(&str, usize, bool)]) -> String {
    crate::style::fixed_header(&look, tab, &crate::archive_dir::fixed_header(columns))
}

/// One descriptor as a row of the recordings table of `tab`.
fn recording_row(look: Look, tab: Tab, d: &Descriptor) -> String {
    fixed_row(&look, tab, &RECORDING_COLUMNS, &recording_cells(d))
}

/// Print one descriptor as a table row or a JSON line.
fn descriptor_out<W: Write>(
    out: &mut W,
    (f, look): (Format, &Look),
    tab: Tab,
    d: &Descriptor,
) -> io::Result<()> {
    if f == Format::Json {
        serde_json::to_writer(&mut *out, d).map_err(io::Error::from)?;
        writeln!(out)
    } else {
        writeln!(out, "{}", recording_row(*look, tab, d))
    }
}

/// `archive-dir`: the directory `--archive-dir` names, read as files.
///
/// Exit status 0 for successful output or a closed pipe, 1 when `verify`
/// finds an entry Java would mark INVALID, and 2 when input cannot be read.
///
/// # Errors
///
/// Write errors other than a closed pipe.
pub fn archive_dir<W: Write>(
    args: &Args,
    action: Option<&ArchiveDirAction>,
    out: &mut W,
    terminal: bool,
) -> io::Result<i32> {
    let Some(dir) = args.archive_dir.as_deref() else {
        report("archive-dir reads the directory --archive-dir DIR names");
        return Ok(2);
    };
    let Some(f) = format(args, terminal, "archive-dir") else {
        return Ok(2);
    };
    let result = run(dir, action, out, (f, &args.look())).and_then(|status| {
        out.flush()?;
        Ok(status)
    });
    match result {
        Err(Fail::Io(e)) if e.kind() == io::ErrorKind::BrokenPipe => Ok(0),
        Err(Fail::Io(e)) => Err(e),
        Err(Fail::Read(why)) => {
            report(why);
            Ok(2)
        }
        Ok(status) => Ok(status),
    }
}

/// A failed `archive-dir`: the output went away, or a file could not be read.
enum Fail {
    Io(io::Error),
    Read(String),
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<crate::archive_dir::DirError> for Fail {
    fn from(e: crate::archive_dir::DirError) -> Self {
        Self::Read(e.to_string())
    }
}

/// `archive-dir` alone (the tab: header fields, then every entry),
/// `describe-all`, `describe` (VALID entries) and `describe ID` (that one,
/// any state).
fn describe<W: Write>(
    dir: &Path,
    action: Option<&ArchiveDirAction>,
    out: &mut W,
    (f, look): (Format, &Look),
) -> Result<i32, Fail> {
    let json = f == Format::Json;
    let catalog = Catalog::open(dir)?;
    let only = match action {
        Some(ArchiveDirAction::Describe { id }) => Some(*id),
        _ => None,
    };
    if action.is_none() {
        let mark = Mark::open(dir).map_err(report).ok();
        let fields = mark_fields(mark.as_ref(), Some(&catalog));
        if json {
            let map: serde_json::Map<String, serde_json::Value> =
                fields.into_iter().map(|(k, v)| (k, v.into())).collect();
            writeln!(out, "{}", json!({ "archive": map }))?;
        } else {
            out.write_all(render_table(&fields_table(fields), None, look).as_bytes())?;
            writeln!(out)?;
        }
    }
    if !json {
        let tab = Some(Tab::ArchiveDir);
        writeln!(out, "{}", fixed_header(*look, tab, &RECORDING_COLUMNS))?;
    }
    let mut found = false;
    for entry in catalog.entries() {
        let d = entry?;
        let shown = match only {
            Some(Some(id)) => d.recording_id == id,
            Some(None) => d.state() == State::Valid,
            None => true,
        };
        if shown {
            found = true;
            descriptor_out(out, (f, look), Tab::ArchiveDir, &d)?;
        }
    }
    match only {
        Some(Some(id)) if !found => Err(crate::archive_dir::DirError::NoRecording(id).into()),
        _ => Ok(0),
    }
}

/// `verify`: each finding is printed as it is made, so a catalogue that
/// cannot be finished still shows what was checked before the error.
fn verify_command<W: Write>(
    dir: &Path,
    out: &mut W,
    json: bool,
    options: VerifyOptions,
) -> Result<i32, Fail> {
    let catalog = Catalog::open(dir)?;
    let mut status = 0;
    try_verify_each(
        dir,
        &catalog,
        options,
        Limits::for_command(),
        |event| -> Result<(), Fail> {
            match event {
                Verified::Note(n) => report(n),
                Verified::Finding(finding) => {
                    status = status.max(i32::from(finding.error));
                    if json {
                        writeln!(out, "{}", json!(finding))?;
                    } else {
                        writeln!(out, "{}", clean(&finding.message))?;
                    }
                    out.flush()?;
                }
            }
            Ok(())
        },
    )?;
    Ok(status)
}

fn run<W: Write>(
    dir: &Path,
    action: Option<&ArchiveDirAction>,
    out: &mut W,
    (f, look): (Format, &Look),
) -> Result<i32, Fail> {
    let json = f == Format::Json;
    match action {
        None | Some(ArchiveDirAction::DescribeAll | ArchiveDirAction::Describe { .. }) => {
            describe(dir, action, out, (f, look))
        }
        Some(ArchiveDirAction::CountEntries) => {
            let n = Catalog::open(dir)?.count_valid()?;
            one(out, json, "count", n)
        }
        Some(ArchiveDirAction::Capacity) => {
            one(out, json, "capacity", Catalog::open(dir)?.capacity)
        }
        Some(ArchiveDirAction::Pid) => one(out, json, "pid", Mark::open(dir)?.pid),
        Some(ArchiveDirAction::Errors) => {
            let (errors, notes) = Mark::open(dir)?.errors()?;
            for n in notes {
                report(n);
            }
            if json {
                for e in &errors {
                    writeln!(out, "{}", json!(e))?;
                }
            } else {
                let s = crate::snapshot::Snapshot {
                    errors,
                    ..crate::snapshot::Snapshot::default()
                };
                let (shown, cut) = crate::tables::bounded_table(
                    Tab::Errors,
                    &s,
                    None,
                    None,
                    &crate::tables::Wanted::default(),
                );
                if cut {
                    report(crate::budget::cut("table output"));
                }
                out.write_all(render_table(&shown, Some(Tab::Errors), look).as_bytes())?;
            }
            Ok(0)
        }
        Some(ArchiveDirAction::Dump { limit, dump }) => {
            dump_all(dir, out, (f, look), *limit, dump.unwrap_or(DEFAULT_DUMP))
        }
        Some(ArchiveDirAction::Verify { id, all_segments }) => {
            let options = VerifyOptions {
                all_segments: *all_segments,
                recording_id: *id,
            };
            verify_command(dir, out, json, options)
        }
        Some(ArchiveDirAction::Segments) => {
            let (segs, notes) = segments_with(dir, Limits::for_command())?;
            // A listing that outgrew its memory is not the whole: exit 2.
            let cut: Vec<&String> = notes
                .iter()
                .filter(|n| n.starts_with(crate::budget::PARTIAL))
                .collect();
            for n in &notes {
                report(n);
            }
            if !json {
                writeln!(out, "{}", fixed_header(*look, None, &SEGMENT_COLUMNS))?;
            }
            for s in &segs {
                if json {
                    writeln!(out, "{}", json!(s))?;
                } else {
                    writeln!(out, "{}", segment_row(s))?;
                }
            }
            if json && !cut.is_empty() {
                writeln!(out, "{}", json!({ "partial": true, "notes": cut }))?;
            }
            Ok(if cut.is_empty() { 0 } else { 2 })
        }
        Some(ArchiveDirAction::Disk { between }) => disk(dir, out, (json, look), *between),
    }
}

/// `archive-dir disk`: C5 from two reads `between` ms apart.
fn disk<W: Write>(
    dir: &Path,
    out: &mut W,
    (json, look): (bool, &Look),
    between: u64,
) -> Result<i32, Fail> {
    let limits = Limits::for_command();
    let before = disk_scan(dir, &Catalog::open(dir)?, now_ms(), limits)?;
    crate::embedded::nap(Duration::from_millis(between));
    let now = disk_scan(dir, &Catalog::open(dir)?, now_ms(), limits)?;
    disk_output(out, (json, look), &before, &now)
}

fn disk_output<W: Write>(
    out: &mut W,
    (json, look): (bool, &Look),
    before: &DiskScan,
    now: &DiskScan,
) -> Result<i32, Fail> {
    let partial: Vec<_> = before.partial.iter().chain(&now.partial).collect();
    for n in partial.iter().copied().chain(&now.notes) {
        report(n);
    }
    if !json {
        writeln!(out, "{}", fixed_header(*look, None, &DISK_COLUMNS))?;
    }
    let compare = partial.is_empty().then_some(&before.disk);
    for r in disk_rows(&now.disk, compare) {
        if json {
            writeln!(out, "{}", json!(r))?;
        } else {
            writeln!(out, "{}", disk_line(&r))?;
        }
    }
    // The figures of a scan that did not reach everything are not the whole.
    if json && !partial.is_empty() {
        writeln!(out, "{}", json!({ "partial": true, "notes": partial }))?;
    }
    Ok(if partial.is_empty() { 0 } else { 2 })
}

fn one<W: Write, V: std::fmt::Display + serde::Serialize>(
    out: &mut W,
    json: bool,
    key: &str,
    v: V,
) -> Result<i32, Fail> {
    if json {
        let mut m = serde_json::Map::new();
        m.insert(key.to_owned(), json!(v));
        writeln!(out, "{}", serde_json::Value::Object(m))?;
    } else {
        writeln!(out, "{v}")?;
    }
    Ok(0)
}

/// `archive-dir dump`: each entry, then the frames of each VALID recording.
fn dump_all<W: Write>(
    dir: &Path,
    out: &mut W,
    (f, look): (Format, &Look),
    limit: Option<u64>,
    dump: usize,
) -> Result<i32, Fail> {
    let json = f == Format::Json;
    let catalog = Catalog::open(dir)?;
    let mut status = 0;
    for entry in catalog.entries() {
        let d = entry?;
        if json {
            writeln!(out, "{}", json!({ "recording": d }))?;
        } else {
            let tab = Some(Tab::ArchiveDir);
            writeln!(out, "{}", fixed_header(*look, tab, &RECORDING_COLUMNS))?;
            writeln!(out, "{}", recording_row(*look, Tab::ArchiveDir, &d))?;
        }
        if d.state() != State::Valid {
            note(
                out,
                json,
                d.recording_id,
                &format!("skipping data: {}", d.state()),
            )?;
            continue;
        }
        if d.recorded() == Some(0) {
            note(out, json, d.recording_id, "Recording is empty")?;
            continue;
        }
        let mut frames = match Frames::new(dir, &d, dump) {
            Ok(fr) => fr,
            Err(why) => {
                report(format_args!("recording {}: {why}", d.recording_id));
                status = 2;
                continue;
            }
        };
        if !json {
            writeln!(out, "{}", fixed_header(*look, None, &FRAME_COLUMNS))?;
        }
        let take = usize::try_from(limit.unwrap_or(u64::MAX)).unwrap_or(usize::MAX);
        for frame in frames.by_ref().take(take) {
            match frame {
                Ok(fr) if json => writeln!(out, "{}", json!({ "frame": fr }))?,
                Ok(fr) => writeln!(out, "{}", frame_row(&fr))?,
                Err(why) => {
                    report(format_args!("recording {}: {why}", d.recording_id));
                    status = 2;
                    break;
                }
            }
        }
        if let Some(why) = frames.ended_early() {
            report(format_args!("recording {}: {why}", d.recording_id));
            status = 2;
        }
        if !json {
            writeln!(out)?;
        }
    }
    Ok(status)
}

fn note<W: Write>(out: &mut W, json: bool, id: i64, text: &str) -> io::Result<()> {
    if json {
        writeln!(out, "{}", json!({ "recording_id": id, "note": text }))
    } else {
        writeln!(out, "(recordingId={id}) {text}\n")
    }
}

/// The control session `--control` asks for.
#[cfg(feature = "archive")]
fn control(args: &Args) -> Option<Control> {
    let control = crate::cli::control(args);
    if control.is_none() {
        report(
            "recordings, recording and replay read an archive's control session: add --control URI",
        );
    }
    control
}

/// `recording-lag`: C4 from the counters of the driver in `dir`.
fn recording_lag<W: Write>(
    dir: &Path,
    out: &mut W,
    (json, look): (bool, &Look),
) -> io::Result<i32> {
    let s = match read(dir, now_ms()) {
        Ok(s) => s,
        Err(e) => {
            report(e);
            return Ok(2);
        }
    };
    let gone = report_gone(&s);
    if !json {
        writeln!(out, "{}", fixed_header(*look, None, &LAG_COLUMNS))?;
    }
    for l in lags(&s) {
        if json {
            writeln!(out, "{}", json!(l))?;
        } else {
            writeln!(out, "{}", lag_line(&l))?;
        }
    }
    out.flush()?;
    let partial = s
        .notes
        .iter()
        .any(|n| n.starts_with(crate::budget::PARTIAL));
    for note in s.notes {
        report(note);
    }
    Ok(if partial { 2 } else { i32::from(gone) })
}

/// Say, before connecting, that the command attaches a client: to the live
/// driver (`via` is `dir`), or to the tool's own, which the live one never
/// sees.
#[cfg(feature = "archive")]
fn say_client(dir: &Path, via: &Path, replay: Option<(i64, Wanted)>) {
    let target = if via == dir {
        format!("the live driver and archive in {}", via.display())
    } else {
        format!(
            "the tool's own driver in {}, not to the live driver",
            via.display()
        )
    };
    let replay = replay.map_or_else(String::new, |(id, wanted)| format!(
        ". Replay recording {id} from {:?}, length {:?}, follow {}. The archive reads the recording and publishes to this tool's subscription on stream {}.",
        wanted.from, wanted.length, wanted.follow, crate::archive::replay::REPLAY_STREAM
    ));
    report(format_args!(
        "CLIENT: attaching a client to {target}{replay}"
    ));
}

/// `replay ID`: print the messages as they arrive, until the replay ends or an
/// interrupt. A slow output slows the replay, which loses nothing.
#[cfg(feature = "archive")]
fn replay<W: Write>(
    args: &Args,
    (id, wanted): (i64, Wanted),
    (dir, via): (&Path, &Path),
    out: &mut W,
    terminal: bool,
) -> io::Result<i32> {
    let format = args.format.unwrap_or(if terminal {
        Format::Table
    } else {
        Format::Json
    });
    if format == Format::Raw && terminal {
        report("--format raw writes binary: send it to a pipe or a file");
        return Ok(2);
    }
    if args.watch.is_some() {
        report("replay has --follow, not --watch");
        return Ok(2);
    }
    let interpreter = match interpreter(args) {
        Ok(i) => i,
        Err(e) => {
            report(e);
            return Ok(2);
        }
    };
    let (catalogue, builtin) = match schemas(args).and_then(|c| Ok((c, builtin(args)?))) {
        Ok(both) => both,
        Err(e) => {
            report(e);
            return Ok(2);
        }
    };
    let named = Schemas {
        user: catalogue.as_deref(),
        builtin: builtin.as_deref(),
    };
    let Some(control) = control(args) else {
        return Ok(2);
    };
    say_client(dir, via, Some((id, wanted)));
    let replay = Feed::replay(via, control, id, wanted);
    let mut header = true;
    let mut broken = 0;
    let mut oversize = 0;
    'replay: while !crate::embedded::interrupted() {
        let updates = replay.drain();
        if updates.is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        for update in updates {
            let batch = match update {
                Ok(b) => b,
                Err(TapError::Replayed(_)) => break 'replay,
                Err(e) => {
                    report(e);
                    return Ok(2);
                }
            };
            broken += batch.broken.saturating_sub(batch.oversize);
            oversize += batch.oversize;
            if !batch.messages.is_empty() {
                let what = (named, interpreter.as_deref());
                print_batch(what, batch.messages, (format, false), &mut header, out)?;
                out.flush()?;
            }
        }
    }
    if oversize > 0 {
        report(crate::cli::over_budget(oversize));
    }
    if broken > 0 {
        report(format_args!("{broken} fragmented messages were cut"));
    }
    Ok(0)
}

/// `recordings`, `recording ID`, `recording-lag` and `replay ID`: the counters
/// are those of the driver in `dir`, and the control session goes through the driver in
/// `via` (the tool's own with `--embedded`, so an attached driver gains no
/// client, else `dir`).
pub fn online<W: Write>(
    args: &Args,
    command: &Command,
    (dir, via): (&Path, &Path),
    out: &mut W,
    terminal: bool,
) -> io::Result<i32> {
    // A replay prints messages, so it takes the formats `messages` takes.
    if let Command::Replay {
        id,
        from,
        length,
        follow,
    } = *command
    {
        #[cfg(feature = "archive")]
        {
            let wanted = Wanted {
                from: from.map_or(ReplayFrom::Start, ReplayFrom::Position),
                length,
                follow,
            };
            return replay(args, (id, wanted), (dir, via), out, terminal);
        }
        #[cfg(not(feature = "archive"))]
        {
            let _ = (id, from, length, follow);
            report(crate::archive::NO_READER);
            return Ok(2);
        }
    }
    let what = match command {
        Command::Recordings { .. } => "recordings",
        Command::Recording { .. } => "recording",
        _ => "recording-lag",
    };
    let Some(f) = format(args, terminal, what) else {
        return Ok(2);
    };
    let json = f == Format::Json;
    let look = args.look();
    if matches!(command, Command::RecordingLag) {
        return recording_lag(dir, out, (json, &look));
    }
    // Without the `archive` feature there is no control reader to run them.
    #[cfg(not(feature = "archive"))]
    {
        let _ = via;
        report(crate::archive::NO_READER);
        Ok(2)
    }
    #[cfg(feature = "archive")]
    control_commands(args, command, (dir, via), (out, f))
}

/// The first `count` recordings `list` gives, and what to say about the rest.
/// It asks for one more than it shows and no more: a script that polls must
/// not make the archive read its whole catalogue each time.
#[cfg(feature = "archive")]
fn page(
    count: i32,
    list: impl FnOnce(i32) -> Result<Vec<Descriptor>, ArchiveError>,
) -> Result<(Vec<Descriptor>, Option<String>), ArchiveError> {
    let shown = count.clamp(0, MAX_LIST);
    let asked = shown.saturating_add(1).min(MAX_LIST);
    let mut found = list(asked)?;
    let rest = found.split_off(found.len().min(usize::try_from(shown).unwrap_or(0)));
    let note = rest.first().map_or_else(
        // A full request may not be the end, and cannot ask for one more.
        || {
            found
                .last()
                .filter(|_| asked == shown && usize::try_from(asked) == Ok(found.len()))
                .map(|last| {
                    format!(
                        "one request holds at most {MAX_LIST} recordings, so more may exist: --from {}",
                        last.recording_id.saturating_add(1)
                    )
                })
        },
        |next| {
            let id = next.recording_id;
            Some(format!(
                "at least 1 more not shown (--count {count} cut the list); the next is recording {id}: --from {id}"
            ))
        },
    );
    Ok((found, note))
}

/// `recordings` and `recording ID`, on the control session `--control` names.
#[cfg(feature = "archive")]
fn control_commands<W: Write>(
    args: &Args,
    command: &Command,
    (dir, via): (&Path, &Path),
    (out, f): (&mut W, Format),
) -> io::Result<i32> {
    let json = f == Format::Json;
    let look = args.look();
    // The archive's driver's counters, when the attached driver is it.
    let Some(control) = control(args) else {
        return Ok(2);
    };
    say_client(dir, via, None);
    let session = match Online::connect(via, &control, CONNECT_TIMEOUT) {
        Ok(s) => s,
        Err(e) => {
            report(e);
            return Ok(2);
        }
    };
    let archive_id = session.archive_id();
    let lag_of = |id: i64| {
        read(dir, now_ms()).ok().and_then(|s| {
            let all = lags(&s);
            find_lag(&all, Some(archive_id), id).cloned()
        })
    };
    match command {
        Command::Recordings {
            channel,
            stream,
            from,
            count,
        } => {
            let filter = channel.as_deref().zip(*stream);
            let (list, note) = match page(*count, |n| session.list(*from, n, filter)) {
                Ok(page) => page,
                Err(e) => {
                    report(e);
                    return Ok(2);
                }
            };
            drop(session);
            if !json {
                let tab = Some(Tab::Recordings);
                writeln!(out, "{}", fixed_header(look, tab, &RECORDING_COLUMNS))?;
            }
            for d in &list {
                descriptor_out(out, (f, &look), Tab::Recordings, d)?;
            }
            if let Some(note) = note {
                report(note);
            }
        }
        Command::Recording { id } => {
            let d = match session.recording(*id) {
                Ok(Some(d)) => d,
                Ok(None) => {
                    report(format_args!("the archive has no recording {id}"));
                    return Ok(2);
                }
                Err(e) => {
                    report(e);
                    return Ok(2);
                }
            };
            let positions = match session.positions(*id) {
                Ok(p) => p,
                Err(e) => {
                    report(e);
                    return Ok(2);
                }
            };
            drop(session);
            let lag = lag_of(*id);
            if json {
                writeln!(
                    out,
                    "{}",
                    json!({ "recording": d, "positions": positions, "lag": lag })
                )?;
            } else {
                let fields = fields_table(detail(&d, Some(&positions), lag.as_ref()));
                out.write_all(render_table(&fields, None, &look).as_bytes())?;
            }
        }
        _ => {}
    }
    out.flush()?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[cfg(feature = "archive")]
    #[test]
    fn a_page_asks_the_archive_for_one_more_than_it_shows() -> TestResult {
        let mut asked = Vec::new();
        for count in [1, 0, MAX_LIST, -3] {
            let (shown, note) = page(count, |n| {
                asked.push(n);
                Ok(Vec::new())
            })?;
            assert!(shown.is_empty() && note.is_none());
        }
        assert_eq!(asked, [2, 1, MAX_LIST, 1]);
        Ok(())
    }

    #[cfg(feature = "archive")]
    #[test]
    fn a_full_request_says_more_may_exist_and_how_to_go_on() -> TestResult {
        let holds = |held: i64| {
            move |n: i32| -> Result<Vec<Descriptor>, ArchiveError> {
                Ok((5..5 + held.min(n.into()))
                    .map(|recording_id| Descriptor {
                        recording_id,
                        ..Descriptor::default()
                    })
                    .collect())
            }
        };
        let full = i64::from(MAX_LIST);
        let (shown, note) = page(MAX_LIST, holds(full + 1))?;
        assert_eq!(i64::try_from(shown.len())?, full);
        let note = note.ok_or("a full request said nothing")?;
        assert!(note.contains("more may exist"), "{note}");
        assert!(note.contains(&format!("--from {}", 5 + full)), "{note}");
        // One short of full is the end of the list.
        assert_eq!(page(MAX_LIST, holds(full - 1))?.1, None);
        Ok(())
    }

    #[test]
    fn disk_reports_partial_data_when_only_the_first_sample_is_cut() -> TestResult {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/archive/fixture");
        let catalog = Catalog::open(&dir)?;
        let before = disk_scan(&dir, &catalog, 0, Limits::one_shot(0))?;
        let now = disk_scan(&dir, &catalog, 1000, Limits::ONE_SHOT)?;
        let complete: [String; 0] = [];
        assert_ne!(before.partial, complete);
        assert_eq!(now.partial, complete);

        let mut out = Vec::new();
        let args = <Args as clap::Parser>::parse_from(["ergo-aeron-tools"]);
        let status = disk_output(&mut out, (true, &args.look()), &before, &now)
            .map_err(|_| "writing disk output to memory failed")?;
        let out = String::from_utf8(out)?;
        let marker: serde_json::Value =
            serde_json::from_str(out.lines().last().ok_or("no disk output")?)?;
        assert_eq!(marker["partial"], true, "{out}");
        assert_eq!(marker["notes"], json!(before.partial));
        assert_eq!(status, 2);
        Ok(())
    }
}
