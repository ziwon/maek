//! Recording the monitor's health changes in the history file, and
//! `maek history`, which reads them back.

use std::collections::HashMap;
use std::env;
use std::io::{self, Write as _};
use std::iter;
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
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

/// The windows `maek history` shows, with their column labels.
const WINDOWS: [(Window, &str); 3] = [
    (Window::Day, "24H"),
    (Window::Week, "7D"),
    (Window::Month, "30D"),
];

/// Where health changes are recorded.
pub enum Target {
    Off,
    /// For `--demo`, so simulated streams never reach the file.
    Memory,
    /// The file, or `None` when there is no directory to put it in.
    File(Option<PathBuf>),
}

impl Target {
    pub fn of(cli: &Cli, config: &Config) -> Self {
        if cli.no_history || config.history == Some(false) {
            Self::Off
        } else if cli.demo {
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

/// One write for the thread that owns the history file.
enum Write {
    Name(StreamId, String),
    Change(Transition, String),
    Touch(SystemTime),
}

/// Sends the monitor's health changes to a thread that owns the history
/// file, so a front end never waits on the disk.
pub struct HistoryWriter {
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
                        for write in received {
                            match write {
                                Write::Name(stream, name) => store.name(&stream, &name),
                                Write::Change(change, detail) => store.append(&change, &detail),
                                Write::Touch(at) => store.touch(at),
                            }
                            .with_context(|| format!("cannot write {place}"))?;
                        }
                        Ok(())
                    });
                if let Err(stopped) = result {
                    let _ = error.set(format!("history stopped: {stopped:#}"));
                }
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
        let log = monitor.transitions();
        let recorded = monitor.transitions_recorded();
        let unsent = usize::try_from(recorded - self.sent).map_or(log.len(), |n| n.min(log.len()));
        for change in log.range(log.len() - unsent..) {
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
    let now = SystemTime::now();
    let windows = Store::open_read_only(&path)
        .and_then(|store| {
            WINDOWS
                .iter()
                .map(|&(window, _)| store.summary(window, now))
                .collect::<Result<Vec<_>>>()
        })
        .with_context(|| format!("cannot read {}", path.display()))?;
    let text = if args.csv {
        csv(&windows)
    } else {
        table(&windows)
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
/// in each window, and its last incident. `windows` holds one summary per
/// [`WINDOWS`] entry, each listing the same streams in the same order.
fn rows(
    windows: &[Vec<StreamSummary>],
    duration: fn(Duration) -> String,
    never: &str,
) -> Vec<Vec<String>> {
    let header = iter::once("NAME".to_owned())
        .chain(
            WINDOWS
                .iter()
                .flat_map(|(_, label)| [format!("{label} DOWN"), format!("{label} INCIDENTS")]),
        )
        .chain(iter::once("LAST INCIDENT".to_owned()))
        .collect();
    let widest = &windows[WINDOWS.len() - 1];
    let streams = widest.iter().enumerate().map(|(index, stream)| {
        let mut row = vec![stream.name.clone()];
        for window in windows {
            let summary = &window[index];
            row.push(duration(summary.down + summary.unmeasured));
            row.push(summary.incidents.to_string());
        }
        row.push(
            stream
                .last_incident
                .map_or_else(|| never.to_owned(), crate::utc_timestamp),
        );
        row
    });
    iter::once(header).chain(streams).collect()
}

fn table(windows: &[Vec<StreamSummary>]) -> String {
    let rows = rows(windows, crate::short_duration, "—");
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

fn csv(windows: &[Vec<StreamSummary>]) -> String {
    let seconds = |duration: Duration| duration.as_secs().to_string();
    let mut text = String::new();
    for row in rows(windows, seconds, "") {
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
