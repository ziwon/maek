use maek_core::model::Sample;

use super::*;
use crate::testing::*;

const SECOND: Duration = Duration::from_secs(1);

const VIDEO_SDP: &str = "v=0\r\ns=live\r\nt=0 0\r\na=control:*\r\n\
                         m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:trackID=0\r\n";
/// Audio listed first, as some cameras list it.
const AUDIO_VIDEO_SDP: &str = "v=0\r\ns=main\r\nt=0 0\r\na=control:*\r\n\
                               m=audio 0 RTP/AVP 0\r\na=control:track2\r\n\
                               m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:track1\r\n";

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

/// Frames with their capture times, fed to a tap in time order.
#[derive(Default)]
struct Frames(Vec<(Duration, Vec<u8>)>);

impl Frames {
    fn at(&mut self, at: Duration, frame: Vec<u8>) {
        self.0.push((at, frame));
    }

    fn all(&mut self, at: Duration, frames: Vec<Vec<u8>>) {
        for frame in frames {
            self.at(at, frame);
        }
    }

    /// The frames of a session opened before `START`: DESCRIBE of `url`
    /// answered with `sdp`, a SETUP for each `(track URL, transport)`, and
    /// PLAY.
    fn session(&mut self, tcp: &mut Connection, url: &str, sdp: &str, setups: &[(&str, &str)]) {
        let mut at = START - ms(500);
        let mut next = || {
            at += ms(1);
            at
        };
        self.all(next(), tcp.handshake());
        let describe = request(&format!("DESCRIBE {url}"), 1, "Accept: application/sdp\r\n");
        self.at(next(), tcp.segment(Side::Client, &describe));
        let reply = response(1, "200 OK", "Content-Type: application/sdp\r\n", sdp);
        self.at(next(), tcp.segment(Side::Server, &reply));
        for (cseq, (track, transport)) in (2..).zip(setups) {
            let setup = request(
                &format!("SETUP {track}"),
                cseq,
                &format!("Transport: {transport}\r\n"),
            );
            self.at(next(), tcp.segment(Side::Client, &setup));
            let headers = format!("Session: 7\r\nTransport: {transport}\r\n");
            self.at(
                next(),
                tcp.segment(Side::Server, &response(cseq, "200 OK", &headers, "")),
            );
        }
        let play = request(&format!("PLAY {url}"), 9, "Session: 7\r\n");
        self.at(next(), tcp.segment(Side::Client, &play));
        let reply = response(9, "200 OK", "Session: 7\r\n", "");
        self.at(next(), tcp.segment(Side::Server, &reply));
    }

    /// Feeds every frame to `tap` and returns the windows it yielded.
    fn feed(mut self, tap: &mut Tap) -> Vec<Window> {
        self.0.sort_by_key(|(at, _)| *at);
        self.0
            .iter()
            .flat_map(|(at, frame)| tap.push(*at, frame))
            .collect()
    }
}

fn watching(urls: &[&str]) -> Tap {
    let mut tap = Tap::new(Link::Ethernet, SECOND);
    for url in urls {
        tap.watch(&StreamSpec::from_url(*url), &[]);
    }
    tap
}

/// What each window said of `url`, in order.
fn of(windows: &[Window], url: &str) -> Vec<Observation> {
    let id = StreamId::from_url(url);
    windows
        .iter()
        .flat_map(|window| &window.observations)
        .filter(|(stream, _)| *stream == id)
        .map(|(_, observation)| *observation)
        .collect()
}

fn samples(observations: &[Observation]) -> Vec<Sample> {
    observations
        .iter()
        .map(|observation| match observation {
            Observation::Measured(sample) => *sample,
            other => panic!("expected a measurement, got {other:?}"),
        })
        .collect()
}

/// `(packets received, packets lost, kbps, loss %, fps)`, rounded to
/// hundredths, with the jitter checked to be below 0.01 ms.
fn figures(sample: &Sample) -> (u64, u64, f64, f64, Option<f64>) {
    assert!(sample.jitter_ms < 0.01, "{sample:?}");
    let round = |value: f64| (value * 100.0).round() / 100.0;
    (
        sample.packets_received,
        sample.packets_lost,
        round(sample.bitrate_kbps),
        round(sample.loss_pct),
        sample.fps.map(round),
    )
}

const NOT_SEEN: Observation = Observation::Unmeasured(Unmeasured::NotSeen);
const NO_PACKETS: Observation = Observation::Unmeasured(Unmeasured::NoPackets);

