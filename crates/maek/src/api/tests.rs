use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, UNIX_EPOCH};

use maek_core::health::Thresholds;
use maek_core::model::{Sample, StreamSpec, Unmeasured, Unreachable};
use maek_core::monitor::Cause;
use serde_json::Value;

use super::*;
use crate::history::Target;

/// 2026-11-28T04:05:06Z plus `seconds`.
fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_795_838_706 + seconds)
}

fn measured(loss_pct: f64, fps: Option<f64>) -> Observation {
    Observation::Measured(Sample {
        bitrate_kbps: 4000.0,
        loss_pct,
        jitter_ms: 2.5,
        fps,
        setup_latency_ms: None,
        packets_received: 400,
        packets_lost: 0,
    })
}

const LOBBY: &str = "/v1/streams/rtsp%3A%2F%2Fcam-1%2Flive";

fn defaults(transport: RtspTransport, tls_verify: bool) -> crate::Defaults {
    crate::Defaults {
        transport,
        tls_verify,
    }
}

/// A front end on simulated streams that answers requests as its loop does.
struct Front {
    monitor: Monitor,
    source: Source,
    client: Client,
    requests: Requests,
    /// Every health change the answers made, oldest first.
    changes: Vec<Transition>,
    history: HistoryWriter,
    deliveries: Vec<Delivery>,
}

impl Front {
    fn new(specs: impl IntoIterator<Item = StreamSpec>) -> Self {
        let monitor = Monitor::new(specs, Thresholds::default());
        let specs: Vec<StreamSpec> = monitor.streams().iter().map(|s| s.spec.clone()).collect();
        let (client, requests) = connect();
        Self {
            source: Source::demo(&specs, Duration::ZERO, defaults(RtspTransport::Tcp, true)),
            monitor,
            client,
            requests,
            changes: Vec::new(),
            history: HistoryWriter::start(Target::Off, at(0)),
            deliveries: Vec::new(),
        }
    }

    fn cameras() -> Self {
        Self::new([
            StreamSpec::new("lobby", "rtsp://admin:secret@cam-1/live"),
            StreamSpec::new("dock", "rtp://239.1.1.1:5004"),
        ])
    }

    /// Sends one request, answers it at `at`, and returns the status and the
    /// body, which is `null` when empty.
    fn call(&mut self, method: &str, url: &str, body: &str, at: SystemTime) -> (u16, Value) {
        let reply = self.client.send(method, url, body);
        let changes = self.requests.answer(
            &mut self.monitor,
            &mut self.source,
            &self.history,
            &self.deliveries,
            at,
        );
        self.changes.extend(changes);
        let reply = reply.recv().unwrap();
        let body = reply
            .body
            .as_deref()
            .map_or(Value::Null, |body| serde_json::from_str(body).unwrap());
        (reply.status, body)
    }

    fn get(&mut self, url: &str) -> Value {
        let (status, body) = self.call("GET", url, "", at(999));
        assert_eq!(status, 200, "{body}");
        body
    }

    fn observe(&mut self, url: &str, observation: Observation, at: SystemTime) {
        let id = StreamId::from_url(url);
        assert!(self.monitor.record(&id, observation, at).is_some(), "{id}");
    }

    /// The ids of the streams the source simulates, in its order.
    fn simulated(&mut self) -> Vec<String> {
        let drained = self
            .source
            .drain()
            .into_iter()
            .flat_map(|batch| batch.observations);
        drained.map(|(id, _)| id.to_string()).collect()
    }
}

fn error(message: &str) -> Value {
    serde_json::json!({ "error": message })
}

