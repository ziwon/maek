//! Stream URL parsing (`rtsp://`, `rtsps://`, `rtp://`).
//!
//! This is the only URL parser in the workspace. It splits credentials from
//! the request URI so that nothing downstream can log or serialize a password
//! by accident.

use std::fmt;
use std::ops::Range;

use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Rtsp,
    Rtsps,
    Rtp,
}

impl Scheme {
    fn parse(text: &str) -> Option<Self> {
        [Self::Rtsp, Self::Rtsps, Self::Rtp]
            .into_iter()
            .find(|scheme| text.eq_ignore_ascii_case(scheme.as_str()))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rtsp => "rtsp",
            Self::Rtsps => "rtsps",
            Self::Rtp => "rtp",
        }
    }

    fn default_port(self) -> Option<u16> {
        match self {
            Self::Rtsp => Some(554),
            Self::Rtsps => Some(322),
            Self::Rtp => None,
        }
    }
}

/// Username and password taken from a URL. `Debug` hides the password.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// The messages deliberately omit the URL, which may contain a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum UrlError {
    #[error("URL must start with rtsp://, rtsps:// or rtp://")]
    UnsupportedScheme,
    #[error("URL has no host")]
    MissingHost,
    #[error("rtp:// URL needs an explicit port")]
    MissingPort,
    #[error("URL port is not a number between 0 and 65535")]
    InvalidPort,
    #[error("URL contains whitespace or a control character")]
    InvalidCharacter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamUrl {
    pub scheme: Scheme,
    /// Host name or address, without IPv6 brackets.
    pub host: String,
    pub port: u16,
    pub credentials: Option<Credentials>,
    request_uri: String,
    /// Where the path begins in `request_uri`.
    path_start: usize,
}

impl StreamUrl {
    pub fn parse(url: &str) -> Result<Self, UrlError> {
        if url.bytes().any(|b| b <= b' ' || b == 0x7f) {
            return Err(UrlError::InvalidCharacter);
        }
        let parts = Parts::split(url).ok_or(UrlError::UnsupportedScheme)?;
        let scheme = Scheme::parse(parts.scheme).ok_or(UrlError::UnsupportedScheme)?;
        let (host, port) = split_host_port(parts.host_port)?;
        if host.is_empty() {
            return Err(UrlError::MissingHost);
        }
        let port = match port {
            Some(port) => port,
            None => scheme.default_port().ok_or(UrlError::MissingPort)?,
        };
        let credentials = parts.user_info.filter(|info| !info.is_empty()).map(|info| {
            let (username, password) = info.split_once(':').unwrap_or((info, ""));
            Credentials {
                username: percent_decode(username),
                password: percent_decode(password),
            }
        });

        let authority = format!("{}://{}", scheme.as_str(), parts.host_port);
        Ok(Self {
            scheme,
            host: host.to_owned(),
            port,
            credentials,
            path_start: authority.len(),
            request_uri: authority + parts.rest,
        })
    }

    /// The URL as it goes on the wire in an RTSP request line: the host and
    /// path exactly as written, without credentials.
    pub fn request_uri(&self) -> &str {
        &self.request_uri
    }

    /// The path, with any query, as written after the host and port.
    pub fn path(&self) -> &str {
        &self.request_uri[self.path_start..]
    }
}

/// Removes `user:password@` from a URL, so the result is safe to show, log or
/// store. A well-formed URL keeps everything else exactly as written.
///
/// Malformed text never keeps its userinfo either. When the authority before
/// the first `/`, `?` or `#` does not read as `host[:port]` or
/// `[ipv6][:port]` and an `@` follows, as when a password holds an unescaped
/// `/`, everything up to the last `@` is userinfo. Text without a valid
/// `scheme://` has everything up to and including its last `@` replaced by
/// `***@`. Text with no `@` is returned unchanged.
pub fn redact(url: &str) -> String {
    match Parts::split(url) {
        Some(parts) => format!("{}://{}{}", parts.scheme, parts.host_port, parts.rest),
        None => match url.rsplit_once('@') {
            Some((_, after)) => format!("***@{after}"),
            None => url.to_owned(),
        },
    }
}

/// Where in `url` the userinfo is that [`redact`] hides, up to but not
/// including the `@` that ends it.
pub fn user_info(url: &str) -> Option<Range<usize>> {
    match Parts::split(url) {
        Some(parts) => parts.user_info.map(|info| {
            let start = parts.scheme.len() + "://".len();
            start..start + info.len()
        }),
        None => url.rfind('@').map(|at| 0..at),
    }
}

struct Parts<'a> {
    scheme: &'a str,
    user_info: Option<&'a str>,
    host_port: &'a str,
    /// Path, query and fragment.
    rest: &'a str,
}

