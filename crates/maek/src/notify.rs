//! Sends alerts to webhooks. A thread of its own makes the requests, so a slow
//! or dead webhook never stalls a front end.

use std::fmt;
use std::iter;
use std::net::IpAddr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result};
use maek_core::alert::{Alert, AlertKind, AlertRules, Alerter};
use maek_core::health::Health;
use maek_core::monitor::Monitor;
use serde::{Deserialize, Serialize};
use ureq::http::Uri;

const TIMEOUT: Duration = Duration::from_secs(5);
/// The waits before the second and the third attempt.
const BACKOFF: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];
const ATTEMPTS: usize = BACKOFF.len() + 1;
/// How long a stopping maek goes on starting attempts for queued alerts.
const GRACE: Duration = Duration::from_secs(5);

/// Which changes to alert on, and where to send the alerts.
#[derive(Debug, PartialEq, Eq)]
pub struct Alerting {
    pub rules: AlertRules,
    pub webhooks: Vec<Webhook>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Webhook {
    pub url: WebhookUrl,
    #[serde(default)]
    pub format: Format,
}

/// How a webhook wants an alert written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum Format {
    #[default]
    Json,
    Slack,
}

impl TryFrom<String> for Format {
    type Error = &'static str;

    /// The error never repeats the value, in case a webhook URL was pasted
    /// into the wrong key.
    fn try_from(format: String) -> Result<Self, Self::Error> {
        match format.as_str() {
            "json" => Ok(Self::Json),
            "slack" => Ok(Self::Slack),
            _ => Err("a webhook's format must be `json` or `slack`"),
        }
    }
}

/// A webhook's URL: `https://`, or `http://` to a loopback address. Its path
/// can be a secret, as a Slack webhook's is, so it shows as its origin, the
/// scheme, host and port, and nothing more.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct WebhookUrl {
    url: String,
    origin: String,
}

impl TryFrom<String> for WebhookUrl {
    type Error = String;

    fn try_from(url: String) -> Result<Self, Self::Error> {
        let malformed = || "a webhook url must be a whole http:// or https:// URL".to_owned();
        let uri: Uri = url.parse().map_err(|_| malformed())?;
        let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
            return Err(malformed());
        };
        let host = authority.host();
        let origin = match authority.port_u16() {
            Some(port) => format!("{scheme}://{host}:{port}"),
            None => format!("{scheme}://{host}"),
        };
        let loopback = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
        match scheme {
            "https" => Ok(Self { url, origin }),
            "http" if loopback => Ok(Self { url, origin }),
            _ => Err(format!(
                "webhook {origin}: use https://, or http:// to a loopback address"
            )),
        }
    }
}

impl fmt::Display for WebhookUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.origin)
    }
}

impl fmt::Debug for WebhookUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WebhookUrl({})", self.origin)
    }
}

/// Turns the monitor's health changes into requests to every webhook.
/// Without `[alerts]` in the config, it sends nothing.
pub struct Alerts(Option<Sending>);

struct Sending {
    alerter: Alerter,
    /// One per webhook, so a dead webhook never holds up another.
    queues: Vec<Queue>,
    /// One per webhook, in the order of `queues`.
    deliveries: Vec<Delivery>,
    /// What became of each alert, by the index of its webhook.
    outcomes: Receiver<(usize, Result<(), Failure>)>,
    /// Set when maek stops: no attempt starts after it.
    deadline: Arc<OnceLock<Instant>>,
}

/// How the alerts to one webhook fared since maek started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    /// The webhook's scheme, host and port, never its path.
    pub origin: String,
    pub sent: u64,
    pub failed: u64,
    /// Why the newest alert failed, until a later one is delivered.
    pub last_error: Option<String>,
}

impl Delivery {
    pub fn new(origin: String) -> Self {
        Self {
            origin,
            sent: 0,
            failed: 0,
            last_error: None,
        }
    }

    /// Counts one alert, delivered or failed for the reason given.
    pub fn record(&mut self, outcome: Result<(), String>) {
        match outcome {
            Ok(()) => self.sent += 1,
            Err(_) => self.failed += 1,
        }
        self.last_error = outcome.err();
    }
}

