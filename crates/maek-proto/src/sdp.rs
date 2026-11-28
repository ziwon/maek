//! SDP (RFC 8866) as returned by DESCRIBE: one entry per media section with
//! its kind, payload type, codec, clock rate and control URL.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
    Application,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub kind: MediaKind,
    /// The first payload type on the `m=` line.
    pub payload_type: Option<u8>,
    /// Encoding name from `a=rtpmap`, e.g. `H264`.
    pub encoding: Option<String>,
    /// From `a=rtpmap`, or the RFC 3551 default for a static payload type.
    pub clock_rate: Option<u32>,
    /// Raw `a=control` value; see [`resolve_control`].
    pub control: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionDescription {
    /// Session-level `a=control`, the URL for aggregate PLAY and TEARDOWN.
    pub control: Option<String>,
    pub media: Vec<Media>,
}

impl SessionDescription {
    /// Parses leniently: lines it does not understand are skipped, because
    /// cameras routinely emit SDP that a strict parser would reject.
    pub fn parse(text: &str) -> Self {
        let mut description = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if let Some(media_line) = line.strip_prefix("m=") {
                description.media.push(parse_media_line(media_line));
            } else if let Some(attribute) = line.strip_prefix("a=") {
                let (name, value) = attribute.split_once(':').unwrap_or((attribute, ""));
                description.apply_attribute(name, value.trim());
            }
        }
        description
    }

    fn apply_attribute(&mut self, name: &str, value: &str) {
        match (name, self.media.last_mut()) {
            ("control", Some(media)) => media.control = Some(value.to_owned()),
            ("control", None) => self.control = Some(value.to_owned()),
            ("rtpmap", Some(media)) => {
                // a=rtpmap:<payload type> <encoding>/<clock rate>[/<channels>]
                let Some((payload_type, map)) = value.split_once(' ') else {
                    return;
                };
                if payload_type.parse().ok() != media.payload_type {
                    return;
                }
                let mut parts = map.trim().split('/');
                media.encoding = parts.next().map(str::to_owned);
                if let Some(rate) = parts.next().and_then(|rate| rate.parse().ok()) {
                    media.clock_rate = Some(rate);
                }
            }
            _ => {}
        }
    }
}

/// `m=<kind> <port> <protocol> <payload type> ...`, without the `m=`.
fn parse_media_line(line: &str) -> Media {
    let mut fields = line.split_whitespace();
    let kind = match fields.next() {
        Some("video") => MediaKind::Video,
        Some("audio") => MediaKind::Audio,
        Some("application") => MediaKind::Application,
        _ => MediaKind::Other,
    };
    let payload_type: Option<u8> = fields.nth(2).and_then(|format| format.parse().ok());
    Media {
        kind,
        payload_type,
        encoding: None,
        clock_rate: payload_type.and_then(static_clock_rate),
        control: None,
    }
}

/// Clock rates of the static payload types in RFC 3551 table 4 and 5.
pub fn static_clock_rate(payload_type: u8) -> Option<u32> {
    match payload_type {
        0 | 3..=5 | 7..=9 | 12 | 13 | 15 | 18 => Some(8_000),
        6 => Some(16_000),
        10 | 11 => Some(44_100),
        16 => Some(11_025),
        17 => Some(22_050),
        14 | 25 | 26 | 28 | 31..=34 => Some(90_000),
        _ => None,
    }
}

