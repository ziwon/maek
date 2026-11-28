//! Recording the monitor's health changes in the history file, and reading
//! them back for `maek history`, the TUI's History view and the API.

use std::collections::HashMap;
use std::env;
use std::io::{self, Write as _};
use std::iter;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};
use maek_core::model::StreamId;
use maek_core::monitor::{Monitor, Transition};
use maek_history::{Store, StreamSummary, Window};

use crate::cli::{Cli, HistoryArgs};
use crate::config::{self, Config};

/// How often a running maek records that it is still running, so a crash
/// loses at most this much of the time spent in the last health.
const TOUCH_PERIOD: Duration = Duration::from_secs(30);

/// The windows every reader shows, with their column labels.
pub const WINDOWS: [(Window, &str); 3] = [
    (Window::Day, "24H"),
    (Window::Week, "7D"),
    (Window::Month, "30D"),
];

/// What one stream went through in each of [`WINDOWS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamHistory {
    pub stream: StreamId,
    pub name: String,
    /// In the order of [`WINDOWS`].
    pub windows: [StreamSummary; WINDOWS.len()],
}

impl StreamHistory {
    /// When its latest incident began, within the widest window.
    pub fn last_incident(&self) -> Option<SystemTime> {
        self.windows[WINDOWS.len() - 1].last_incident
    }
}

/// The time a stream spent down or unmeasured, when maek got no media from it.
pub fn downtime(summary: &StreamSummary) -> Duration {
    summary.down + summary.unmeasured
}

/// The column labels for the windows: each one's downtime, then incidents.
pub fn window_columns() -> impl Iterator<Item = String> {
    WINDOWS
        .iter()
        .flat_map(|(_, label)| [format!("{label} DOWN"), format!("{label} INCIDENTS")])
}

/// Every stream `store` names, over each of [`WINDOWS`] at `now`. The store
/// must be one snapshot, so that every window lists the same streams.
fn read(store: &Store, now: SystemTime) -> Result<Vec<StreamHistory>> {
    let [day, week, month] = WINDOWS.map(|(window, _)| store.summary(window, now));
    let streams = day?.into_iter().zip(week?).zip(month?);
    Ok(streams
        .map(|((day, week), month)| StreamHistory {
            stream: day.stream.clone(),
            name: day.name.clone(),
            windows: [day, week, month],
        })
        .collect())
}

/// A read's answer: the histories, or why there are none.
type Answer = Result<Vec<StreamHistory>, String>;

/// Stream histories on their way from the writer's thread.
#[derive(Debug)]
pub struct Reading {
    answer: Receiver<Answer>,
    error: Arc<OnceLock<String>>,
}

impl Reading {
    /// The answer, once it has arrived.
    pub fn try_take(&self) -> Option<Answer> {
        match self.answer.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(self.stopped())),
        }
    }

    pub fn wait(self) -> Answer {
        self.answer.recv().unwrap_or_else(|_| Err(self.stopped()))
    }

    /// Why a read went unanswered: the thread stopped, and set its error first.
    fn stopped(&self) -> String {
        self.error
            .get()
            .cloned()
            .unwrap_or_else(|| "history stopped".into())
    }
}

/// Where health changes are recorded.
pub enum Target {
    Off,
    /// For `--demo` and `--capture-file`, so simulated streams and a
    /// replay's past never reach the file.
    Memory,
    /// The file, or `None` when there is no directory to put it in.
    File(Option<PathBuf>),
}

impl Target {
    pub fn of(cli: &Cli, config: &Config) -> Self {
        if cli.no_history || config.history == Some(false) {
            Self::Off
        } else if cli.demo || cli.replaying() {
            Self::Memory
        } else {
            Self::File(config.history_path.clone().or_else(default_path))
        }
    }
}