#[test]
fn an_interleaved_session_shows_its_loss_bitrate_and_frame_rate() {
    let mut frames = Frames::default();
    let mut tcp = Connection::new("10.0.0.9:51000", "10.0.0.40:554");
    let transport = "RTP/AVP/TCP;unicast;interleaved=0-1";
    frames.session(
        &mut tcp,
        "rtsp://10.0.0.40/live",
        VIDEO_SDP,
        &[("rtsp://10.0.0.40/live/trackID=0", transport)],
    );
    // 200 packets of 1012 bytes a second, every 20th missing, and the last
    // of every 8 ending a frame. RTCP on channel 1 is not media.
    for sequence in 0..=400u16 {
        let at = START + ms(5) * u32::from(sequence);
        if sequence % 20 != 10 {
            let packet = rtp_with(
                0x40,
                sequence,
                u32::from(sequence) * 450,
                sequence % 8 == 7,
                1000,
            );
            frames.at(at, tcp.segment(Side::Server, &interleaved(0, &packet)));
        }
        if sequence % 100 == 50 {
            let mut report = vec![0x80, 200, 0, 6];
            report.resize(28, 0);
            frames.at(at, tcp.segment(Side::Server, &interleaved(1, &report)));
        }
    }

    let mut tap = watching(&["rtsp://10.0.0.40/live"]);
    let windows = frames.feed(&mut tap);
    let ends: Vec<_> = windows.iter().map(|window| window.end).collect();
    assert_eq!(ends, [START, START + SECOND, START + SECOND * 2]);
    // The capture began 500 ms into the first window, so it has no numbers.
    assert!(windows[0].observations.is_empty());
    let samples = samples(&of(&windows, "rtsp://10.0.0.40/live"));
    let expected = (190, 10, 190.0 * 1012.0 * 8.0 / 1000.0, 5.0, Some(25.0));
    assert_eq!(
        samples.iter().map(figures).collect::<Vec<_>>(),
        [expected; 2]
    );
}

#[test]
fn udp_media_is_measured_on_the_ports_the_video_setup_named() {
    let mut frames = Frames::default();
    let mut tcp = Connection::new("10.0.0.9:51002", "10.0.0.41:8554");
    frames.session(
        &mut tcp,
        "rtsp://10.0.0.41:8554/main",
        AUDIO_VIDEO_SDP,
        &[
            (
                "rtsp://10.0.0.41:8554/main/track2",
                "RTP/AVP;unicast;client_port=5002-5003;server_port=6972-6973",
            ),
            (
                "rtsp://10.0.0.41:8554/main/track1",
                "RTP/AVP;unicast;client_port=5000-5001;server_port=6970-6971",
            ),
        ],
    );
    let (camera, client) = (addr("10.0.0.41:6970"), addr("10.0.0.9:5000"));
    for sequence in 0..=200u16 {
        let at = START + ms(10) * u32::from(sequence);
        let video = rtp_with(
            0x41,
            sequence,
            u32::from(sequence) * 900,
            sequence % 4 == 3,
            500,
        );
        frames.at(at, udp_frame(camera, client, &video));
        let audio = rtp_with(0x42, sequence, u32::from(sequence) * 80, false, 160);
        frames.at(
            at,
            udp_frame(addr("10.0.0.41:6972"), addr("10.0.0.9:5002"), &audio),
        );
        // Another host sending to the same port is not the camera.
        frames.at(at, udp_frame(addr("10.0.0.99:6970"), client, &video));
    }

    let mut tap = watching(&["rtsp://10.0.0.41:8554/main"]);
    let windows = frames.feed(&mut tap);
    let samples = samples(&of(&windows, "rtsp://10.0.0.41:8554/main"));
    let expected = (100, 0, 100.0 * 512.0 * 8.0 / 1000.0, 0.0, Some(25.0));
    assert_eq!(
        samples.iter().map(figures).collect::<Vec<_>>(),
        [expected; 2]
    );
}

#[test]
fn rtp_to_a_group_is_measured_at_its_address_and_port() {
    let mut frames = Frames::default();
    let camera = addr("10.0.0.42:40000");
    for sequence in 0..=400u16 {
        let at = START + ms(5) * u32::from(sequence);
        let packet = rtp_with(0x42, sequence, u32::from(sequence) * 450, false, 1000);
        frames.at(at, udp_frame(camera, addr("239.1.1.2:5004"), &packet));
        frames.at(at, udp_frame(camera, addr("239.1.1.2:5006"), &packet));
    }

    let mut tap = watching(&["rtp://239.1.1.2:5004"]);
    let windows = frames.feed(&mut tap);
    let samples = samples(&of(&windows, "rtp://239.1.1.2:5004"));
    let expected = (200, 0, 200.0 * 1012.0 * 8.0 / 1000.0, 0.0, None);
    assert_eq!(
        samples.iter().map(figures).collect::<Vec<_>>(),
        [expected; 2]
    );
}