/// Turns an `a=control` value into the URL to use in a request.
///
/// `base` is the response's `Content-Base` header if present, otherwise
/// `Content-Location`, otherwise the DESCRIBE request URI (RFC 2326 §C.1.1).
/// Relative values are appended to it, which is what servers expect even when
/// the base carries a query string.
pub fn resolve_control(base: &str, control: &str) -> String {
    if control.is_empty() || control == "*" {
        base.to_owned()
    } else if control.contains("://") {
        control.to_owned()
    } else if base.ends_with('/') {
        format!("{base}{control}")
    } else {
        format!("{base}/{control}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAMERA_SDP: &str = "v=0\r\n\
        o=- 1700000000 1700000000 IN IP4 192.168.1.10\r\n\
        s=Media Presentation\r\n\
        c=IN IP4 0.0.0.0\r\n\
        t=0 0\r\n\
        a=control:rtsp://192.168.1.10/Streaming/Channels/101/\r\n\
        m=video 0 RTP/AVP 96\r\n\
        b=AS:5000\r\n\
        a=control:trackID=1\r\n\
        a=rtpmap:96 H264/90000\r\n\
        a=fmtp:96 profile-level-id=420029; packetization-mode=1\r\n\
        m=audio 0 RTP/AVP 0\r\n\
        a=control:trackID=2\r\n\
        m=application 0 RTP/AVP 107\r\n\
        a=control:trackID=3\r\n\
        a=rtpmap:107 vnd.onvif.metadata/90000\r\n";

    #[test]
    fn parses_a_camera_description() {
        let description = SessionDescription::parse(CAMERA_SDP);
        assert_eq!(
            description.control.as_deref(),
            Some("rtsp://192.168.1.10/Streaming/Channels/101/")
        );
        assert_eq!(
            description.media,
            [
                Media {
                    kind: MediaKind::Video,
                    payload_type: Some(96),
                    encoding: Some("H264".to_owned()),
                    clock_rate: Some(90_000),
                    control: Some("trackID=1".to_owned()),
                },
                Media {
                    kind: MediaKind::Audio,
                    payload_type: Some(0),
                    encoding: None,
                    clock_rate: Some(8_000),
                    control: Some("trackID=2".to_owned()),
                },
                Media {
                    kind: MediaKind::Application,
                    payload_type: Some(107),
                    encoding: Some("vnd.onvif.metadata".to_owned()),
                    clock_rate: Some(90_000),
                    control: Some("trackID=3".to_owned()),
                },
            ]
        );
    }

    #[test]
    fn rtpmap_overrides_the_static_clock_rate_and_keeps_channels_out() {
        let description = SessionDescription::parse(
            "m=audio 0 RTP/AVP 97 0\na=rtpmap:0 PCMU/8000\na=rtpmap:97 MPEG4-GENERIC/48000/2\n",
        );
        let audio = &description.media[0];
        assert_eq!(audio.payload_type, Some(97));
        assert_eq!(audio.encoding.as_deref(), Some("MPEG4-GENERIC"));
        assert_eq!(audio.clock_rate, Some(48_000));
    }

    #[test]
    fn dynamic_payload_type_without_rtpmap_has_no_clock_rate() {
        let description = SessionDescription::parse("m=video 0 RTP/AVP 96\n");
        assert_eq!(description.media[0].clock_rate, None);
    }

    #[test]
    fn tolerates_garbage() {
        let description = SessionDescription::parse("hello\nm=\na=rtpmap:x\na=control\n\n");
        assert_eq!(description.media.len(), 1);
        assert_eq!(description.media[0].kind, MediaKind::Other);
        assert_eq!(description.media[0].payload_type, None);
        assert_eq!(SessionDescription::parse(""), SessionDescription::default());
    }

    #[test]
    fn resolves_control_urls() {
        let base = "rtsp://cam/live";
        assert_eq!(resolve_control(base, "*"), base);
        assert_eq!(resolve_control(base, ""), base);
        assert_eq!(
            resolve_control(base, "trackID=1"),
            "rtsp://cam/live/trackID=1"
        );
        assert_eq!(
            resolve_control("rtsp://cam/live/", "trackID=1"),
            "rtsp://cam/live/trackID=1"
        );
        assert_eq!(
            resolve_control(base, "rtsp://other/track1"),
            "rtsp://other/track1"
        );
        assert_eq!(
            resolve_control("rtsp://cam/live?channel=1", "trackID=1"),
            "rtsp://cam/live?channel=1/trackID=1"
        );
    }
}
