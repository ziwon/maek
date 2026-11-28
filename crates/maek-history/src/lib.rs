//! Stream health changes kept in SQLite across runs of maek, and read back as
//! the time each stream spent in each state.
//!
//! A stream holds a health from one change until its next change in the same
//! session, or until the session was last seen. Time outside every session is
//! unknown, so a crash or a night with maek stopped never counts as downtime.
//! Every time comes from the caller.

use std::collections::HashMap;
use std::fs::DirBuilder;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use maek_core::health::Health;
use maek_core::model::StreamId;
use maek_core::monitor::Transition;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};

const VERSION: i64 = 1;

/// How long a write waits for another maek, or a reader, to finish with the file.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const TOUCH: &str = "UPDATE session SET last_seen_ms = max(last_seen_ms, ?1) WHERE id = ?2";

/// Each change in a session that overlaps the window, with the time its
/// health lasted until, in the order the changes happened.
const SPANS: &str = "
    SELECT t.stream, t.session, t.at_ms, t.to_health,
           lead(t.at_ms, 1, s.last_seen_ms)
               OVER (PARTITION BY t.session, t.stream ORDER BY t.at_ms, t.rowid)
    FROM transition AS t JOIN session AS s ON s.id = t.session
    WHERE s.started_ms <= ?2 AND s.last_seen_ms >= ?1 AND t.at_ms <= ?2
    ORDER BY t.stream, t.session, t.at_ms, t.rowid";

/// A span of time that ends now. Rolling windows need no time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Day,
    Week,
    Month,
}

impl Window {
    pub fn length(self) -> Duration {
        let days = match self {
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
        };
        Duration::from_secs(days * 86_400)
    }
}

/// What one stream went through within a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSummary {
    pub stream: StreamId,
    pub name: String,
    pub down: Duration,
    pub unmeasured: Duration,
    pub degraded: Duration,
    /// Time the operator had the stream paused, which counts as none of the
    /// above.
    pub paused: Duration,
    /// Entries into degraded, unmeasured or down from healthy, or as the
    /// stream's first verdict in a session. A pause in between neither ends
    /// nor starts one.
    pub incidents: u64,
    pub last_incident: Option<SystemTime>,
}

pub struct Store {
    db: Connection,
    /// The session that writes belong to, once one has begun.
    session: Option<i64>,
}

impl Store {
    /// Opens the file for writing, creating it, and its directory with mode
    /// 700, when they do not exist.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            let mut dir = DirBuilder::new();
            dir.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
            dir.create(parent)?;
        }
        Self::initialize(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::initialize(Connection::open_in_memory()?)
    }

    /// Opens an existing file without changing it. Every read through the
    /// store sees the file as it was at the first read, even while a
    /// monitor writes to it.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(BUSY_TIMEOUT)?;
        db.execute_batch("BEGIN")?;
        check_version(version(&db)?)?;
        Ok(Self { db, session: None })
    }

    fn initialize(mut db: Connection) -> Result<Self> {
        db.busy_timeout(BUSY_TIMEOUT)?;
        db.execute_batch("PRAGMA foreign_keys = ON")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match version(&tx)? {
            0 => tx.execute_batch(include_str!("schema.sql"))?,
            found => check_version(found)?,
        }
        tx.commit()?;
        Ok(Self { db, session: None })
    }

    /// Starts the session that later writes belong to.
    pub fn begin_session(&mut self, at: SystemTime) -> Result<()> {
        self.db.execute(
            "INSERT INTO session (started_ms, last_seen_ms) VALUES (?1, ?1)",
            [millis(at)],
        )?;
        self.session = Some(self.db.last_insert_rowid());
        Ok(())
    }

    /// Records the name a stream is shown by from now on.
    pub fn name(&mut self, stream: &StreamId, name: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO stream (id, name) VALUES (?1, ?2)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name",
            (stream.as_str(), name),
        )?;
        Ok(())
    }

    /// Records a change, with `detail` as the text of its cause, and that the
    /// session lasted at least until it.
    pub fn append(&mut self, change: &Transition, detail: &str) -> Result<()> {
        let session = self.session()?;
        let at = millis(change.at);
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO transition (session, stream, at_ms, from_health, to_health, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                session,
                change.stream.as_str(),
                at,
                stored(change.from),
                stored(change.to),
                detail
            ],
        )?;
        tx.execute(TOUCH, (at, session))?;
        tx.commit()?;
        Ok(())
    }

    /// Records that the session lasted at least until `at`.
    pub fn touch(&mut self, at: SystemTime) -> Result<()> {
        self.db.execute(TOUCH, (millis(at), self.session()?))?;
        Ok(())
    }

    /// One entry for each stream that was ever named, ordered by name and
    /// then id, covering the `window` that ends at `now`.
    pub fn summary(&self, window: Window, now: SystemTime) -> Result<Vec<StreamSummary>> {
        let end = millis(now);
        let start = end.saturating_sub(window.length().as_millis() as i64);
        let mut tallies: HashMap<String, Tally> = HashMap::new();

        let mut spans = self.db.prepare(SPANS)?;
        let mut rows = spans.query((start, end))?;
        let mut run: Option<(String, i64)> = None;
        // The last verdict in this run, looking through pauses and resumes.
        let mut verdict: Option<Health> = None;
        while let Some(row) = rows.next()? {
            let stream: String = row.get(0)?;
            let session: i64 = row.get(1)?;
            let at: i64 = row.get(2)?;
            let to = parse(row.get_ref(3)?.as_str()?)?;
            let until: i64 = row.get(4)?;

            if run
                .as_ref()
                .is_none_or(|(id, number)| (id.as_str(), *number) != (stream.as_str(), session))
            {
                run = Some((stream.clone(), session));
                verdict = None;
            }
            let tally = tallies.entry(stream).or_default();
            tally.add(to, (until.min(end) - at.max(start)).max(0));
            if is_problem(to) && !verdict.is_some_and(is_problem) && at >= start {
                tally.incidents += 1;
                tally.last_incident = Some(at);
            }
            if to != Health::Paused && to != Health::Unknown {
                verdict = Some(to);
            }
        }

        let mut names = self
            .db
            .prepare("SELECT id, name FROM stream ORDER BY name, id")?;
        let names = names.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        names
            .map(|named| {
                let (id, name): (String, String) = named?;
                let tally = tallies.remove(&id).unwrap_or_default();
                Ok(tally.summary(StreamId::from_url(&id), name))
            })
            .collect()
    }

    fn session(&self) -> Result<i64> {
        self.session.context("no history session has begun")
    }
}

