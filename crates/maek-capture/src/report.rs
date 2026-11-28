//! Findings written as maek config, TOML that `maek -c` reads.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use crate::discovery::{Carrier, Findings, Group, MulticastStream, Rate, RtpFlow, RtspStream};

/// Where the frames came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Interface(String),
    File(PathBuf),
}

impl Source {
    /// The interface name or file path, fit for one comment line.
    pub fn label(&self) -> String {
        let text = match self {
            Self::Interface(name) => name.clone(),
            Self::File(path) => path.display().to_string(),
        };
        text.chars()
            .map(|c| if c.is_control() { '\u{fffd}' } else { c })
            .collect()
    }
}

/// The findings as a config file: one `[[streams]]` for each RTSP URL and
/// each multicast group and port, and comments for what maek cannot listen
/// to from here. `duration` is how long `source` was read.
pub fn render(source: &Source, duration: Duration, findings: &Findings) -> String {
    let label = source.label();
    let (frames, seconds) = (findings.frames, duration.as_secs_f64());
    let mut out = match source {
        Source::File(_) => {
            format!(
                "# maek sense: read {frames} packets, {seconds:.1} s of traffic, from {label}\n"
            )
        }
        Source::Interface(_) => {
            format!("# maek sense: captured {frames} packets in {seconds:.1} s on {label}\n")
        }
    };
    if findings.is_empty() {
        let _ = writeln!(out, "# no streams found in {label}");
        return out;
    }

    for stream in &findings.rtsp {
        entry(&mut out, &describe_rtsp(stream), &stream.url);
    }
    for stream in &findings.multicast {
        entry(
            &mut out,
            &describe_multicast(stream),
            &format!("rtp://{}", stream.address),
        );
    }
    if !findings.unicast.is_empty() || !findings.silent_groups.is_empty() {
        out.push('\n');
    }
    for flow in &findings.unicast {
        let _ = writeln!(out, "# {}", describe_unicast(flow));
    }
    for group in &findings.silent_groups {
        let _ = writeln!(out, "# {}", describe_silent(group));
    }
    out
}

fn entry(out: &mut String, comment: &str, url: &str) {
    let _ = write!(
        out,
        "\n# {comment}\n[[streams]]\nurl = {}\n",
        toml_string(url)
    );
}

fn describe_rtsp(stream: &RtspStream) -> String {
    let mut parts = vec![format!(
        "from {} to {}",
        stream.server,
        and_list(&stream.clients)
    )];
    if stream.auth_required {
        parts.push("auth required".into());
    }
    match stream.carrier {
        Some(Carrier::Tcp) => parts.push("RTP over TCP".into()),
        Some(Carrier::Udp) => parts.push("RTP over UDP".into()),
        None => {}
    }
    if let Some(tracks) = stream.tracks {
        let plural = if tracks == 1 { "" } else { "s" };
        parts.push(format!("{tracks} track{plural}"));
    }
    if let Some(rate) = stream.media {
        parts.push(format!("~{:.0} kbps", rate.kbps));
    }
    parts.join(", ")
}

fn describe_multicast(stream: &MulticastStream) -> String {
    let mut parts = vec![format!(
        "from {} to group {}",
        and_list(&stream.sources),
        stream.address.ip()
    )];
    if !stream.members.is_empty() {
        parts.push(format!("joined by {}", and_list(&stream.members)));
    }
    parts.extend(stream.rate.map(rates));
    parts.join(", ")
}

fn describe_unicast(flow: &RtpFlow) -> String {
    let mut parts = vec![format!(
        "unicast RTP from {} to {}",
        flow.source, flow.destination
    )];
    parts.extend(flow.rate.map(rates));
    format!(
        "{}; only {} can listen to it",
        parts.join(", "),
        flow.destination.ip()
    )
}

fn describe_silent(group: &Group) -> String {
    let joined = if group.members.is_empty() {
        "was joined".to_owned()
    } else {
        format!("joined by {}", and_list(&group.members))
    };
    format!(
        "group {} {joined}, but no RTP to it was seen",
        group.address
    )
}