#[test]
fn each_endpoint_parses_to_its_command() {
    let cam = || StreamId::from_url("rtsp://cam/live");
    let add = |name: Option<&str>| ApiCommand::AddStream {
        url: "rtsp://cam/live".into(),
        name: name.map(String::from),
        transport: None,
        tls_verify: None,
    };
    for (method, url, body, expected) in [
        ("GET", "/v1/streams", "", ApiCommand::ListStreams),
        ("GET", "/v1/streams?verbose=1", "", ApiCommand::ListStreams),
        (
            "POST",
            "/v1/streams",
            r#"{"url": "rtsp://cam/live"}"#,
            add(None),
        ),
        (
            "POST",
            "/v1/streams",
            r#"{"url": "rtsp://cam/live", "name": " lobby "}"#,
            add(Some("lobby")),
        ),
        (
            "POST",
            "/v1/streams",
            r#"{"url": "rtsp://cam/live", "name": "  "}"#,
            add(None),
        ),
        (
            "POST",
            "/v1/streams",
            r#"{"url": "rtsp://cam/live", "transport": "udp"}"#,
            ApiCommand::AddStream {
                url: "rtsp://cam/live".into(),
                name: None,
                transport: Some(RtspTransport::Udp),
                tls_verify: None,
            },
        ),
        (
            "POST",
            "/v1/streams",
            r#"{"url": "rtsps://cam/live", "tls_verify": false}"#,
            ApiCommand::AddStream {
                url: "rtsps://cam/live".into(),
                name: None,
                transport: None,
                tls_verify: Some(false),
            },
        ),
        (
            "DELETE",
            "/v1/streams/rtsp%3A%2F%2Fcam%2Flive",
            "",
            ApiCommand::RemoveStream(cam()),
        ),
        (
            "DELETE",
            "/v1/streams/rtsp:%2f%2fcam%2flive",
            "",
            ApiCommand::RemoveStream(cam()),
        ),
        (
            "DELETE",
            "/v1/streams/rtsp%3A%2F%2Fadmin%3Asecret%40cam%2Flive",
            "",
            ApiCommand::RemoveStream(cam()),
        ),
        (
            "DELETE",
            "/v1/streams/rtsp%3A%2F%2Fcam%2Fa%2520b",
            "",
            ApiCommand::RemoveStream(StreamId::from_url("rtsp://cam/a%20b")),
        ),
        (
            "POST",
            "/v1/streams/rtsp%3A%2F%2Fcam%2Flive/pause",
            "",
            ApiCommand::Pause(cam()),
        ),
        (
            "POST",
            "/v1/streams/rtsp%3A%2F%2Fcam%2Flive/resume",
            "",
            ApiCommand::Resume(cam()),
        ),
        ("GET", "/v1/events", "", ApiCommand::Events { limit: 100 }),
        (
            "GET",
            "/v1/events?limit=5",
            "",
            ApiCommand::Events { limit: 5 },
        ),
        (
            "GET",
            "/v1/events?since=x&limit=0",
            "",
            ApiCommand::Events { limit: 0 },
        ),
        (
            "GET",
            "/v1/events?limit=5000",
            "",
            ApiCommand::Events { limit: 1000 },
        ),
        ("GET", "/v1/history", "", ApiCommand::History),
        ("GET", "/v1/history?window=7d", "", ApiCommand::History),
        ("GET", "/v1/status", "", ApiCommand::Status),
    ] {
        assert_eq!(
            parse(method, url, body.as_bytes()),
            Ok(expected),
            "{method} {url} {body}"
        );
    }
}