/// Why an alert did not reach its webhook.
#[derive(Debug)]
struct Failure {
    /// Fewer than [`ATTEMPTS`] when maek stopped first.
    attempts: usize,
    /// What went wrong on the last attempt, or that maek stopped before the
    /// first.
    reason: String,
}

impl Failure {
    /// The line headless prints for it.
    fn message(&self, origin: &str) -> String {
        let Self { attempts, reason } = self;
        if *attempts == 0 {
            format!("alert to {origin} not sent: {reason}")
        } else if *attempts < ATTEMPTS {
            format!(
                "alert to {origin} failed after {attempts} of {ATTEMPTS} attempts, then maek stopped: {reason}"
            )
        } else {
            format!("alert to {origin} failed after {attempts} attempts: {reason}")
        }
    }
}

/// The bodies waiting for one webhook, and the thread that POSTs them.
struct Queue {
    format: Format,
    bodies: Sender<String>,
    thread: JoinHandle<()>,
}

/// Starts a delivery thread per webhook, unless there is nothing to alert on.
pub fn start(alerting: Option<Alerting>) -> Result<Alerts> {
    let Some(Alerting { rules, webhooks }) = alerting else {
        return Ok(Alerts(None));
    };
    let (settled, outcomes) = mpsc::channel();
    let deadline = Arc::new(OnceLock::new());
    let mut queues = Vec::with_capacity(webhooks.len());
    let mut deliveries = Vec::with_capacity(webhooks.len());
    for (index, Webhook { url, format }) in webhooks.into_iter().enumerate() {
        deliveries.push(Delivery::new(url.to_string()));
        let (bodies, queued) = mpsc::channel::<String>();
        let settled = settled.clone();
        let stop = Arc::clone(&deadline);
        let thread = std::thread::Builder::new()
            .name("alerts".into())
            .spawn(move || {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .timeout_global(Some(TIMEOUT))
                    .http_status_as_error(false)
                    .max_redirects(0)
                    .build()
                    .into();
                for body in queued {
                    let _ = settled.send((index, deliver(&agent, &url, &body, &stop)));
                }
            })
            .context("cannot start an alerts thread")?;
        queues.push(Queue {
            format,
            bodies,
            thread,
        });
    }
    Ok(Alerts(Some(Sending {
        alerter: Alerter::new(rules),
        queues,
        deliveries,
        outcomes,
        deadline,
    })))
}

impl Sending {
    /// Counts the alerts settled since the last call, and returns the line
    /// for each one that failed.
    fn settle(&mut self) -> Vec<String> {
        let mut failures = Vec::new();
        for (index, outcome) in self.outcomes.try_iter() {
            let delivery = &mut self.deliveries[index];
            if let Err(failure) = &outcome {
                failures.push(failure.message(&delivery.origin));
            }
            delivery.record(outcome.map_err(|failure| failure.reason));
        }
        failures
    }
}

impl Alerts {
    /// Queues the alerts raised by the monitor's changes since the last call,
    /// and returns the deliveries that failed since then.
    pub fn update(&mut self, monitor: &Monitor, now: SystemTime) -> Vec<String> {
        let Some(sending) = &mut self.0 else {
            return Vec::new();
        };
        for alert in sending.alerter.update(monitor, now) {
            let name = crate::api::name_of(monitor, &alert.transition.stream);
            for queue in &sending.queues {
                let _ = queue.bodies.send(body(queue.format, &alert, name));
            }
        }
        sending.settle()
    }

    /// Each webhook's deliveries, in config order, as of the last
    /// [`update`](Self::update).
    pub fn deliveries(&self) -> &[Delivery] {
        self.0
            .as_ref()
            .map_or(&[], |sending| sending.deliveries.as_slice())
    }