/// `$XDG_STATE_HOME/maek/history.sqlite3`, falling back to `~/.local/state`.
pub fn default_path() -> Option<PathBuf> {
    let state_home = env::var_os("XDG_STATE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".local/state")))?;
    Some(state_home.join("maek").join("history.sqlite3"))
}

/// One request for the thread that owns the history file.
enum Write {
    Name(StreamId, String),
    Change(Transition, String),
    Touch(SystemTime),
    /// Records that maek is running at the time, then reads every stream's
    /// history up to it.
    Read(SystemTime, Sender<Answer>),
}

/// Sends the monitor's health changes to a thread that owns the history
/// file, so a front end never waits on the disk.
pub struct HistoryWriter {
    /// Whether history is on, which `--no-history` and `history = false` turn
    /// off. It can be on and have stopped.
    enabled: bool,
    /// `None` when history is off or could not start.
    writes: Option<Sender<Write>>,
    thread: Option<JoinHandle<()>>,
    error: Arc<OnceLock<String>>,
    /// How many of the monitor's changes have been sent.
    sent: u64,
    /// The name each stream had when it was last sent.
    names: HashMap<StreamId, String>,
    touched: SystemTime,
}

impl HistoryWriter {
    /// Starts a session at `at`. The writer's thread opens the file.
    pub fn start(target: Target, at: SystemTime) -> Self {
        let mut writer = Self {
            enabled: !matches!(target, Target::Off),
            writes: None,
            thread: None,
            error: Arc::default(),
            sent: 0,
            names: HashMap::new(),
            touched: at,
        };
        let path = match target {
            Target::Off => return writer,
            Target::Memory => None,
            Target::File(Some(path)) => Some(path),
            Target::File(None) => {
                let _ = writer
                    .error
                    .set("history is off: neither XDG_STATE_HOME nor HOME is set".into());
                return writer;
            }
        };
        let (writes, received) = channel();
        let error = Arc::clone(&writer.error);
        let thread = std::thread::Builder::new()
            .name("history".into())
            .spawn(move || {
                let place = path
                    .as_ref()
                    .map_or("the in-memory history".into(), |path| {
                        path.display().to_string()
                    });
                let opened = match &path {
                    Some(path) => Store::open(path),
                    None => Store::in_memory(),
                };
                let result = opened
                    .and_then(|mut store| store.begin_session(at).map(|()| store))
                    .with_context(|| format!("cannot open {place}"))
                    .and_then(|mut store| {
                        for write in &received {
                            match write {
                                Write::Name(stream, name) => store.name(&stream, &name),
                                Write::Change(change, detail) => store.append(&change, &detail),
                                Write::Touch(at) => store.touch(at),
                                Write::Read(now, answer) => store.touch(now).map(|()| {
                                    let read = read_back(&store, path.as_deref(), now)
                                        .with_context(|| format!("cannot read {place}"));
                                    let _ = answer.send(read.map_err(|error| format!("{error:#}")));
                                }),
                            }
                            .with_context(|| format!("cannot write {place}"))?;
                        }
                        Ok(())
                    });
                // Reads still queued go unanswered only once the error says why.
                if let Err(stopped) = result {
                    let _ = error.set(format!("history stopped: {stopped:#}"));
                }
                drop(received);
            });
        match thread {
            Ok(thread) => {
                writer.writes = Some(writes);
                writer.thread = Some(thread);
            }
            Err(failed) => {
                let _ = writer
                    .error
                    .set(format!("history is off: cannot start its thread: {failed}"));
            }
        }
        writer
    }

    /// Sends what changed in `monitor` since the last call: the name of each
    /// stream that is new or renamed, and every health change, whichever call
    /// made it. Every 30 s, also records that maek is still running.
    pub fn feed(&mut self, monitor: &Monitor, now: SystemTime) {
        let Some(writes) = &self.writes else {
            return;
        };
        for stream in monitor.streams() {
            let (id, name) = (&stream.spec.id, &stream.spec.name);
            if self.names.get(id) != Some(name) {
                self.names.insert(id.clone(), name.clone());
                let _ = writes.send(Write::Name(id.clone(), name.clone()));
            }
        }
        let (changes, recorded) = monitor.transitions_since(self.sent);
        for change in changes {
            let detail = crate::cause(change.cause);
            let _ = writes.send(Write::Change(change.clone(), detail));
        }
        self.sent = recorded;
        if now
            .duration_since(self.touched)
            .is_ok_and(|since| since >= TOUCH_PERIOD)
        {
            self.touched = now;
            let _ = writes.send(Write::Touch(now));
        }
    }

    /// Sends the last changes, records that maek ran until `now`, and waits
    /// until the writer is done with the file.
    pub fn close(&mut self, monitor: &Monitor, now: SystemTime) {
        self.feed(monitor, now);
        if let Some(writes) = self.writes.take() {
            let _ = writes.send(Write::Touch(now));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    /// Why history stopped, if it did. Monitoring goes on without it.
    pub fn error(&self) -> Option<&str> {
        self.error.get().map(String::as_str)
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Asks the writer's thread for every stream's history at `now`, after
    /// the writes sent before. `None` when history is off.
    pub fn read(&self, now: SystemTime) -> Option<Reading> {
        if !self.enabled {
            return None;
        }
        let (answer, answered) = channel();
        if let Some(writes) = &self.writes {
            let _ = writes.send(Write::Read(now, answer));
        }
        Some(Reading {
            answer: answered,
            error: Arc::clone(&self.error),
        })
    }
}

/// Reads every stream's history from a snapshot of the file, through a
/// connection of its own, or from the in-memory store, which has no file.
fn read_back(store: &Store, path: Option<&Path>, now: SystemTime) -> Result<Vec<StreamHistory>> {
    match path {
        Some(path) => read(&Store::open_read_only(path)?, now),
        None => read(store, now),
    }
}

/// `maek history`: each stream's downtime and incidents over the last day,
/// week and month.
pub fn show(args: &HistoryArgs) -> Result<()> {
    let path = match &args.db {
        Some(path) => path.clone(),
        None => configured_path()?,
    };
    if !path.exists() {
        eprintln!(
            "no history at {}; maek records it while it monitors",
            path.display()
        );
        return Ok(());
    }
    let streams = Store::open_read_only(&path)
        .and_then(|store| read(&store, SystemTime::now()))
        .with_context(|| format!("cannot read {}", path.display()))?;
    let text = if args.csv {
        csv(&streams)
    } else {
        table(&streams)
    };
    let _ = io::stdout().write_all(text.as_bytes());
    Ok(())
}

/// The file maek writes to: the default config's `history_path`, or the
/// default path.
fn configured_path() -> Result<PathBuf> {
    let configured = match config::default_path() {
        Some(path) if path.exists() => Config::load(&path)?.history_path,
        _ => None,
    };
    configured
        .or_else(default_path)
        .context("no history file: neither XDG_STATE_HOME nor HOME is set; pass --db")
}

/// A header, then one row per stream: its name, its downtime and incidents
/// in each window, and its last incident.
fn rows(
    streams: &[StreamHistory],
    duration: fn(Duration) -> String,
    never: &str,
) -> Vec<Vec<String>> {
    let header = iter::once("NAME".to_owned())
        .chain(window_columns())
        .chain(iter::once("LAST INCIDENT".to_owned()))
        .collect();
    let streams = streams.iter().map(|stream| {
        let mut row = vec![stream.name.clone()];
        for summary in &stream.windows {
            row.push(duration(downtime(summary)));
            row.push(summary.incidents.to_string());
        }
        row.push(
            stream
                .last_incident()
                .map_or_else(|| never.to_owned(), crate::utc_timestamp),
        );
        row
    });
    iter::once(header).chain(streams).collect()
}

fn table(streams: &[StreamHistory]) -> String {
    let rows = rows(streams, crate::short_duration, "—");
    let widths: Vec<usize> = (0..rows[0].len())
        .map(|column| {
            let cells = rows.iter().map(|row| row[column].chars().count());
            cells.max().unwrap_or(0)
        })
        .collect();
    let last = widths.len() - 1;
    let mut text = String::new();
    for row in &rows {
        let cells: Vec<String> = row
            .iter()
            .zip(&widths)
            .enumerate()
            .map(|(column, (cell, &width))| {
                if column == 0 || column == last {
                    format!("{cell:<width$}")
                } else {
                    format!("{cell:>width$}")
                }
            })
            .collect();
        text.push_str(cells.join("  ").trim_end());
        text.push('\n');
    }
    text
}

fn csv(streams: &[StreamHistory]) -> String {
    let seconds = |duration: Duration| duration.as_secs().to_string();
    let mut text = String::new();
    for row in rows(streams, seconds, "") {
        let cells: Vec<String> = row.iter().map(|cell| csv_field(cell)).collect();
        text.push_str(&cells.join(","));
        text.push('\n');
    }
    text
}

fn csv_field(cell: &str) -> String {
    if cell.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_owned()
    }
}

#[cfg(test)]
mod tests;
