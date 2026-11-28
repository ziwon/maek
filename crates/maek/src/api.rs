//! The local HTTP API. A server thread turns each request into an
//! [`ApiCommand`] and waits while the front end's loop answers it, so the
//! monitor keeps a single owner.

use std::fmt;
use std::io::{Cursor, Read as _};
use std::net::SocketAddr;
use std::sync::mpsc::{self, Receiver, RecvError, Sender};
use std::time::SystemTime;

use anyhow::{Context as _, Result, anyhow, bail};
use maek_core::collect::ReceiveBuffer;
use maek_core::health::Health;
use maek_core::model::{Observation, RtspTransport, StreamId};
use maek_core::monitor::{AlreadyMonitored, Monitor, StreamState, Transition};
use maek_history::StreamSummary;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tiny_http::{Header, Server};

use crate::history::{HistoryWriter, Reading, StreamHistory};
use crate::notify::Delivery;
use crate::source::{self, Source};

const EVENTS_DEFAULT: usize = 100;
const EVENTS_MAX: usize = 1000;
const BODY_LIMIT: usize = 64 * 1024;

/// What one request asks of the front end.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ApiCommand {
    ListStreams,
    /// The URL may hold credentials, so no reply repeats it.
    AddStream {
        url: String,
        name: Option<String>,
        transport: Option<RtspTransport>,
        tls_verify: Option<bool>,
    },
    RemoveStream(StreamId),
    Pause(StreamId),
    Resume(StreamId),
    Events {
        limit: usize,
    },
    History,
    Status,
}

/// The bearer token every API request must carry. `Debug` hides it.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Token(String);

impl TryFrom<String> for Token {
    type Error = &'static str;