    /// Queues the alerts for the last changes, then waits until every queued
    /// alert is delivered or has failed. No attempt starts after [`GRACE`],
    /// so with a dead webhook the wait ends within `GRACE` plus one request's
    /// [`TIMEOUT`]. Returns the deliveries that failed since the last call.
    pub fn close(mut self, monitor: &Monitor, now: SystemTime) -> Vec<String> {
        let mut failures = self.update(monitor, now);
        let Some(mut sending) = self.0 else {
            return failures;
        };
        let _ = sending.deadline.set(Instant::now() + GRACE);
        // Dropping a queue's sender lets its thread end once it is empty.
        let threads: Vec<JoinHandle<()>> =
            sending.queues.drain(..).map(|queue| queue.thread).collect();
        for thread in threads {
            let _ = thread.join();
        }
        failures.extend(sending.settle());
        failures
    }
}

/// POSTs `body` to `url`, trying again after each wait in [`BACKOFF`] unless
/// maek stops first. Only a 2xx answer counts, and a redirect is not
/// followed, so the body goes nowhere but the webhook.
fn deliver(
    agent: &ureq::Agent,
    url: &WebhookUrl,
    body: &str,
    stop: &OnceLock<Instant>,
) -> Result<(), Failure> {
    let mut attempts = 0;
    let mut reason = "maek stopped first".to_owned();
    for wait in iter::once(Duration::ZERO).chain(BACKOFF) {
        if !wait_unless_stopped(wait, stop) {
            break;
        }
        attempts += 1;
        reason = match agent
            .post(&url.url)
            .content_type("application/json")
            .send(body)
        {
            Ok(response) if response.status().is_success() => return Ok(()),
            Ok(response) => format!("it answered {}", response.status().as_u16()),
            Err(error) => describe(&error),
        };
    }
    Err(Failure { attempts, reason })
}

/// Sleeps for `wait`, or until the deadline once maek is stopping. Returns
/// whether another attempt may start.
fn wait_unless_stopped(wait: Duration, stop: &OnceLock<Instant>) -> bool {
    let left = |deadline: &Instant| deadline.saturating_duration_since(Instant::now());
    std::thread::sleep(stop.get().map_or(wait, |deadline| wait.min(left(deadline))));
    stop.get().is_none_or(|deadline| !left(deadline).is_zero())
}

/// What went wrong, in words that never repeat the URL.
fn describe(error: &ureq::Error) -> String {
    match error {
        ureq::Error::Io(error) => error.kind().to_string(),
        ureq::Error::Timeout(_) => format!("no answer within {} s", TIMEOUT.as_secs()),
        ureq::Error::HostNotFound => "host not found".into(),
        ureq::Error::ConnectionFailed => "connection failed".into(),
        ureq::Error::Tls(reason) => format!("TLS: {reason}"),
        ureq::Error::Rustls(error) => format!("TLS: {error}"),
        _ => "the request failed".into(),
    }
}

/// The JSON a `json` webhook receives.
#[derive(Serialize)]
struct Event<'a> {
    stream: &'a str,
    name: &'a str,
    kind: &'static str,
    from: &'static str,
    to: &'static str,
    at: String,
    detail: String,
}

/// The request body for `alert` on a stream called `name`. It names the
/// stream by its credential-free id and says why with the cause text, so it
/// holds no credential.
fn body(format: Format, alert: &Alert, name: &str) -> String {
    let change = &alert.transition;
    match format {
        Format::Json => serde_json::to_string(&Event {
            stream: change.stream.as_str(),
            name,
            kind: match alert.kind {
                AlertKind::Problem => "problem",
                AlertKind::Recovery { .. } => "recovery",
            },
            from: crate::health_name(change.from),
            to: crate::health_name(change.to),
            at: crate::utc_timestamp(change.at),
            detail: crate::cause(change.cause),
        })
        .expect("an event has string keys"),
        Format::Slack => {
            let text = match alert.kind {
                AlertKind::Problem => {
                    let stamp = crate::utc_timestamp(change.at);
                    let clock = stamp.split_once('T').map_or(&*stamp, |(_, time)| time);
                    format!(
                        "{} {name} is {} ({}) since {} UTC",
                        icon(change.to),
                        crate::health_name(change.to),
                        crate::cause(change.cause),
                        clock.trim_end_matches('Z')
                    )
                }
                AlertKind::Recovery { since } => format!(
                    "{} {name} recovered after {}",
                    icon(Health::Healthy),
                    crate::tui::health_duration(Some(since), change.at)
                ),
            };
            serde_json::json!({ "text": text }).to_string()
        }
    }
}