#[test]
fn a_session_joined_late_counts_from_the_window_after_it_names_its_url() {
    let mut frames = Frames::default();
    let mut tcp = Connection::new("10.0.0.9:51004", "10.0.0.43:554");
    for sequence in 0..=200u16 {
        let at = START + ms(20) * u32::from(sequence);
        let packet = rtp_with(
            0x43,
            sequence,
            u32::from(sequence) * 1800,
            sequence % 2 == 1,
            200,
        );
        frames.at(at, tcp.segment(Side::Server, &interleaved(0, &packet)));
        if sequence == 125 {
            let keepalive = request("GET_PARAMETER rtsp://10.0.0.43/live/", 40, "Session: 5\r\n");
            frames.at(at + ms(10), tcp.segment(Side::Client, &keepalive));
            let reply = response(40, "200 OK", "Session: 5\r\n", "");
            frames.at(at + ms(12), tcp.segment(Side::Server, &reply));
        }
    }

    let mut tap = watching(&["rtsp://10.0.0.43/live"]);
    let windows = frames.feed(&mut tap);
    let observations = of(&windows, "rtsp://10.0.0.43/live");
    assert_eq!(observations[..3], [NOT_SEEN; 3]);
    // No SDP was seen, so the marker bits are not counted as frames.
    let expected = (50, 0, 50.0 * 212.0 * 8.0 / 1000.0, 0.0, None);
    assert_eq!(
        samples(&observations[3..])
            .iter()
            .map(figures)
            .collect::<Vec<_>>(),
        [expected]
    );
}

#[test]
fn a_stream_that_stops_has_no_packets_and_one_never_seen_says_so() {
    let mut frames = Frames::default();
    let camera = addr("10.0.0.44:40000");
    for sequence in 0..300u16 {
        let at = START + ms(10) * u32::from(sequence);
        let packet = rtp_with(0x44, sequence, u32::from(sequence) * 900, false, 500);
        if sequence < 100 {
            frames.at(at, udp_frame(camera, addr("239.1.1.3:5004"), &packet));
        }
        frames.at(at, udp_frame(camera, addr("239.1.1.5:5004"), &packet));
    }
    frames.at(
        START + SECOND * 3,
        udp_frame(camera, addr("10.0.0.1:9"), b"tick"),
    );

    let mut tap = watching(&["rtp://239.1.1.3:5004", "rtp://239.1.1.4:5004"]);
    let windows = frames.feed(&mut tap);
    let stopped = of(&windows, "rtp://239.1.1.3:5004");
    assert!(
        matches!(stopped[0], Observation::Measured(_)),
        "{stopped:?}"
    );
    assert_eq!(stopped[1..], [NO_PACKETS; 2]);
    assert_eq!(of(&windows, "rtp://239.1.1.4:5004"), [NOT_SEEN; 3]);
}

#[test]
fn a_window_in_which_the_capture_dropped_packets_has_no_numbers() {
    let mut tap = watching(&["rtp://239.1.1.6:5004"]);
    let mut windows = Vec::new();
    for sequence in 0..=300u16 {
        let at = START + ms(10) * u32::from(sequence);
        let packet = rtp_with(0x46, sequence, u32::from(sequence) * 900, false, 500);
        let frame = udp_frame(addr("10.0.0.46:40000"), addr("239.1.1.6:5004"), &packet);
        windows.extend(tap.push(at, &frame));
        if sequence == 150 {
            tap.dropped();
        }
    }

    let observations = of(&windows, "rtp://239.1.1.6:5004");
    assert_eq!(
        observations[1],
        Observation::Unmeasured(Unmeasured::CaptureDropped)
    );
    // The windows either side count only their own packets.
    let measured = samples(&[observations[0], observations[2]]);
    let expected = (100, 0, 100.0 * 512.0 * 8.0 / 1000.0, 0.0, None);
    assert_eq!(
        measured.iter().map(figures).collect::<Vec<_>>(),
        [expected; 2]
    );
}