    fn try_from(token: String) -> Result<Self, Self::Error> {
        if !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic()) {
            Ok(Self(token))
        } else {
            Err("api_token must be printable ASCII with no spaces")
        }
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

/// A request waiting for the front end, and where its answer goes.
struct Call {
    command: ApiCommand,
    reply: Sender<Answer>,
}

/// What the front end hands back for a request. A history read is waited
/// for by the server thread, so the front end never waits on the disk.
enum Answer {
    Ready(Reply),
    History(Reading),
}

impl Answer {
    fn into_reply(self) -> Reply {
        match self {
            Self::Ready(reply) => reply,
            Self::History(reading) => match reading.wait() {
                Ok(streams) => {
                    let streams: Vec<HistoryView> = streams.iter().map(HistoryView::of).collect();
                    Reply::json(200, &streams)
                }
                Err(error) => Reply::error(503, error),
            },
        }
    }
}

/// The reply to one request, once the front end has answered it.
pub struct Pending(Receiver<Answer>);

impl Pending {
    pub fn recv(self) -> Result<Reply, RecvError> {
        self.0.recv().map(Answer::into_reply)
    }
}

/// Requests the server hands to the front end. Without a server, none arrive.
pub struct Requests(Receiver<Call>);

impl Requests {
    /// Answers every request that has arrived, without blocking, and returns
    /// the health changes the answers made.
    pub fn answer(
        &self,
        monitor: &mut Monitor,
        source: &mut Source,
        history: &HistoryWriter,
        deliveries: &[Delivery],
        at: SystemTime,
    ) -> Vec<Transition> {
        let mut changes = Vec::new();
        for Call { command, reply } in self.0.try_iter() {
            let (answer, change) = apply(command, monitor, source, history, deliveries, at);
            changes.extend(change);
            let _ = reply.send(answer);
        }
        changes
    }
}

/// Serves the API on `listen` from a thread of its own. With no address there
/// is no server.
pub fn start(listen: Option<SocketAddr>, token: Option<Token>) -> Result<Requests> {
    let (calls, requests) = mpsc::channel();
    let Some(listen) = listen else {
        return Ok(Requests(requests));
    };
    if token.is_none() && !listen.ip().is_loopback() {
        bail!("--listen {listen} needs api_token");
    }
    let server =
        Server::http(listen).map_err(|error| anyhow!("cannot listen on {listen}: {error}"))?;
    std::thread::Builder::new()
        .name("api".into())
        .spawn(move || {
            for request in server.incoming_requests() {
                handle(request, token.as_ref(), &calls);
            }
        })
        .context("cannot start the API thread")?;
    Ok(Requests(requests))
}

fn handle(mut request: tiny_http::Request, token: Option<&Token>, calls: &Sender<Call>) {
    let header = request
        .headers()
        .iter()
        .find(|header| header.field.equiv("Authorization"))
        .map(|header| header.value.as_str());
    let reply = if authorized(token, header) {
        let mut body = Vec::new();
        match request
            .as_reader()
            .take(BODY_LIMIT as u64 + 1)
            .read_to_end(&mut body)
        {
            Err(_) => Reply::error(400, "cannot read the request body"),
            Ok(length) if length > BODY_LIMIT => {
                Reply::error(413, "the request body is over 64 KiB")
            }
            Ok(_) => submit(calls, request.method().as_str(), request.url(), &body)
                .recv()
                .unwrap_or_else(|_| Reply::error(503, "maek is shutting down")),
        }
    } else {
        let mut reply = Reply::error(401, "missing or wrong bearer token");
        reply.header = Some(("WWW-Authenticate", "Bearer"));
        reply
    };
    let _ = request.respond(reply.into_response());
}

/// Whether a request with this `Authorization` header may proceed.
fn authorized(token: Option<&Token>, header: Option<&str>) -> bool {
    let Some(token) = token else {
        return true;
    };
    let Some((scheme, given)) = header.and_then(|value| value.split_once(' ')) else {
        return false;
    };
    scheme.eq_ignore_ascii_case("bearer") && same(given.trim().as_bytes(), token.0.as_bytes())
}

/// Compares in a time that depends only on the lengths. `black_box` keeps the
/// optimizer from stopping at the first difference.
fn same(given: &[u8], expected: &[u8]) -> bool {
    given.len() == expected.len()
        && given
            .iter()
            .zip(expected)
            .fold(0, |diff, (a, b)| std::hint::black_box(diff | (a ^ b)))
            == 0
}

/// Queues a request for the front end, or rejects it at once when it asks for
/// nothing the API has.
fn submit(calls: &Sender<Call>, method: &str, url: &str, body: &[u8]) -> Pending {
    let (reply, answer) = mpsc::channel();
    match parse(method, url, body) {
        Ok(command) => {
            let _ = calls.send(Call { command, reply });
        }
        Err(rejected) => {
            let _ = reply.send(Answer::Ready(rejected));
        }
    }
    Pending(answer)
}

/// Reads a request as the command it asks for, or as the reply that rejects it.
fn parse(method: &str, url: &str, body: &[u8]) -> Result<ApiCommand, Reply> {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let segments: Vec<&str> = path.split('/').collect();
    if segments.iter().skip(1).any(|segment| segment.is_empty()) {
        return Err(not_found());
    }
    let command = match (segments.as_slice(), method) {
        (["", "v1", "streams"], "GET") => ApiCommand::ListStreams,
        (["", "v1", "streams"], "POST") => new_stream(body)?,
        (["", "v1", "streams", id], "DELETE") => ApiCommand::RemoveStream(stream_id(id)?),
        (["", "v1", "streams", id, "pause"], "POST") => ApiCommand::Pause(stream_id(id)?),
        (["", "v1", "streams", id, "resume"], "POST") => ApiCommand::Resume(stream_id(id)?),
        (["", "v1", "events"], "GET") => ApiCommand::Events {
            limit: limit(query)?,
        },
        (["", "v1", "history"], "GET") => ApiCommand::History,
        (["", "v1", "status"], "GET") => ApiCommand::Status,
        (["", "v1", "streams"], _) => return Err(wrong_method("GET, POST")),
        (["", "v1", "streams", _], _) => return Err(wrong_method("DELETE")),
        (["", "v1", "streams", _, "pause" | "resume"], _) => return Err(wrong_method("POST")),
        (["", "v1", "events" | "history" | "status"], _) => return Err(wrong_method("GET")),
        _ => return Err(not_found()),
    };
    Ok(command)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewStream {
    url: String,
    name: Option<String>,
    transport: Option<String>,
    tls_verify: Option<bool>,
}

fn new_stream(body: &[u8]) -> Result<ApiCommand, Reply> {
    // serde's messages can quote the body, and the body can hold a password.
    let bad_body = || {
        Reply::error(
            400,
            r#"the body must be a JSON object with a string "url", an optional string "name", an optional "transport" of "tcp" or "udp", and an optional boolean "tls_verify""#,
        )
    };
    let NewStream {
        url,
        name,
        transport,
        tls_verify,
    } = serde_json::from_slice(body).map_err(|_| bad_body())?;
    let transport = transport
        .map(|transport| transport.parse())
        .transpose()
        .map_err(|_| bad_body())?;
    let name = name
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    Ok(ApiCommand::AddStream {
        url,
        name,
        transport,
        tls_verify,
    })
}

fn stream_id(segment: &str) -> Result<StreamId, Reply> {
    percent_decode(segment)
        .map(|id| StreamId::from_url(&id))
        .ok_or_else(|| Reply::error(400, "a stream id must be percent-encoded UTF-8"))
}

fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let hex = rest
            .get(..2)
            .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))?;
        bytes.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
        rest = &rest[2..];
    }
    String::from_utf8(bytes).ok()
}

