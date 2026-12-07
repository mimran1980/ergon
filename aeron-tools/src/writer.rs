//! The terminal UI's writer flow (spec 9.3): the actions the shown tab can
//! take, the preview, the typed confirm token and the result.
//!
//! The core holds it all; a front end draws [`View`], sends keys and runs what
//! [`Monitor::take_write`] hands out, with [`InFlight`] on a thread of its
//! own. A confirmed write is [`crate::actions::terminate`], as the command
//! line's: the same gate, checks and action log.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::Serialize;

use crate::actions::{
    ActionInfo, Outcome, Plan, Refusal, Report, TERMINATE, Terminate, terminate, terminate_plan,
};
use crate::monitor::{Action, Monitor};
use crate::snapshot::{Pulse, now_ms, pulse};
use crate::tables::{Tab, clean};

/// What the writes need, given when the tool was started with `--write`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Writes {
    /// The aeron directory the driver actions act on.
    pub dir: PathBuf,
    /// The action log; `None` when there is no path for it (then every write
    /// is refused).
    pub log: Option<PathBuf>,
    /// How long to wait for a write to be done.
    pub wait: Duration,
}

/// What a front end draws of the writer flow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum View {
    /// The actions the tab can take.
    Menu {
        /// One line per action.
        items: Vec<String>,
        /// The selected one.
        selected: usize,
    },
    /// The preview and the confirm box.
    Confirm {
        /// The preview, one line each, safe to print.
        lines: Vec<String>,
        /// The token's form.
        form: &'static str,
        /// The token to type.
        token: String,
        /// What has been typed.
        typed: String,
        /// `Enter` was pressed on another text; nothing was sent.
        wrong: bool,
    },
    /// The last write: waiting, done, unknown or refused.
    Result {
        /// The line.
        text: String,
    },
}

/// What a front end says instead of offering a write on the tool's own
/// `--embedded` driver.
pub(crate) const OWN_DRIVER: &str = "no writes to the tool's own --embedded driver (or to one it cannot be told from): give --aeron-dir DIR of another";

/// Whether `dir` is the tool's own driver directory `own`, under any name.
/// When the two cannot be compared it counts as its own.
pub(crate) fn own_driver(dir: &Path, own: &Path) -> bool {
    let id = |p: &Path| std::fs::metadata(p).map(|m| (m.dev(), m.ino()));
    !matches!((id(dir), id(own)), (Ok(a), Ok(b)) if a != b)
}

/// A confirmed write, to be run off the draw thread. Only the confirm box
/// makes one.
#[derive(Clone, Debug)]
pub struct Request {
    writes: Writes,
    previewed: Pulse,
    typed: String,
    /// Shared by every clone: one confirmation is one run.
    used: Arc<AtomicBool>,
}

impl Request {
    /// Run it, once: [`crate::actions::terminate`], so through the gate
    /// (which checks the typed token again) and the action log. A clone of
    /// a request that has run is refused.
    #[must_use]
    pub fn run(self, stop: impl Fn() -> bool, sent: impl FnOnce()) -> Report {
        if self.used.swap(true, Ordering::SeqCst) {
            return refused("this confirmation was already used");
        }
        terminate(
            &Terminate {
                dir: &self.writes.dir,
                // The confirm box exists only with `--write`.
                write: true,
                confirm: Some(&self.typed),
                previewed: self.previewed,
                log: self.writes.log.as_deref(),
                wait: self.writes.wait,
            },
            stop,
            sent,
        )
    }
}

/// The preview with its confirm box.
#[derive(Clone, Debug)]
struct Confirm {
    plan: Plan,
    form: &'static str,
    previewed: Pulse,
    typed: String,
    wrong: bool,
}

#[derive(Clone, Debug, Default)]
enum Stage {
    #[default]
    Closed,
    Menu {
        actions: Vec<ActionInfo>,
        selected: usize,
    },
    Confirm(Box<Confirm>),
}

/// The writer flow's state.
#[derive(Clone, Debug, Default)]
pub(crate) struct Writer {
    /// `None`: read-only.
    writes: Option<Writes>,
    /// `--write` was given for the tool's own driver: nothing is offered.
    own: bool,
    stage: Stage,
    /// A confirmed write the front end has not taken yet.
    request: Option<Request>,
    /// A write is confirmed and has not ended: no other starts.
    running: bool,
    result: Option<String>,
}

/// The write actions of `tab`'s rows. Named one by one, never filtered from
/// the table: the preview and the run below are `driver terminate`'s, so an
/// action added here needs its own of both.
fn offered(tab: Tab) -> Vec<ActionInfo> {
    if tab == Tab::Driver {
        vec![TERMINATE]
    } else {
        Vec::new()
    }
}