#[test]
fn unknown_paths_wrong_methods_and_bad_ids_are_rejected() {
    for (method, url, status, allow) in [
        ("GET", "/", 404, None),
        ("GET", "/v1", 404, None),
        ("GET", "/v2/streams", 404, None),
        ("GET", "/v1/streams/", 404, None),
        ("POST", "/v1/streams//pause", 404, None),
        ("POST", "/v1/streams/x/stop", 404, None),
        ("GET", "/v1/events/latest", 404, None),
        ("GET", "/v1/history/lobby", 404, None),
        ("GET", "/v1/status/", 404, None),
        ("PUT", "/v1/streams", 405, Some("GET, POST")),
        ("GET", "/v1/streams/x", 405, Some("DELETE")),
        ("DELETE", "/v1/streams/x/pause", 405, Some("POST")),
        ("GET", "/v1/streams/x/resume", 405, Some("POST")),
        ("POST", "/v1/events", 405, Some("GET")),
        ("DELETE", "/v1/history", 405, Some("GET")),
        ("POST", "/v1/status", 405, Some("GET")),
        ("DELETE", "/v1/streams/%ZZ", 400, None),
        ("DELETE", "/v1/streams/rtsp%3", 400, None),
        ("DELETE", "/v1/streams/%C3%28", 400, None),
        ("POST", "/v1/streams/%+1/pause", 400, None),
        ("GET", "/v1/events?limit=ten", 400, None),
        ("GET", "/v1/events?limit=-1", 400, None),
        ("GET", "/v1/events?limit=", 400, None),
    ] {
        let rejected = parse(method, url, b"").unwrap_err();
        assert_eq!(rejected.status, status, "{method} {url}");
        assert_eq!(rejected.header, allow.map(|allow| ("Allow", allow)));
        let body: Value = serde_json::from_str(&rejected.body.unwrap()).unwrap();
        assert!(body["error"].is_string(), "{method} {url}: {body}");
    }
}

#[test]
fn a_bad_body_is_rejected_without_repeating_it() {
    for body in [
        "",
        "{",
        "[]",
        "null",
        r#"{"url": 5}"#,
        r#"{"name": "lobby"}"#,
        r#"{"url": "rtsp://cam/live", "nmae": "lobby"}"#,
        r#""rtsp://admin:secret@cam/live""#,
        r#"{"url": ["rtsp://admin:secret@cam/live"]}"#,
        r#"{"url": "rtsp://admin:secret@cam/live", "name": 7}"#,
        r#"{"url": "rtsp://admin:secret@cam/live", "transport": "UDP"}"#,
        r#"{"url": "rtsp://admin:secret@cam/live", "transport": true}"#,
        r#"{"url": "rtsps://admin:secret@cam/live", "tls_verify": "no"}"#,
    ] {
        let rejected = parse("POST", "/v1/streams", body.as_bytes()).unwrap_err();
        assert_eq!(rejected.status, 400, "{body}");
        assert!(!rejected.body.unwrap().contains("secret"), "{body}");
    }
}

#[test]
fn a_token_is_needed_once_one_is_configured() {
    assert!(authorized(None, None));
    assert!(authorized(None, Some("Bearer anything")));

    let token = Token::try_from("s3cr3t".to_owned()).unwrap();
    for (header, expected) in [
        (Some("Bearer s3cr3t"), true),
        (Some("bearer s3cr3t"), true),
        (Some("Bearer  s3cr3t "), true),
        (None, false),
        (Some(""), false),
        (Some("Bearer"), false),
        (Some("Bearer "), false),
        (Some("s3cr3t"), false),
        (Some("Basic s3cr3t"), false),
        (Some("Bearer s3cr3"), false),
        (Some("Bearer s3cr3t4"), false),
        (Some("Bearer S3CR3T"), false),
    ] {
        assert_eq!(authorized(Some(&token), header), expected, "{header:?}");
    }
}

#[test]
fn a_token_is_printable_ascii_and_debug_hides_it() {
    for bad in ["", "two words", "tab\there", "naïve"] {
        assert!(Token::try_from(bad.to_owned()).is_err(), "{bad:?}");
    }
    let token = Token::try_from("s3cr3t".to_owned()).unwrap();
    assert!(!format!("{token:?}").contains("s3cr3t"));
}

#[test]
fn listening_off_loopback_needs_a_token() {
    for listen in ["0.0.0.0:7070", "[::]:7070", "192.0.2.1:7070"] {
        let Err(error) = start(Some(listen.parse().unwrap()), None) else {
            panic!("{listen} started without a token");
        };
        assert_eq!(
            error.to_string(),
            format!("--listen {listen} needs api_token")
        );
    }
}