#[test]
fn an_rtsps_stream_is_encrypted_and_named_without_credentials() {
    let mut frames = Frames::default();
    let mut tcp = Connection::new("10.0.0.9:51008", "10.0.0.45:322");
    frames.all(START - ms(100), tcp.handshake());
    for index in 0..=200u32 {
        let record = [&[0x17, 0x03, 0x03, 0x01, 0x00][..], &[0x5a; 256]].concat();
        frames.at(START + ms(10) * index, tcp.segment(Side::Server, &record));
    }

    let mut tap = watching(&["rtsps://admin:secret@10.0.0.45/live"]);
    let windows = frames.feed(&mut tap);
    let encrypted = Observation::Unmeasured(Unmeasured::Encrypted);
    assert_eq!(of(&windows, "rtsps://10.0.0.45/live"), [encrypted; 2]);
    let ids: Vec<_> = windows
        .iter()
        .flat_map(|window| &window.observations)
        .map(|(id, _)| id.as_str())
        .collect();
    assert!(ids.iter().all(|id| !id.contains("secret")), "{ids:?}");
}

#[test]
fn streams_on_one_server_are_told_apart_by_path_and_matched_by_address() {
    let mut frames = Frames::default();
    let transport = "RTP/AVP/TCP;unicast;interleaved=0-1";
    let mut main = Connection::new("10.0.0.9:51010", "10.0.0.46:554");
    let mut sub = Connection::new("10.0.0.9:51012", "10.0.0.46:554");
    for (tcp, path) in [(&mut main, "main"), (&mut sub, "sub")] {
        let url = format!("rtsp://10.0.0.46/{path}");
        let track = format!("{url}/trackID=0");
        frames.session(tcp, &url, VIDEO_SDP, &[(&track, transport)]);
    }
    for sequence in 0..=200u16 {
        let at = START + ms(10) * u32::from(sequence);
        let packet = rtp_with(
            0x461,
            sequence,
            u32::from(sequence) * 900,
            sequence % 4 == 3,
            1000,
        );
        frames.at(at, main.segment(Side::Server, &interleaved(0, &packet)));
        if sequence % 2 == 0 {
            let sequence = sequence / 2;
            let packet = rtp_with(
                0x462,
                sequence,
                u32::from(sequence) * 1800,
                sequence % 2 == 1,
                300,
            );
            frames.at(at, sub.segment(Side::Server, &interleaved(0, &packet)));
        }
    }

    let mut tap = Tap::new(Link::Ethernet, SECOND);
    let main_url = "rtsp://admin:secret@10.0.0.46/main";
    for (url, resolved) in [
        (main_url, vec![]),
        ("rtsp://10.0.0.46:554/sub", vec![]),
        ("rtsp://cam.local/sub", vec![ip("10.0.0.46")]),
        ("rtsp://other.local/sub", vec![]),
    ] {
        tap.watch(&StreamSpec::from_url(url), &resolved);
    }
    let windows = frames.feed(&mut tap);
    let main = (100, 0, 100.0 * 1012.0 * 8.0 / 1000.0, 0.0, Some(25.0));
    let sub = (50, 0, 50.0 * 312.0 * 8.0 / 1000.0, 0.0, Some(25.0));
    for (url, expected) in [
        ("rtsp://10.0.0.46/main", main),
        ("rtsp://10.0.0.46:554/sub", sub),
        ("rtsp://cam.local/sub", sub),
    ] {
        let samples = samples(&of(&windows, url));
        assert_eq!(
            samples.iter().map(figures).collect::<Vec<_>>(),
            [expected; 2],
            "{url}"
        );
    }
    assert_eq!(of(&windows, "rtsp://other.local/sub"), [NOT_SEEN; 2]);
}

#[test]
fn a_new_session_for_the_url_takes_the_stream_over() {
    let mut frames = Frames::default();
    let transport = "RTP/AVP/TCP;unicast;interleaved=0-1";
    let url = "rtsp://10.0.0.47/live";
    let track = "rtsp://10.0.0.47/live/trackID=0";
    let mut first = Connection::new("10.0.0.9:51014", "10.0.0.47:554");
    frames.session(&mut first, url, VIDEO_SDP, &[(track, transport)]);
    let mut second = Connection::new("10.0.0.9:51016", "10.0.0.47:554");
    let mut reconnect = Frames::default();
    reconnect.session(&mut second, url, VIDEO_SDP, &[(track, transport)]);
    for (at, frame) in reconnect.0 {
        frames.at(at + SECOND * 2, frame);
    }
    for sequence in 0..=300u16 {
        let at = START + ms(10) * u32::from(sequence);
        let tcp = if sequence < 100 {
            &mut first
        } else {
            &mut second
        };
        let packet = rtp_with(0x47, sequence, u32::from(sequence) * 900, false, 500);
        if !(100..200).contains(&sequence) {
            frames.at(at, tcp.segment(Side::Server, &interleaved(0, &packet)));
        }
    }

    let mut tap = watching(&[url]);
    let observations = of(&frames.feed(&mut tap), url);
    assert!(
        matches!(observations[0], Observation::Measured(_)),
        "{observations:?}"
    );
    // The second session began before its first packet, so it starts afresh.
    assert_eq!(observations[1..], [NOT_SEEN, observations[2]]);
    let expected = (100, 0, 100.0 * 512.0 * 8.0 / 1000.0, 0.0, Some(0.0));
    assert_eq!(figures(&samples(&observations[2..])[0]), expected);
}