impl Writer {
    pub(crate) fn enable(&mut self, writes: Writes) {
        self.writes = Some(writes);
    }

    pub(crate) const fn enabled(&self) -> bool {
        self.writes.is_some()
    }

    /// Enable `writes`, unless they would act on the driver in `own`.
    pub(crate) fn enable_beside(&mut self, writes: Writes, own: &Path) {
        self.own = own_driver(&writes.dir, own);
        self.writes = (!self.own).then_some(writes);
    }

    /// A write is confirmed and has not ended.
    pub(crate) const fn running(&self) -> bool {
        self.running
    }

    /// The menu or the confirm box has the keyboard and the mouse.
    pub(crate) const fn is_open(&self) -> bool {
        !matches!(self.stage, Stage::Closed)
    }

    /// Keys are text: the confirm box is open.
    pub(crate) const fn typing(&self) -> bool {
        matches!(self.stage, Stage::Confirm(_))
    }

    /// Open the menu for `tab`, or say why not.
    pub(crate) fn open(&mut self, tab: Tab) -> Result<(), String> {
        if self.own {
            return Err(OWN_DRIVER.into());
        }
        if self.writes.is_none() {
            return Err("read-only: start with --write".into());
        }
        if self.running {
            return Err("a write is in flight: wait for its result".into());
        }
        let actions = offered(tab);
        if actions.is_empty() {
            return Err("no write actions on this tab".into());
        }
        self.result = None;
        self.stage = Stage::Menu {
            actions,
            selected: 0,
        };
        Ok(())
    }

    /// An action while the menu or the confirm box is open; every other one
    /// is ignored. `Err` is a line for the status bar.
    pub(crate) fn apply(&mut self, action: Action) -> Result<(), String> {
        match &mut self.stage {
            Stage::Closed => {}
            Stage::Menu { actions, selected } => match action {
                Action::Up => *selected = selected.saturating_sub(1),
                Action::Down => *selected = (*selected + 1).min(actions.len().saturating_sub(1)),
                Action::Back | Action::Close => self.stage = Stage::Closed,
                // Only `driver terminate` is offered so far.
                Action::Open => return self.preview(),
                _ => {}
            },
            Stage::Confirm(confirm) => match action {
                Action::Input(c) => {
                    confirm.typed.push(c);
                    confirm.wrong = false;
                }
                Action::InputBack => {
                    confirm.typed.pop();
                    confirm.wrong = false;
                }
                Action::Back | Action::Close => self.stage = Stage::Closed,
                Action::InputDone if confirm.typed != confirm.plan.token => confirm.wrong = true,
                Action::InputDone => {
                    self.request = self.writes.clone().map(|writes| Request {
                        writes,
                        previewed: confirm.previewed,
                        typed: std::mem::take(&mut confirm.typed),
                        used: Arc::default(),
                    });
                    self.running = self.request.is_some();
                    self.result = Some("waiting: sending the request".into());
                    self.stage = Stage::Closed;
                }
                _ => {}
            },
        }
        Ok(())
    }

    /// Read the target now and show what the action would do to it.
    fn preview(&mut self) -> Result<(), String> {
        let Some(writes) = &self.writes else {
            return Ok(());
        };
        let previewed = pulse(&writes.dir).map_err(|e| {
            self.stage = Stage::Closed;
            e.to_string()
        })?;
        let plan = terminate_plan(&writes.dir, &previewed, now_ms(), writes.log.as_deref());
        self.stage = Stage::Confirm(Box::new(Confirm {
            plan,
            form: crate::actions::TokenKind::Driver.form(),
            previewed,
            typed: String::new(),
            wrong: false,
        }));
        Ok(())
    }

    pub(crate) fn view(&self) -> Option<View> {
        match &self.stage {
            Stage::Menu { actions, selected } => Some(View::Menu {
                items: actions
                    .iter()
                    .map(|a| {
                        format!(
                            "{}  [{}{}]",
                            a.name(),
                            if a.reversible {
                                "reversible"
                            } else {
                                "not reversible"
                            },
                            if a.creates { ", creates" } else { "" }
                        )
                    })
                    .collect(),
                selected: *selected,
            }),
            Stage::Confirm(c) => Some(View::Confirm {
                lines: c.plan.lines.clone(),
                form: c.form,
                token: c.plan.token.clone(),
                typed: c.typed.clone(),
                wrong: c.wrong,
            }),
            Stage::Closed => self.result.clone().map(|text| View::Result { text }),
        }
    }