#[test]
fn streams_list_health_since_and_the_current_observation() {
    let mut front = Front::new([
        StreamSpec::new("lobby", "rtsp://admin:secret@cam-1/live"),
        StreamSpec::new("dock", "rtp://239.1.1.1:5004"),
        StreamSpec::new("gate", "rtsp://cam-2/live"),
        StreamSpec::from_url("rtsp://cam-3/live"),
    ]);
    front.observe("rtsp://cam-1/live", measured(0.5, Some(25.0)), at(0));
    front.observe("rtp://239.1.1.1:5004", measured(3.0, None), at(1));
    front.observe(
        "rtsp://cam-2/live",
        Observation::Unmeasured(Unmeasured::NoPackets),
        at(1),
    );
    front.observe(
        "rtsp://cam-2/live",
        Observation::Unreachable(Unreachable::Timeout),
        at(2),
    );

    assert_eq!(
        front.get("/v1/streams"),
        serde_json::json!([
            {
                "id": "rtsp://cam-1/live",
                "name": "lobby",
                "health": "healthy",
                "since": "2026-11-28T04:05:06Z",
                "paused": false,
                "latest": {"bitrate_kbps": 4000.0, "loss_pct": 0.5, "jitter_ms": 2.5, "fps": 25.0},
            },
            {
                "id": "rtp://239.1.1.1:5004",
                "name": "dock",
                "health": "degraded",
                "since": "2026-11-28T04:05:07Z",
                "paused": false,
                "latest": {"bitrate_kbps": 4000.0, "loss_pct": 3.0, "jitter_ms": 2.5, "fps": null},
            },
            {
                "id": "rtsp://cam-2/live",
                "name": "gate",
                "health": "down",
                "since": "2026-11-28T04:05:08Z",
                "paused": false,
                "latest": {"reason": "timed out"},
            },
            {
                "id": "rtsp://cam-3/live",
                "name": "rtsp://cam-3/live",
                "health": "unknown",
                "since": null,
                "paused": false,
                "latest": null,
            },
        ])
    );
}

#[test]
fn adding_a_stream_starts_it_and_never_repeats_its_password() {
    let mut front = Front::cameras();
    let created = front.call(
        "POST",
        "/v1/streams",
        r#"{"url": "rtsp://admin:secret@cam-9/live", "name": "gate"}"#,
        at(0),
    );
    assert_eq!(
        created,
        (201, serde_json::json!({"id": "rtsp://cam-9/live"}))
    );
    assert_eq!(
        front.get("/v1/streams")[2],
        serde_json::json!({
            "id": "rtsp://cam-9/live",
            "name": "gate",
            "health": "unknown",
            "since": "2026-11-28T04:05:06Z",
            "paused": false,
            "latest": null,
        })
    );
    assert_eq!(
        front.simulated(),
        [
            "rtsp://cam-1/live",
            "rtp://239.1.1.1:5004",
            "rtsp://cam-9/live"
        ]
    );

    for (body, status, message) in [
        (
            r#"{"url": "rtsp://admin:hunter2@cam-9/live"}"#,
            409,
            "rtsp://cam-9/live is already monitored",
        ),
        (
            r#"{"url": "rtsps://admin:secret@cam-8/live", "transport": "udp"}"#,
            422,
            "rtsps://cam-8/live: rtsps:// streams carry media inside TLS; UDP transport would need SRTP",
        ),
        (
            r#"{"url": "rtp://localhost:5004"}"#,
            422,
            "rtp://localhost:5004: rtp:// needs the IP address to listen on, such as a multicast group or 0.0.0.0",
        ),
        (
            r#"{"url": "rtsp://admin:secret@/live"}"#,
            422,
            "invalid stream URL rtsp:///live: URL has no host",
        ),
        (
            r#"{"url": "admin:secret@cam/live"}"#,
            422,
            "invalid stream URL ***@cam/live: URL must start with rtsp://, rtsps:// or rtp://",
        ),
    ] {
        assert_eq!(
            front.call("POST", "/v1/streams", body, at(1)),
            (status, error(message)),
            "{body}"
        );
    }
    assert_eq!(front.monitor.streams().len(), 3);
    assert!(front.changes.is_empty());
}