/// How many events the query asks for, at most [`EVENTS_MAX`].
fn limit(query: &str) -> Result<usize, Reply> {
    match query
        .split('&')
        .find_map(|pair| pair.strip_prefix("limit="))
    {
        None => Ok(EVENTS_DEFAULT),
        Some(limit) => limit
            .parse::<usize>()
            .map(|limit| limit.min(EVENTS_MAX))
            .map_err(|_| Reply::error(400, "limit must be a whole number")),
    }
}

/// Carries out a command on the monitor and the source, or reads the history
/// and the deliveries. Returns the answer, and the health change it made, if
/// any.
fn apply(
    command: ApiCommand,
    monitor: &mut Monitor,
    source: &mut Source,
    history: &HistoryWriter,
    deliveries: &[Delivery],
    at: SystemTime,
) -> (Answer, Option<Transition>) {
    let (reply, change) = match command {
        ApiCommand::History => {
            let answer = history.read(at).map_or_else(
                || Answer::Ready(Reply::error(404, "history is off")),
                Answer::History,
            );
            return (answer, None);
        }
        ApiCommand::Status => {
            let status = StatusView::of(history, deliveries, source.receive_buffer());
            (Reply::json(200, &status), None)
        }
        ApiCommand::ListStreams => {
            let streams: Vec<StreamView> = monitor.streams().iter().map(StreamView::of).collect();
            (Reply::json(200, &streams), None)
        }
        ApiCommand::AddStream {
            url,
            name,
            transport,
            tls_verify,
        } => {
            let added = source::add_stream(
                monitor,
                source,
                &url,
                name.as_deref(),
                transport,
                tls_verify,
                at,
            );
            let reply = match added {
                Ok(id) => Reply::json(201, &json!({ "id": id.as_str() })),
                Err(error) if error.is::<AlreadyMonitored>() => Reply::error(409, error),
                Err(error) => Reply::error(422, format!("{error:#}")),
            };
            (reply, None)
        }
        ApiCommand::RemoveStream(id) => {
            let reply = match source::remove_stream(monitor, source, &id) {
                Some(_) => Reply::no_content(),
                None => not_monitored(&id),
            };
            (reply, None)
        }
        ApiCommand::Pause(id) => {
            let change = source::pause_stream(monitor, source, &id, at);
            let reply = toggled(monitor, &id, change.is_some(), "already paused");
            (reply, change)
        }
        ApiCommand::Resume(id) => {
            let change = source::resume_stream(monitor, source, &id, at);
            let reply = toggled(monitor, &id, change.is_some(), "not paused");
            (reply, change)
        }
        ApiCommand::Events { limit } => {
            let events: Vec<EventView> = monitor
                .transitions()
                .iter()
                .rev()
                .take(limit)
                .map(|change| EventView::of(monitor, change))
                .collect();
            (Reply::json(200, &events), None)
        }
    };
    (Answer::Ready(reply), change)
}