fn rates(rate: Rate) -> String {
    format!(
        "~{:.0} kbps, {:.0} packets/s",
        rate.kbps, rate.packets_per_sec
    )
}

fn and_list<T: std::fmt::Display>(items: impl IntoIterator<Item = T>) -> String {
    items
        .into_iter()
        .map(|item| item.to_string())
        .collect::<Vec<_>>()
        .join(" and ")
}

/// A TOML basic string.
fn toml_string(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::net::{IpAddr, SocketAddr};

    use super::*;

    fn address(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn empty() -> Findings {
        Findings {
            frames: 42,
            span: Duration::from_millis(2500),
            rtsp: Vec::new(),
            multicast: Vec::new(),
            unicast: Vec::new(),
            silent_groups: Vec::new(),
        }
    }

    #[test]
    fn writes_a_stream_entry_per_url_and_comments_for_the_rest() {
        let rate = Rate {
            packets_per_sec: 200.0,
            kbps: 1619.2,
        };
        let findings = Findings {
            rtsp: vec![RtspStream {
                url: "rtsp://10.0.0.20:8554/live".into(),
                server: address("10.0.0.20:8554"),
                clients: BTreeSet::from([ip("10.0.0.9")]),
                auth_required: true,
                carrier: Some(Carrier::Tcp),
                tracks: Some(1),
                media: Some(rate),
            }],
            multicast: vec![MulticastStream {
                address: address("[ff3e::1]:5004"),
                sources: BTreeSet::from([address("[fd00::31]:40000")]),
                members: BTreeSet::new(),
                rate: Some(rate),
            }],
            unicast: vec![RtpFlow {
                source: address("10.0.0.7:40000"),
                destination: address("10.0.0.9:5004"),
                rate: None,
            }],
            silent_groups: vec![Group {
                address: "239.1.1.9".parse().unwrap(),
                members: BTreeSet::from([ip("10.0.0.9"), ip("10.0.0.10")]),
            }],
            ..empty()
        };
        assert_eq!(
            render(&Source::File("lobby.pcap".into()), findings.span, &findings),
            "# maek sense: read 42 packets, 2.5 s of traffic, from lobby.pcap\n\
             \n\
             # from 10.0.0.20:8554 to 10.0.0.9, auth required, RTP over TCP, 1 track, ~1619 kbps\n\
             [[streams]]\n\
             url = \"rtsp://10.0.0.20:8554/live\"\n\
             \n\
             # from [fd00::31]:40000 to group ff3e::1, ~1619 kbps, 200 packets/s\n\
             [[streams]]\n\
             url = \"rtp://[ff3e::1]:5004\"\n\
             \n\
             # unicast RTP from 10.0.0.7:40000 to 10.0.0.9:5004; only 10.0.0.9 can listen to it\n\
             # group 239.1.1.9 joined by 10.0.0.9 and 10.0.0.10, but no RTP to it was seen\n"
        );
    }

    #[test]
    fn says_so_when_nothing_was_found() {
        assert_eq!(
            render(
                &Source::Interface("eth0".into()),
                Duration::from_secs(30),
                &empty()
            ),
            "# maek sense: captured 42 packets in 30.0 s on eth0\n# no streams found in eth0\n"
        );
    }

    #[test]
    fn untrusted_text_cannot_break_out_of_its_line_or_string() {
        let findings = Findings {
            rtsp: vec![RtspStream {
                url: "rtsp://cam/a\"b\\c".into(),
                server: address("10.0.0.20:554"),
                clients: BTreeSet::from([ip("10.0.0.9")]),
                auth_required: false,
                carrier: None,
                tracks: None,
                media: None,
            }],
            ..empty()
        };
        let text = render(&Source::File("a\nb.pcap".into()), Duration::ZERO, &findings);
        assert_eq!(
            text,
            "# maek sense: read 42 packets, 0.0 s of traffic, from a\u{fffd}b.pcap\n\
             \n\
             # from 10.0.0.20:554 to 10.0.0.9\n\
             [[streams]]\n\
             url = \"rtsp://cam/a\\\"b\\\\c\"\n"
        );
    }
}