#[test]
fn an_added_stream_gets_the_transport_it_names_or_the_default() {
    let mut front = Front::new([]);
    front.source = Source::demo(&[], Duration::ZERO, defaults(RtspTransport::Udp, true));
    for body in [
        r#"{"url": "rtsp://cam-1/live"}"#,
        r#"{"url": "rtsp://cam-2/live", "transport": "tcp"}"#,
        r#"{"url": "rtsp://cam-3/live", "transport": "udp"}"#,
    ] {
        assert_eq!(
            front.call("POST", "/v1/streams", body, at(0)).0,
            201,
            "{body}"
        );
    }
    let transports: Vec<_> = front
        .monitor
        .streams()
        .iter()
        .map(|stream| stream.spec.transport)
        .collect();
    assert_eq!(
        transports,
        [RtspTransport::Udp, RtspTransport::Tcp, RtspTransport::Udp]
    );

    assert_eq!(
        front.call(
            "POST",
            "/v1/streams",
            r#"{"url": "rtp://239.1.1.1:5004", "transport": "udp"}"#,
            at(1)
        ),
        (
            422,
            error("rtp://239.1.1.1:5004: only rtsp:// streams take a transport")
        )
    );
    assert_eq!(front.monitor.streams().len(), 3);
}

#[test]
fn an_added_rtsps_stream_gets_tcp_and_the_verify_choice_it_names_or_the_default() {
    let mut front = Front::new([]);
    front.source = Source::demo(&[], Duration::ZERO, defaults(RtspTransport::Udp, false));
    for body in [
        r#"{"url": "rtsps://cam-1/live"}"#,
        r#"{"url": "rtsps://cam-2/live", "tls_verify": true}"#,
        r#"{"url": "rtsps://cam-3/live", "transport": "tcp", "tls_verify": false}"#,
        r#"{"url": "rtsp://cam-4/live"}"#,
    ] {
        assert_eq!(
            front.call("POST", "/v1/streams", body, at(0)).0,
            201,
            "{body}"
        );
    }
    let settings: Vec<_> = front
        .monitor
        .streams()
        .iter()
        .map(|stream| (stream.spec.transport, stream.spec.tls_verify))
        .collect();
    assert_eq!(
        settings,
        [
            (RtspTransport::Tcp, false),
            (RtspTransport::Tcp, true),
            (RtspTransport::Tcp, false),
            (RtspTransport::Udp, true),
        ]
    );

    assert_eq!(
        front.call(
            "POST",
            "/v1/streams",
            r#"{"url": "rtsp://admin:secret@cam-5/live", "tls_verify": false}"#,
            at(1)
        ),
        (
            422,
            error("rtsp://cam-5/live: only rtsps:// streams take tls_verify")
        )
    );
    assert_eq!(front.monitor.streams().len(), 4);
}

#[test]
fn removing_a_stream_stops_it_and_keeps_its_changes() {
    let mut front = Front::cameras();
    front.observe("rtsp://cam-1/live", measured(0.5, Some(25.0)), at(0));

    assert_eq!(front.call("DELETE", LOBBY, "", at(1)), (204, Value::Null));
    assert_eq!(front.get("/v1/streams").as_array().unwrap().len(), 1);
    assert_eq!(front.simulated(), ["rtp://239.1.1.1:5004"]);
    assert_eq!(
        front.call("DELETE", LOBBY, "", at(2)),
        (404, error("rtsp://cam-1/live is not monitored"))
    );
    assert_eq!(
        front.get("/v1/events"),
        serde_json::json!([{
            "stream": "rtsp://cam-1/live",
            "name": "rtsp://cam-1/live",
            "from": "unknown",
            "to": "healthy",
            "at": "2026-11-28T04:05:06Z",
            "cause": "bitrate=4000kbps loss=0.50% jitter=2.5ms fps=25.0",
        }])
    );
}