/// The reply to a pause or resume, which either `changed` the stream or found
/// it `unchanged`.
fn toggled(monitor: &Monitor, id: &StreamId, changed: bool, unchanged: &str) -> Reply {
    match find(monitor, id) {
        Some(stream) if changed => Reply::json(200, &StreamView::of(stream)),
        Some(_) => Reply::error(409, format!("{id} is {unchanged}")),
        None => not_monitored(id),
    }
}

/// A stream's display name, or its id once it is no longer monitored.
pub fn name_of<'a>(monitor: &'a Monitor, id: &'a StreamId) -> &'a str {
    find(monitor, id).map_or(id.as_str(), |stream| &stream.spec.name)
}

fn find<'a>(monitor: &'a Monitor, id: &StreamId) -> Option<&'a StreamState> {
    monitor
        .streams()
        .iter()
        .find(|stream| stream.spec.id == *id)
}

fn not_monitored(id: &StreamId) -> Reply {
    Reply::error(404, format!("{id} is not monitored"))
}

fn not_found() -> Reply {
    Reply::error(404, "no such endpoint")
}

fn wrong_method(allow: &'static str) -> Reply {
    let mut reply = Reply::error(405, format!("this path takes {allow}"));
    reply.header = Some(("Allow", allow));
    reply
}

#[derive(Serialize)]
struct StreamView<'a> {
    id: &'a str,
    name: &'a str,
    health: &'static str,
    since: Option<String>,
    paused: bool,
    latest: Option<Latest>,
}

/// What the current observation measured, or why it measured nothing.
#[derive(Serialize)]
#[serde(untagged)]
enum Latest {
    Measured {
        bitrate_kbps: f64,
        loss_pct: f64,
        jitter_ms: f64,
        fps: Option<f64>,
    },
    Failed {
        reason: String,
    },
}

impl<'a> StreamView<'a> {
    fn of(stream: &'a StreamState) -> Self {
        let paused = stream.health == Health::Paused;
        let latest = crate::current(stream).map(|&observation| match observation {
            Observation::Measured(sample) => Latest::Measured {
                bitrate_kbps: sample.bitrate_kbps,
                loss_pct: sample.loss_pct,
                jitter_ms: sample.jitter_ms,
                fps: sample.fps,
            },
            failed => Latest::Failed {
                reason: crate::detail(failed),
            },
        });
        Self {
            id: stream.spec.id.as_str(),
            name: &stream.spec.name,
            health: crate::health_name(stream.health),
            since: stream.since.map(crate::utc_timestamp),
            paused,
            latest,
        }
    }
}

#[derive(Serialize)]
struct EventView<'a> {
    stream: &'a str,
    name: &'a str,
    from: &'static str,
    to: &'static str,
    at: String,
    cause: String,
}

impl<'a> EventView<'a> {
    fn of(monitor: &'a Monitor, change: &'a Transition) -> Self {
        Self {
            stream: change.stream.as_str(),
            name: name_of(monitor, &change.stream),
            from: crate::health_name(change.from),
            to: crate::health_name(change.to),
            at: crate::utc_timestamp(change.at),
            cause: crate::cause(change.cause),
        }
    }
}

#[derive(Serialize)]
struct HistoryView<'a> {
    id: &'a str,
    name: &'a str,
    windows: WindowsView,
    last_incident: Option<String>,
}

#[derive(Serialize)]
struct WindowsView {
    #[serde(rename = "24h")]
    day: WindowView,
    #[serde(rename = "7d")]
    week: WindowView,
    #[serde(rename = "30d")]
    month: WindowView,
}

/// Whole seconds, as `maek history --csv` gives them.
#[derive(Serialize)]
struct WindowView {
    down_secs: u64,
    unmeasured_secs: u64,
    degraded_secs: u64,
    paused_secs: u64,
    incidents: u64,
}