    pub(crate) const fn take(&mut self) -> Option<Request> {
        self.request.take()
    }

    pub(crate) fn sent(&mut self) {
        self.result =
            Some("waiting: termination requested of the driver; waiting for it to stop".into());
    }

    pub(crate) fn done(&mut self, report: &Report) {
        self.running = false;
        self.result = Some(result_line(report));
    }

    /// A finished result line is shown, so [`Self::dismiss`] clears it.
    pub(crate) const fn has_result(&self) -> bool {
        !self.running && self.result.is_some()
    }

    /// The write key opens a menu on `tab` now.
    pub(crate) fn offers(&self, tab: Tab) -> bool {
        self.enabled() && !self.running && !offered(tab).is_empty()
    }

    /// Clear a finished result line; false when there is none.
    pub(crate) fn dismiss(&mut self) -> bool {
        !self.running && self.result.take().is_some()
    }
}

/// The report of a write refused before the gate, so with no log line.
fn refused(why: &str) -> Report {
    Report {
        outcome: Outcome::Refused(Refusal::Driver(why.to_owned())),
        log: None,
        log_failure: None,
    }
}

/// A write's end in one line: done, unknown or refused, and its log.
fn result_line(report: &Report) -> String {
    let (word, detail) = match &report.outcome {
        Outcome::Refused(why) => ("refused", why.to_string()),
        Outcome::Done(text) => ("done", text.clone()),
        Outcome::Unconfirmed(text) => ("unknown", text.clone()),
    };
    let detail = detail.strip_prefix("refused: ").unwrap_or(&detail);
    let log = report
        .log
        .as_ref()
        .map_or_else(String::new, |p| format!("; action log: {}", p.display()));
    let failure = report.log_failure.as_ref().map_or_else(String::new, |why| {
        format!("; the result could not be written to the action log: {why}")
    });
    clean(&format!("{word}: {detail}{log}{failure}"))
}

/// What the write's thread says.
enum Event {
    Sent,
    Done(Box<Report>),
}

#[derive(Debug)]
struct Running {
    stop: Arc<AtomicBool>,
    events: Receiver<Event>,
    thread: JoinHandle<()>,
}

/// The write being run, on a thread of its own, so the screen keeps drawing.
/// Dropping it ends the wait and joins the thread, so the result is logged.
#[derive(Debug, Default)]
pub struct InFlight {
    running: Option<Running>,
}

impl InFlight {
    /// Start what `monitor` has confirmed, and pass it what has happened.
    pub fn pump(&mut self, monitor: &mut Monitor) {
        if let Some(request) = monitor.take_write() {
            if self.running.is_some() {
                // The running write's events are not this monitor's.
                monitor.write_done(&refused("a write is already running"));
                return;
            }
            self.start(request, monitor);
        }
        let Some(running) = &self.running else {
            return;
        };
        loop {
            match running.events.try_recv() {
                Ok(Event::Sent) => monitor.write_sent(),
                Ok(Event::Done(report)) => {
                    monitor.write_done(&report);
                    break;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    monitor.write_done(&Report {
                        outcome: Outcome::Unconfirmed(
                            "the write's thread ended with no answer".into(),
                        ),
                        log: None,
                        log_failure: None,
                    });
                    break;
                }
            }
        }
        self.finish();
    }

    /// Only with no write running ([`Self::pump`]).
    fn start(&mut self, request: Request, monitor: &mut Monitor) {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let (tx, events) = channel();
        let spawned = std::thread::Builder::new()
            .name("ergo-aeron-write".into())
            .spawn(move || {
                // A screen that has gone takes no events; the log still does.
                let report = request.run(
                    || flag.load(Ordering::Relaxed) || crate::embedded::interrupted(),
                    || drop(tx.send(Event::Sent)),
                );
                drop(tx.send(Event::Done(Box::new(report))));
            });
        match spawned {
            Ok(thread) => {
                self.running = Some(Running {
                    stop,
                    events,
                    thread,
                });
            }
            Err(e) => monitor.write_done(&refused(&format!("no thread to write: {e}"))),
        }
    }

    /// Stop waiting and join: the result line of a write that was still in
    /// flight. Its result is in the action log either way.
    pub fn finish(&mut self) -> Option<String> {
        let running = self.running.take()?;
        running.stop.store(true, Ordering::Relaxed);
        // A join fails only if the thread panicked: there is no report then.
        drop(running.thread.join());
        running.events.try_iter().find_map(|e| match e {
            Event::Done(report) => Some(result_line(&report)),
            Event::Sent => None,
        })
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.finish();
    }
}