#[test]
fn pause_and_resume_each_change_health_once() {
    let mut front = Front::cameras();
    front.observe("rtsp://cam-1/live", measured(0.5, Some(25.0)), at(0));
    let pause = format!("{LOBBY}/pause");
    let resume = format!("{LOBBY}/resume");

    assert_eq!(
        front.call("POST", &pause, "", at(60)),
        (
            200,
            serde_json::json!({
                "id": "rtsp://cam-1/live",
                "name": "lobby",
                "health": "paused",
                "since": "2026-11-28T04:06:06Z",
                "paused": true,
                "latest": null,
            })
        )
    );
    assert_eq!(front.simulated(), ["rtp://239.1.1.1:5004"]);
    assert_eq!(
        front.call("POST", &pause, "", at(61)),
        (409, error("rtsp://cam-1/live is already paused"))
    );

    assert_eq!(
        front.call("POST", &resume, "", at(90)),
        (
            200,
            serde_json::json!({
                "id": "rtsp://cam-1/live",
                "name": "lobby",
                "health": "unknown",
                "since": "2026-11-28T04:06:36Z",
                "paused": false,
                "latest": null,
            })
        )
    );
    assert_eq!(front.simulated().len(), 2);
    assert_eq!(
        front.call("POST", &resume, "", at(91)),
        (409, error("rtsp://cam-1/live is not paused"))
    );
    for path in [
        "/v1/streams/rtsp%3A%2F%2Fcam-9%2Flive/pause",
        "/v1/streams/rtsp%3A%2F%2Fcam-9%2Flive/resume",
    ] {
        assert_eq!(
            front.call("POST", path, "", at(92)),
            (404, error("rtsp://cam-9/live is not monitored"))
        );
    }

    let changes: Vec<_> = front
        .changes
        .iter()
        .map(|change| (change.from, change.to, change.at, change.cause))
        .collect();
    assert_eq!(
        changes,
        [
            (Health::Healthy, Health::Paused, at(60), Cause::Operator),
            (Health::Paused, Health::Unknown, at(90), Cause::Operator),
        ]
    );
    assert_eq!(
        front.get("/v1/events?limit=2"),
        serde_json::json!([
            {
                "stream": "rtsp://cam-1/live",
                "name": "lobby",
                "from": "paused",
                "to": "unknown",
                "at": "2026-11-28T04:06:36Z",
                "cause": "operator",
            },
            {
                "stream": "rtsp://cam-1/live",
                "name": "lobby",
                "from": "healthy",
                "to": "paused",
                "at": "2026-11-28T04:06:06Z",
                "cause": "operator",
            },
        ])
    );
}

#[test]
fn events_come_newest_first_up_to_the_limit() {
    let mut front = Front::cameras();
    front.observe("rtsp://cam-1/live", measured(0.5, Some(25.0)), at(0));
    front.observe(
        "rtp://239.1.1.1:5004",
        Observation::Unmeasured(Unmeasured::NoPackets),
        at(1),
    );
    front.observe("rtsp://cam-1/live", measured(3.0, Some(25.0)), at(2));

    let summary = |events: Value| -> Vec<String> {
        let events = events.as_array().unwrap().clone();
        events
            .iter()
            .map(|event| format!("{} {} {}", event["at"], event["name"], event["to"]))
            .collect()
    };
    assert_eq!(
        summary(front.get("/v1/events")),
        [
            r#""2026-11-28T04:05:08Z" "lobby" "degraded""#,
            r#""2026-11-28T04:05:07Z" "dock" "unmeasured""#,
            r#""2026-11-28T04:05:06Z" "lobby" "healthy""#,
        ]
    );
    assert_eq!(summary(front.get("/v1/events?limit=1")).len(), 1);
    assert_eq!(front.get("/v1/events?limit=0"), serde_json::json!([]));
}