/// The TUI's health colors, as emoji a chat shows.
fn icon(health: Health) -> &'static str {
    match health {
        Health::Healthy => "🟢",
        Health::Degraded => "🟡",
        Health::Unmeasured => "🟣",
        Health::Down => "🔴",
        Health::Unknown | Health::Paused => "⚪",
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Instant, UNIX_EPOCH};

    use maek_core::health::Thresholds;
    use maek_core::model::{Observation, Sample, StreamSpec, Unreachable};
    use maek_core::monitor::{Cause, Transition};
    use serde_json::{Value, json};

    use super::*;

    fn url(text: &str) -> Result<WebhookUrl, String> {
        WebhookUrl::try_from(text.to_owned())
    }

    #[test]
    fn a_webhook_url_is_https_or_loopback_http_and_shows_only_its_origin() {
        for (text, origin) in [
            (
                "https://hooks.slack.com/services/T0/B0/secret",
                "https://hooks.slack.com",
            ),
            (
                "http://127.0.0.1:9000/hook?key=secret",
                "http://127.0.0.1:9000",
            ),
            ("http://[::1]:9000/secret", "http://[::1]:9000"),
            (
                "https://user:secret@example.com:8443/x",
                "https://example.com:8443",
            ),
        ] {
            let url = url(text).unwrap();
            assert_eq!(url.to_string(), origin);
            assert_eq!(format!("{url:?}"), format!("WebhookUrl({origin})"));
        }
        for (text, error) in [
            (
                "http://10.0.0.1:8080/secret",
                "webhook http://10.0.0.1:8080: use https://, or http:// to a loopback address",
            ),
            (
                "http://localhost/secret",
                "webhook http://localhost: use https://, or http:// to a loopback address",
            ),
            (
                "ftp://hooks.example.com/secret",
                "webhook ftp://hooks.example.com: use https://, or http:// to a loopback address",
            ),
            (
                "hooks.slack.com/services/secret",
                "a webhook url must be a whole http:// or https:// URL",
            ),
            (
                "https://hooks slack com/secret",
                "a webhook url must be a whole http:// or https:// URL",
            ),
        ] {
            assert_eq!(url(text).unwrap_err(), error);
        }
    }

    #[test]
    fn a_bad_format_does_not_repeat_its_value() {
        let error = Format::try_from("https://hooks.slack.com/secret".to_owned()).unwrap_err();
        assert!(!error.contains("secret"), "{error}");
        assert_eq!(Format::try_from("slack".to_owned()), Ok(Format::Slack));
    }

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    /// `lobby` going down at 04:05:06, or healthy again at 04:08:06.
    fn alert(kind: AlertKind) -> Alert {
        let problem = kind == AlertKind::Problem;
        Alert {
            kind,
            transition: Transition {
                stream: StreamSpec::from_url("rtsp://admin:secret@10.0.0.5/live").id,
                from: if problem {
                    Health::Healthy
                } else {
                    Health::Down
                },
                to: if problem {
                    Health::Down
                } else {
                    Health::Healthy
                },
                at: at(if problem {
                    1_795_838_706
                } else {
                    1_795_838_886
                }),
                cause: if problem {
                    Cause::Observed(Observation::Unreachable(Unreachable::Timeout))
                } else {
                    Cause::Observed(measured())
                },
            },
        }
    }

    fn measured() -> Observation {
        Observation::Measured(Sample {
            bitrate_kbps: 1500.0,
            loss_pct: 0.0,
            jitter_ms: 2.0,
            fps: Some(25.0),
            setup_latency_ms: None,
            packets_received: 400,
            packets_lost: 0,
        })
    }

    fn parsed(body: &str) -> Value {
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn a_json_webhook_gets_the_change_and_its_cause() {
        assert_eq!(
            parsed(&body(Format::Json, &alert(AlertKind::Problem), "lobby")),
            json!({
                "stream": "rtsp://10.0.0.5/live",
                "name": "lobby",
                "kind": "problem",
                "from": "healthy",
                "to": "down",
                "at": "2026-11-28T04:05:06Z",
                "detail": "timed out",
            })
        );
        let recovery = alert(AlertKind::Recovery {
            since: at(1_795_838_706),
        });
        let recovery = parsed(&body(Format::Json, &recovery, "lobby"));
        assert_eq!(
            (&recovery["kind"], &recovery["from"], &recovery["to"]),
            (&json!("recovery"), &json!("down"), &json!("healthy"))
        );
    }

    #[test]
    fn a_slack_webhook_gets_one_line_of_text() {
        assert_eq!(
            parsed(&body(Format::Slack, &alert(AlertKind::Problem), "lobby")),
            json!({ "text": "🔴 lobby is down (timed out) since 04:05:06 UTC" })
        );
        let recovery = alert(AlertKind::Recovery {
            since: at(1_795_838_706),
        });
        assert_eq!(
            parsed(&body(Format::Slack, &recovery, "lobby")),
            json!({ "text": "🟢 lobby recovered after 3m" })
        );
    }

    /// A monitor whose streams, `lobby` first, have just gone down.
    fn streams_down(names: &[&str]) -> Monitor {
        let specs: Vec<StreamSpec> = names
            .iter()
            .map(|name| StreamSpec::new(*name, format!("rtsp://admin:secret@10.0.0.5/{name}")))
            .collect();
        let mut monitor = Monitor::new(specs.clone(), Thresholds::default());
        for spec in specs {
            monitor.record(
                &spec.id,
                Observation::Unreachable(Unreachable::Timeout),
                SystemTime::now(),
            );
        }
        monitor
    }

    fn a_stream_down() -> Monitor {
        streams_down(&["lobby"])
    }

    fn alerts_to(url: &str, format: Format) -> Alerts {
        alerts_to_each(&[url], format)
    }

    fn alerts_to_each(urls: &[&str], format: Format) -> Alerts {
        let webhooks = urls
            .iter()
            .map(|url| Webhook {
                url: WebhookUrl::try_from((*url).to_owned()).unwrap(),
                format,
            })
            .collect();
        start(Some(Alerting {
            rules: AlertRules::default(),
            webhooks,
        }))
        .unwrap()
    }

    /// A local port that nothing listens on.
    fn closed_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[test]
    fn each_webhook_receives_a_post_of_the_alert() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let mut alerts = alerts_to(
            &format!("http://127.0.0.1:{port}/hook/secret"),
            Format::Json,
        );
        let monitor = a_stream_down();
        assert_eq!(
            alerts.update(&monitor, SystemTime::now()),
            Vec::<String>::new()
        );

        let mut request = server
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .expect("the alert arrives");
        let mut received = String::new();
        request.as_reader().read_to_string(&mut received).unwrap();
        let content_type = request
            .headers()
            .iter()
            .find(|header| header.field.equiv("Content-Type"))
            .map(|header| header.value.to_string());
        assert_eq!(
            (request.method().as_str(), request.url()),
            ("POST", "/hook/secret")
        );
        assert_eq!(content_type.as_deref(), Some("application/json"));
        let received = parsed(&received);
        assert_eq!(
            (&received["stream"], &received["name"], &received["kind"]),
            (
                &json!("rtsp://10.0.0.5/lobby"),
                &json!("lobby"),
                &json!("problem")
            )
        );
        request.respond(tiny_http::Response::empty(204)).unwrap();
    }

    #[test]
    fn a_failed_delivery_names_only_the_webhooks_origin() {
        let port = closed_port();
        let mut alerts = alerts_to(
            &format!("http://127.0.0.1:{port}/hook/secret"),
            Format::Slack,
        );
        let monitor = a_stream_down();
        let started = Instant::now();
        let mut failures = alerts.update(&monitor, SystemTime::now());
        while failures.is_empty() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
            failures = alerts.update(&monitor, SystemTime::now());
        }
        assert_eq!(
            failures,
            [format!(
                "alert to http://127.0.0.1:{port} failed after 3 attempts: connection refused"
            )]
        );
        assert!(
            started.elapsed() >= Duration::from_secs(3),
            "it waited between attempts"
        );
    }

    #[test]
    fn deliveries_count_each_alert_and_keep_the_newest_failure_until_one_is_delivered() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let answering = std::thread::spawn(move || {
            for status in [500, 500, 500, 204] {
                let request = server
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .expect("an attempt arrives");
                request.respond(tiny_http::Response::empty(status)).unwrap();
            }
        });
        let mut alerts = alerts_to(
            &format!("http://127.0.0.1:{port}/hook/secret"),
            Format::Json,
        );
        let origin = format!("http://127.0.0.1:{port}");
        let mut monitor = a_stream_down();
        assert_eq!(
            alerts.update(&monitor, SystemTime::now()),
            Vec::<String>::new()
        );
        assert_eq!(alerts.deliveries(), [Delivery::new(origin.clone())]);

        let settled = |alerts: &mut Alerts, monitor: &Monitor, count: u64| {
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(10) {
                alerts.update(monitor, SystemTime::now());
                let delivery = &alerts.deliveries()[0];
                if delivery.sent + delivery.failed == count {
                    return delivery.clone();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("no alert settled");
        };
        assert_eq!(
            settled(&mut alerts, &monitor, 1),
            Delivery {
                origin: origin.clone(),
                sent: 0,
                failed: 1,
                last_error: Some("it answered 500".into()),
            }
        );

        let lobby = monitor.streams()[0].spec.id.clone();
        monitor.record(&lobby, measured(), SystemTime::now());
        assert_eq!(
            settled(&mut alerts, &monitor, 2),
            Delivery {
                origin,
                sent: 1,
                failed: 1,
                last_error: None,
            }
        );
        answering.join().unwrap();
    }

    #[test]
    fn without_alerts_there_are_no_deliveries() {
        assert_eq!(start(None).unwrap().deliveries(), []);
    }

    #[test]
    fn closing_delivers_what_is_queued_and_a_dead_webhook_holds_up_no_other() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let started = Instant::now();
        let receiver = std::thread::spawn(move || {
            let mut request = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .expect("the alert arrives");
            let arrived = started.elapsed();
            let mut body = String::new();
            request.as_reader().read_to_string(&mut body).unwrap();
            request.respond(tiny_http::Response::empty(204)).unwrap();
            (arrived, body)
        });
        let dead = closed_port();
        let alerts = alerts_to_each(
            &[
                &format!("http://127.0.0.1:{dead}/hook"),
                &format!("http://127.0.0.1:{port}/hook"),
            ],
            Format::Slack,
        );
        assert_eq!(
            alerts.close(&a_stream_down(), SystemTime::now()),
            [format!(
                "alert to http://127.0.0.1:{dead} failed after 3 attempts: connection refused"
            )]
        );
        let (arrived, body) = receiver.join().unwrap();
        assert!(arrived < Duration::from_secs(1), "{arrived:?}");
        assert_eq!(
            parsed(&body)["text"]
                .as_str()
                .map(|text| text.contains("lobby is down")),
            Some(true)
        );
    }

    #[test]
    fn closing_gives_up_on_a_dead_webhook_after_its_grace() {
        let port = closed_port();
        let alerts = alerts_to(
            &format!("http://127.0.0.1:{port}/hook/secret"),
            Format::Json,
        );
        let started = Instant::now();
        let failures = alerts.close(&streams_down(&["lobby", "dock"]), SystemTime::now());
        let waited = started.elapsed();
        assert_eq!(
            failures,
            [
                format!(
                    "alert to http://127.0.0.1:{port} failed after 3 attempts: connection refused"
                ),
                format!(
                    "alert to http://127.0.0.1:{port} failed after 2 of 3 attempts, then maek stopped: connection refused"
                ),
            ]
        );
        assert!(
            GRACE <= waited && waited < GRACE + Duration::from_secs(1),
            "{waited:?}"
        );
    }
}