#[test]
fn a_finding_tap_watches_what_discovery_reports_from_the_next_window() {
    let mut frames = Frames::default();
    let mut tcp = Connection::new("10.0.0.9:51018", "10.0.0.48:554");
    let transport = "RTP/AVP/TCP;unicast;interleaved=0-1";
    frames.session(
        &mut tcp,
        "rtsp://10.0.0.48/live",
        VIDEO_SDP,
        &[("rtsp://10.0.0.48/live/trackID=0", transport)],
    );
    for sequence in 0..=300u16 {
        let at = START + ms(10) * u32::from(sequence);
        let packet = rtp_with(0x48, sequence, u32::from(sequence) * 900, false, 500);
        frames.at(at, tcp.segment(Side::Server, &interleaved(0, &packet)));
        let camera = addr("10.0.0.49:40000");
        frames.at(at, udp_frame(camera, addr("239.1.1.7:5004"), &packet));
        frames.at(at, udp_frame(camera, addr("10.0.0.9:5004"), &packet));
    }

    let mut tap = Tap::new(Link::Ethernet, SECOND).finding();
    let windows = frames.feed(&mut tap);
    let found: Vec<Vec<&str>> = windows
        .iter()
        .map(|window| window.found.iter().map(StreamId::as_str).collect())
        .collect();
    // The session's requests came before the first whole window, and the
    // group's flow is RTP once it has 20 packets. Unicast RTP is no stream.
    assert_eq!(
        found,
        [
            vec!["rtsp://10.0.0.48/live"],
            vec!["rtp://239.1.1.7:5004"],
            vec![],
            vec![]
        ]
    );
    let expected = (100, 0, 100.0 * 512.0 * 8.0 / 1000.0, 0.0, Some(0.0));
    let session = samples(&of(&windows, "rtsp://10.0.0.48/live"));
    assert_eq!(
        session.iter().map(figures).collect::<Vec<_>>(),
        [expected; 3]
    );
    let group = samples(&of(&windows, "rtp://239.1.1.7:5004"));
    assert_eq!(group.len(), 2);

    tap.unwatch(&StreamId::from_url("rtsp://10.0.0.48/live"));
    let later = tap.push(
        START + SECOND * 5,
        &udp_frame(addr("10.0.0.1:9"), addr("10.0.0.2:9"), b""),
    );
    assert!(
        later.iter().all(|window| window.found.is_empty()),
        "{later:?}"
    );
    assert!(of(&later, "rtsp://10.0.0.48/live").is_empty());
}

#[test]
fn a_stream_watched_partway_through_a_window_is_reported_from_the_next() {
    let mut tap = Tap::new(Link::Ethernet, SECOND);
    let group = "rtp://239.1.1.8:5004";
    let mut windows = Vec::new();
    for sequence in 0..=400u16 {
        let at = START + ms(10) * u32::from(sequence);
        if sequence == 150 {
            tap.watch(&StreamSpec::from_url(group), &[]);
        }
        if sequence == 350 {
            tap.unwatch(&StreamId::from_url(group));
        }
        let packet = rtp_with(0x49, sequence, u32::from(sequence) * 900, false, 500);
        let frame = udp_frame(addr("10.0.0.49:40000"), addr("239.1.1.8:5004"), &packet);
        windows.extend(tap.push(at, &frame));
    }

    let reported: Vec<Duration> = windows
        .iter()
        .filter(|window| !of(std::slice::from_ref(window), group).is_empty())
        .map(|window| window.end)
        .collect();
    assert_eq!(reported, [START + SECOND * 3]);
}

#[test]
fn quiet_capture_time_still_closes_windows() {
    let mut tap = watching(&["rtp://239.1.1.9:5004"]);
    assert!(tap.advance(START + ms(300)).is_empty());
    let windows = tap.advance(START + ms(3300));
    let ends: Vec<_> = windows.iter().map(|window| window.end).collect();
    assert_eq!(
        ends,
        [START + SECOND, START + SECOND * 2, START + SECOND * 3]
    );
    assert_eq!(of(&windows, "rtp://239.1.1.9:5004"), [NOT_SEEN; 2]);
}