/// Sends one request over TCP and returns the whole response.
fn http(port: u16, method: &str, path: &str, authorization: Option<&str>) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let authorization =
        authorization.map_or(String::new(), |value| format!("Authorization: {value}\r\n"));
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: maek\r\n{authorization}Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

#[test]
fn the_server_checks_the_token_then_waits_for_the_front_end() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let token = Token::try_from("s3cr3t".to_owned()).unwrap();
    let requests = start(Some(SocketAddr::from(([127, 0, 0, 1], port))), Some(token)).unwrap();
    let client = std::thread::spawn(move || {
        [None, Some("Bearer s3cr3t"), Some("Bearer s3cr3t")]
            .map(|authorization| http(port, "DELETE", LOBBY, authorization))
    });

    let mut front = Front::cameras();
    while !client.is_finished() {
        front.answer_one_tick(&requests, at(0));
    }
    let [refused, removed, again] = client.join().unwrap();

    assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
    assert!(
        refused.contains("\r\nWWW-Authenticate: Bearer\r\n"),
        "{refused}"
    );
    assert!(refused.contains("\r\nContent-Type: application/json\r\n"));
    assert!(refused.ends_with(r#"{"error":"missing or wrong bearer token"}"#));
    assert!(removed.starts_with("HTTP/1.1 204 "), "{removed}");
    assert!(!removed.contains("Content-Type"), "{removed}");
    assert!(again.starts_with("HTTP/1.1 404 "), "{again}");
    assert!(again.ends_with(r#"{"error":"rtsp://cam-1/live is not monitored"}"#));
    assert_eq!(front.monitor.streams().len(), 1);
}

impl Front {
    /// Answers the server's requests once, as one pass of a front end's loop.
    fn answer_one_tick(&mut self, requests: &Requests, at: SystemTime) {
        requests.answer(
            &mut self.monitor,
            &mut self.source,
            &self.history,
            &self.deliveries,
            at,
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    /// The same front end, recording its changes in an in-memory history
    /// whose session starts at `at(0)`.
    fn with_history(mut self) -> Self {
        self.history = HistoryWriter::start(Target::Memory, at(0));
        self
    }
}

#[test]
fn history_lists_each_stream_over_each_window_up_to_now() {
    let mut front = Front::cameras().with_history();
    front.observe("rtsp://cam-1/live", measured(0.5, Some(25.0)), at(1));
    front.observe(
        "rtp://239.1.1.1:5004",
        Observation::Unmeasured(Unmeasured::NoPackets),
        at(5),
    );
    front.observe(
        "rtsp://cam-1/live",
        Observation::Unreachable(Unreachable::Timeout),
        at(10),
    );
    front.observe("rtsp://cam-1/live", measured(0.5, Some(25.0)), at(25));
    front.history.feed(&front.monitor, at(25));

    let window = |down: u64, unmeasured: u64, incidents: u64| {
        serde_json::json!({
            "down_secs": down,
            "unmeasured_secs": unmeasured,
            "degraded_secs": 0,
            "paused_secs": 0,
            "incidents": incidents,
        })
    };
    let dock = window(0, 35, 1);
    let lobby = window(15, 0, 1);
    assert_eq!(
        front.call("GET", "/v1/history", "", at(40)),
        (
            200,
            serde_json::json!([
                {
                    "id": "rtp://239.1.1.1:5004",
                    "name": "dock",
                    "windows": {"24h": dock, "7d": dock, "30d": dock},
                    "last_incident": "2026-11-28T04:05:11Z",
                },
                {
                    "id": "rtsp://cam-1/live",
                    "name": "lobby",
                    "windows": {"24h": lobby, "7d": lobby, "30d": lobby},
                    "last_incident": "2026-11-28T04:05:16Z",
                },
            ])
        )
    );
}

#[test]
fn history_is_404_when_off_and_503_once_stopped() {
    let mut front = Front::cameras();
    assert_eq!(
        front.call("GET", "/v1/history", "", at(1)),
        (404, error("history is off"))
    );

    front.history = HistoryWriter::start(Target::File(None), at(0));
    assert_eq!(
        front.call("GET", "/v1/history", "", at(1)),
        (
            503,
            error("history is off: neither XDG_STATE_HOME nor HOME is set")
        )
    );
}

#[test]
fn status_shows_whether_history_records_and_how_each_webhook_fared() {
    let mut front = Front::cameras();
    assert_eq!(
        front.get("/v1/status"),
        serde_json::json!({
            "history": {"enabled": false, "error": null},
            "alerts": {"webhooks": []},
            "receive_buffer": null,
        })
    );

    front.history = HistoryWriter::start(Target::File(None), at(0));
    let mut failing = Delivery::new("http://127.0.0.1:5669".into());
    failing.record(Ok(()));
    failing.record(Err("connection refused".into()));
    failing.record(Err("it answered 500".into()));
    let mut recovered = Delivery::new("https://hooks.slack.com".into());
    recovered.record(Err("no answer within 5 s".into()));
    recovered.record(Ok(()));
    front.deliveries = vec![failing, recovered];
    assert_eq!(
        front.get("/v1/status"),
        serde_json::json!({
            "history": {
                "enabled": true,
                "error": "history is off: neither XDG_STATE_HOME nor HOME is set",
            },
            "alerts": {"webhooks": [
                {"host": "http://127.0.0.1:5669", "sent": 1, "failed": 2, "last_error": "it answered 500"},
                {"host": "https://hooks.slack.com", "sent": 1, "failed": 1, "last_error": null},
            ]},
            "receive_buffer": null,
        })
    );

    front.history = HistoryWriter::start(Target::Memory, at(0));
    assert_eq!(
        front.get("/v1/status")["history"],
        serde_json::json!({"enabled": true, "error": null})
    );
}

/// Linux grants what maek asks for, up to `net.core.rmem_max`.
#[cfg(target_os = "linux")]
#[test]
fn status_gives_the_receive_buffer_once_a_stream_listens_on_udp() {
    let limit: usize = std::fs::read_to_string("/proc/sys/net/core/rmem_max")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let port = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let tcp = StreamSpec::new("lobby", "rtsp://127.0.0.1:1/live");
    let mut front = Front::new([tcp.clone()]);
    let interval = Duration::from_secs(1);
    front.source = Source::live(&[tcp], interval, defaults(RtspTransport::Tcp, true)).unwrap();
    assert_eq!(front.get("/v1/status")["receive_buffer"], Value::Null);

    let body = format!(r#"{{"url": "rtp://127.0.0.1:{port}"}}"#);
    let (status, added) = front.call("POST", "/v1/streams", &body, at(1));
    assert_eq!(status, 201, "{added}");
    let asked = 4 * 1024 * 1024;
    let buffer = &front.get("/v1/status")["receive_buffer"];
    assert_eq!(buffer["asked"], asked);
    assert_eq!(buffer["granted"], asked.min(limit));
    assert_eq!(buffer["warning"].is_string(), limit < asked, "{buffer}");
}

#[test]
fn the_server_waits_for_the_history_without_holding_up_the_front_end() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let requests = start(Some(SocketAddr::from(([127, 0, 0, 1], port))), None).unwrap();
    let client = std::thread::spawn(move || http(port, "GET", "/v1/history", None));

    let mut front = Front::cameras().with_history();
    front.observe("rtsp://cam-1/live", measured(0.5, Some(25.0)), at(1));
    front.history.feed(&front.monitor, at(1));
    while !client.is_finished() {
        front.answer_one_tick(&requests, at(2));
    }
    let response = client.join().unwrap();
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    let body = response.split("\r\n\r\n").nth(1).unwrap();
    let body: Value = serde_json::from_str(body).unwrap();
    assert_eq!(body[0]["name"], "dock");
    assert_eq!(body[1]["name"], "lobby");
    assert_eq!(body[1]["windows"]["24h"]["incidents"], 0);
}