impl<'a> Parts<'a> {
    fn split(url: &'a str) -> Option<Self> {
        let (scheme, after) = url.split_once("://")?;
        if !is_scheme(scheme) {
            return None;
        }
        let (authority, rest) = split_authority(after);
        let (user_info, host_port) = match authority.rsplit_once('@') {
            Some((user_info, host_port)) => (Some(user_info), host_port),
            None => (None, authority),
        };
        let parts = Self {
            scheme,
            user_info,
            host_port,
            rest,
        };
        if is_host_port(host_port) {
            return Some(parts);
        }
        Some(match after.rsplit_once('@') {
            Some((user_info, after)) => {
                let (host_port, rest) = split_authority(after);
                Self {
                    user_info: Some(user_info),
                    host_port,
                    rest,
                    ..parts
                }
            }
            None => parts,
        })
    }
}

/// Splits what follows `://` into the authority and the path, query and
/// fragment.
fn split_authority(after: &str) -> (&str, &str) {
    after.split_at(after.find(['/', '?', '#']).unwrap_or(after.len()))
}

/// Whether `text` is a URL scheme: a letter, then letters, digits, `+`, `-`
/// or `.`.
fn is_scheme(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// Whether `text` reads as `host[:port]` or `[ipv6][:port]`, where the host
/// may be empty and the port is digits.
fn is_host_port(text: &str) -> bool {
    let port = match text.strip_prefix('[') {
        Some(bracketed) => bracketed.split_once(']').map(|(_, port)| port),
        None => Some(text.find(':').map_or("", |colon| &text[colon..])),
    };
    port.is_some_and(|port| {
        port.is_empty()
            || port
                .strip_prefix(':')
                .is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn split_host_port(host_port: &str) -> Result<(&str, Option<u16>), UrlError> {
    let (host, port) = if let Some(bracketed) = host_port.strip_prefix('[') {
        let (host, after) = bracketed.split_once(']').ok_or(UrlError::MissingHost)?;
        match after.strip_prefix(':') {
            Some(port) => (host, Some(port)),
            None if after.is_empty() => (host, None),
            None => return Err(UrlError::InvalidPort),
        }
    } else {
        match host_port.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_port, None),
        }
    };
    let port = port
        .map(|port| port.parse().map_err(|_| UrlError::InvalidPort))
        .transpose()?;
    Ok((host, port))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                i += 3;
            }
            None => {
                decoded.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtsp_url_with_credentials() {
        let url = StreamUrl::parse("rtsp://admin:s3cret@192.168.1.10:8554/live/main?ch=1").unwrap();
        assert_eq!(url.scheme, Scheme::Rtsp);
        assert_eq!(url.host, "192.168.1.10");
        assert_eq!(url.port, 8554);
        assert_eq!(url.request_uri(), "rtsp://192.168.1.10:8554/live/main?ch=1");
        let credentials = url.credentials.unwrap();
        assert_eq!(credentials.username, "admin");
        assert_eq!(credentials.password, "s3cret");
    }

    #[test]
    fn default_ports() {
        assert_eq!(StreamUrl::parse("rtsp://cam.local/s").unwrap().port, 554);
        assert_eq!(StreamUrl::parse("RTSPS://cam.local/s").unwrap().port, 322);
    }

    #[test]
    fn request_uri_keeps_the_port_as_written() {
        let url = StreamUrl::parse("rtsp://cam.local/s").unwrap();
        assert_eq!(url.request_uri(), "rtsp://cam.local/s");
    }

    #[test]
    fn path_is_what_follows_the_host_and_port() {
        for (url, path) in [
            (
                "rtsp://admin:s3cret@192.168.1.10:8554/live/main?ch=1",
                "/live/main?ch=1",
            ),
            ("rtsp://[fe80::1]/s/", "/s/"),
            ("rtsp://cam.local", ""),
            ("rtp://239.1.1.1:5004", ""),
        ] {
            assert_eq!(StreamUrl::parse(url).unwrap().path(), path, "{url}");
        }
    }

    #[test]
    fn password_may_contain_at_sign_and_escapes() {
        let url = StreamUrl::parse("rtsp://user:p@ss%2Fword%21@cam.local/s").unwrap();
        assert_eq!(url.host, "cam.local");
        assert_eq!(url.credentials.unwrap().password, "p@ss/word!");
    }

    #[test]
    fn at_sign_in_path_is_not_credentials() {
        let url = StreamUrl::parse("rtsp://cam.local/user@home").unwrap();
        assert_eq!(url.host, "cam.local");
        assert_eq!(url.credentials, None);
    }

    #[test]
    fn ipv6_host() {
        let url = StreamUrl::parse("rtsp://[fe80::1]:8554/s").unwrap();
        assert_eq!(url.host, "fe80::1");
        assert_eq!(url.port, 8554);
        assert_eq!(StreamUrl::parse("rtsp://[::1]/s").unwrap().port, 554);
    }

    #[test]
    fn rtp_url_needs_a_port() {
        let url = StreamUrl::parse("rtp://239.1.1.1:5004").unwrap();
        assert_eq!((url.host.as_str(), url.port), ("239.1.1.1", 5004));
        assert_eq!(
            StreamUrl::parse("rtp://239.1.1.1"),
            Err(UrlError::MissingPort)
        );
    }

    #[test]
    fn empty_user_info_means_no_credentials() {
        let url = StreamUrl::parse("rtp://@239.1.1.1:5004").unwrap();
        assert_eq!(url.credentials, None);
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(
            StreamUrl::parse("http://cam.local/"),
            Err(UrlError::UnsupportedScheme)
        );
        assert_eq!(
            StreamUrl::parse("cam.local"),
            Err(UrlError::UnsupportedScheme)
        );
        assert_eq!(StreamUrl::parse("rtsp:///s"), Err(UrlError::MissingHost));
        assert_eq!(
            StreamUrl::parse("rtsp://cam.local:99999/s"),
            Err(UrlError::InvalidPort)
        );
        assert_eq!(
            StreamUrl::parse("rtsp://cam.local/a b"),
            Err(UrlError::InvalidCharacter)
        );
        assert_eq!(
            StreamUrl::parse("rtsp://cam.local/s\r\nX: y"),
            Err(UrlError::InvalidCharacter)
        );
    }

    #[test]
    fn debug_output_hides_the_password() {
        let url = StreamUrl::parse("rtsp://admin:s3cret@cam.local/s").unwrap();
        assert!(!format!("{url:?}").contains("s3cret"));
    }

    #[test]
    fn redact_removes_credentials_only() {
        assert_eq!(
            redact("rtsp://admin:p@ss@10.0.0.5:554/live"),
            "rtsp://10.0.0.5:554/live"
        );
        assert_eq!(redact("rtp://239.1.1.1:5004"), "rtp://239.1.1.1:5004");
        assert_eq!(redact("not a url"), "not a url");
    }

    #[test]
    fn redact_keeps_well_formed_urls() {
        for url in [
            "rtsp://cam.local/user@home",
            "rtsp://cam.local:8554/user@home?from=a@b#c@d",
            "rtsp://[::1]:554/a",
            "rtsp://[fe80::1]/a@b",
            "rtp://239.1.1.1:5004",
            "rtsp:///s",
        ] {
            assert_eq!(redact(url), url);
        }
        assert_eq!(redact("rtsp://@cam/s"), "rtsp://cam/s");
        assert_eq!(redact("rtsp://admin:secret@/live"), "rtsp:///live");
    }

    #[test]
    fn redact_drops_a_password_that_ends_the_authority_early() {
        for (url, redacted) in [
            ("rtsp://admin:pa/ss@cam/live", "rtsp://cam/live"),
            ("rtsp://admin:pa?ss@cam:8554/live", "rtsp://cam:8554/live"),
            ("rtsp://admin:pa#ss@[::1]/live", "rtsp://[::1]/live"),
            ("rtsp://admin:p@s:s/w@rd@cam", "rtsp://cam"),
            ("rtsp://admin:a://b@cam/live", "rtsp://cam/live"),
        ] {
            assert_eq!(redact(url), redacted, "{url}");
        }
    }

    #[test]
    fn redact_hides_user_info_in_text_without_a_scheme() {
        for (text, redacted) in [
            ("admin:secret@cam/live", "***@cam/live"),
            ("rtsp:/admin:secret@cam/live", "***@cam/live"),
            ("admin:secret@cam/a://b", "***@cam/a://b"),
            ("admin:se://cret@cam/live", "***@cam/live"),
        ] {
            assert_eq!(redact(text), redacted, "{text}");
        }
        assert_eq!(redact("not a url"), "not a url");
        assert_eq!(redact("cam/live"), "cam/live");
    }

    #[test]
    fn password_with_an_unescaped_slash_reaches_the_camera() {
        let url = StreamUrl::parse("rtsp://admin:pa/ss@cam/live").unwrap();
        assert_eq!((url.host.as_str(), url.port), ("cam", 554));
        assert_eq!(url.request_uri(), "rtsp://cam/live");
        let credentials = url.credentials.unwrap();
        assert_eq!(credentials.username, "admin");
        assert_eq!(credentials.password, "pa/ss");
    }
}