impl<'a> HistoryView<'a> {
    fn of(stream: &'a StreamHistory) -> Self {
        let [day, week, month] = stream.windows.each_ref().map(WindowView::of);
        Self {
            id: stream.stream.as_str(),
            name: &stream.name,
            windows: WindowsView { day, week, month },
            last_incident: stream.last_incident().map(crate::utc_timestamp),
        }
    }
}

impl WindowView {
    fn of(summary: &StreamSummary) -> Self {
        Self {
            down_secs: summary.down.as_secs(),
            unmeasured_secs: summary.unmeasured.as_secs(),
            degraded_secs: summary.degraded.as_secs(),
            paused_secs: summary.paused.as_secs(),
            incidents: summary.incidents,
        }
    }
}

/// The trouble a front end shows: whether history records, how alerts to
/// each webhook fared, and the receive buffer maek's UDP sockets got.
#[derive(Serialize)]
struct StatusView<'a> {
    history: HistoryStatus<'a>,
    alerts: AlertsStatus<'a>,
    receive_buffer: Option<BufferStatus>,
}

/// In bytes. `null` until a stream that listens on UDP starts.
#[derive(Serialize)]
struct BufferStatus {
    asked: usize,
    granted: usize,
    warning: Option<String>,
}

#[derive(Serialize)]
struct HistoryStatus<'a> {
    enabled: bool,
    error: Option<&'a str>,
}

#[derive(Serialize)]
struct AlertsStatus<'a> {
    webhooks: Vec<WebhookStatus<'a>>,
}

#[derive(Serialize)]
struct WebhookStatus<'a> {
    host: &'a str,
    sent: u64,
    failed: u64,
    last_error: Option<&'a str>,
}

impl<'a> StatusView<'a> {
    fn of(
        history: &'a HistoryWriter,
        deliveries: &'a [Delivery],
        buffer: Option<ReceiveBuffer>,
    ) -> Self {
        let webhooks = deliveries
            .iter()
            .map(|delivery| WebhookStatus {
                host: &delivery.origin,
                sent: delivery.sent,
                failed: delivery.failed,
                last_error: delivery.last_error.as_deref(),
            })
            .collect();
        Self {
            history: HistoryStatus {
                enabled: history.enabled(),
                error: history.error(),
            },
            alerts: AlertsStatus { webhooks },
            receive_buffer: buffer.map(|buffer| BufferStatus {
                asked: buffer.asked,
                granted: buffer.granted,
                warning: crate::buffer_warning(buffer),
            }),
        }
    }
}

/// An HTTP status with an optional JSON body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    status: u16,
    body: Option<String>,
    header: Option<(&'static str, &'static str)>,
}

impl Reply {
    fn json(status: u16, value: &impl Serialize) -> Self {
        Self {
            status,
            body: Some(serde_json::to_string(value).expect("API replies have string keys")),
            header: None,
        }
    }

    fn error(status: u16, message: impl fmt::Display) -> Self {
        Self::json(status, &json!({ "error": message.to_string() }))
    }

    fn no_content() -> Self {
        Self {
            status: 204,
            body: None,
            header: None,
        }
    }

    fn into_response(self) -> tiny_http::Response<Cursor<Vec<u8>>> {
        let content_type = self
            .body
            .is_some()
            .then_some(("Content-Type", "application/json"));
        let mut response = tiny_http::Response::from_data(self.body.unwrap_or_default())
            .with_status_code(self.status);
        for (name, value) in content_type.into_iter().chain(self.header) {
            response.add_header(Header::from_bytes(name, value).expect("ASCII header"));
        }
        response
    }
}

/// Sends requests to [`Requests`] as the server thread does, minus HTTP.
#[cfg(test)]
pub struct Client(Sender<Call>);

#[cfg(test)]
pub fn connect() -> (Client, Requests) {
    let (calls, requests) = mpsc::channel();
    (Client(calls), Requests(requests))
}

#[cfg(test)]
impl Client {
    pub fn send(&self, method: &str, url: &str, body: &str) -> Pending {
        submit(&self.0, method, url, body.as_bytes())
    }
}

#[cfg(test)]
impl Reply {
    pub fn status(&self) -> u16 {
        self.status
    }
}

#[cfg(test)]
mod tests;