/// Milliseconds a stream spent in each state that is not healthy.
#[derive(Debug, Default)]
struct Tally {
    down: i64,
    unmeasured: i64,
    degraded: i64,
    paused: i64,
    incidents: u64,
    last_incident: Option<i64>,
}

impl Tally {
    fn add(&mut self, health: Health, ms: i64) {
        let total = match health {
            Health::Down => &mut self.down,
            Health::Unmeasured => &mut self.unmeasured,
            Health::Degraded => &mut self.degraded,
            Health::Paused => &mut self.paused,
            Health::Healthy | Health::Unknown => return,
        };
        *total += ms;
    }

    fn summary(self, stream: StreamId, name: String) -> StreamSummary {
        let duration = |ms: i64| Duration::from_millis(ms.unsigned_abs());
        StreamSummary {
            stream,
            name,
            down: duration(self.down),
            unmeasured: duration(self.unmeasured),
            degraded: duration(self.degraded),
            paused: duration(self.paused),
            incidents: self.incidents,
            last_incident: self.last_incident.map(system_time),
        }
    }
}

fn is_problem(health: Health) -> bool {
    matches!(health, Health::Degraded | Health::Unmeasured | Health::Down)
}

/// How a health is stored. The names are part of the file format.
fn stored(health: Health) -> &'static str {
    match health {
        Health::Unknown => "unknown",
        Health::Healthy => "healthy",
        Health::Degraded => "degraded",
        Health::Unmeasured => "unmeasured",
        Health::Down => "down",
        Health::Paused => "paused",
    }
}

fn parse(name: &str) -> Result<Health> {
    Ok(match name {
        "unknown" => Health::Unknown,
        "healthy" => Health::Healthy,
        "degraded" => Health::Degraded,
        "unmeasured" => Health::Unmeasured,
        "down" => Health::Down,
        "paused" => Health::Paused,
        _ => bail!("the history file holds an unknown health {name:?}"),
    })
}

fn version(db: &Connection) -> Result<i64> {
    Ok(db.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

fn check_version(found: i64) -> Result<()> {
    if found != VERSION {
        bail!("the history file has format version {found}; this maek reads version {VERSION}");
    }
    Ok(())
}

fn millis(at: SystemTime) -> i64 {
    match at.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_millis()).unwrap_or(i64::MAX),
        Err(before) => i64::try_from(before.duration().as_millis()).map_or(i64::MIN, |ms| -ms),
    }
}

fn system_time(ms: i64) -> SystemTime {
    let offset = Duration::from_millis(ms.unsigned_abs());
    if ms < 0 {
        UNIX_EPOCH - offset
    } else {
        UNIX_EPOCH + offset
    }
}

#[cfg(test)]
mod tests;
