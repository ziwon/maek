//! RTSP authentication: `WWW-Authenticate` challenge parsing and Basic/Digest
//! `Authorization` header generation (RFC 7616, RFC 7617).

use std::fmt::Write as _;

use base64::Engine as _;
use md5::Digest as _;

use crate::url::Credentials;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Algorithm {
    Md5,
    Sha256,
}

impl Algorithm {
    fn hash(self, input: &str) -> String {
        match self {
            Self::Md5 => hex(&md5::Md5::digest(input)),
            Self::Sha256 => hex(&sha2::Sha256::digest(input)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestChallenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    pub algorithm: Algorithm,
    /// The server offered `qop=auth`.
    pub qop_auth: bool,
    /// The server rejected an old nonce, not the credentials.
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Challenge {
    Basic,
    Digest(DigestChallenge),
}

/// Client nonce for `qop=auth`. This crate has no randomness, so the caller
/// supplies the value and counts how often it has used the server nonce.
#[derive(Debug, Clone, Copy)]
pub struct ClientNonce<'a> {
    pub value: &'a str,
    pub count: u32,
}

impl Challenge {
    /// Parses one `WWW-Authenticate` header value. Returns `None` for schemes
    /// and digest algorithms this crate cannot answer.
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let (scheme, rest) = value.split_once([' ', '\t']).unwrap_or((value, ""));
        if scheme.eq_ignore_ascii_case("basic") {
            return Some(Self::Basic);
        }
        if !scheme.eq_ignore_ascii_case("digest") {
            return None;
        }

        let params = parse_params(rest);
        let get = |name: &str| {
            params
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        let algorithm = match get("algorithm") {
            None => Algorithm::Md5,
            Some(name) if name.eq_ignore_ascii_case("md5") => Algorithm::Md5,
            Some(name) if name.eq_ignore_ascii_case("sha-256") => Algorithm::Sha256,
            Some(_) => return None,
        };
        Some(Self::Digest(DigestChallenge {
            realm: get("realm")?.to_owned(),
            nonce: get("nonce")?.to_owned(),
            opaque: get("opaque").map(str::to_owned),
            algorithm,
            qop_auth: get("qop").is_some_and(|qop| {
                qop.split(',')
                    .any(|q| q.trim().eq_ignore_ascii_case("auth"))
            }),
            stale: get("stale").is_some_and(|stale| stale.eq_ignore_ascii_case("true")),
        }))
    }

    /// Picks the strongest usable challenge from every `WWW-Authenticate`
    /// header of a response.
    pub fn strongest<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        values
            .into_iter()
            .filter_map(Self::parse)
            .max_by_key(|challenge| match challenge {
                Self::Basic => 0,
                Self::Digest(digest) => 1 + digest.algorithm as u8,
            })
    }

    /// Builds the `Authorization` header value for one request.
    pub fn authorization(
        &self,
        credentials: &Credentials,
        method: &str,
        uri: &str,
        client_nonce: ClientNonce<'_>,
    ) -> String {
        match self {
            Self::Basic => {
                let pair = format!("{}:{}", credentials.username, credentials.password);
                let encoded = base64::engine::general_purpose::STANDARD.encode(pair);
                format!("Basic {encoded}")
            }
            Self::Digest(digest) => digest.authorization(credentials, method, uri, client_nonce),
        }
    }
}

impl DigestChallenge {
    fn authorization(
        &self,
        credentials: &Credentials,
        method: &str,
        uri: &str,
        client_nonce: ClientNonce<'_>,
    ) -> String {
        let hash = |input: String| self.algorithm.hash(&input);
        let Credentials { username, password } = credentials;
        let Self { realm, nonce, .. } = self;

        let ha1 = hash(format!("{username}:{realm}:{password}"));
        let ha2 = hash(format!("{method}:{uri}"));
        let count = format!("{:08x}", client_nonce.count);
        let cnonce = client_nonce.value;
        let response = if self.qop_auth {
            hash(format!("{ha1}:{nonce}:{count}:{cnonce}:auth:{ha2}"))
        } else {
            hash(format!("{ha1}:{nonce}:{ha2}"))
        };

        let mut header = format!(
            "Digest username={}, realm={}, nonce={}, uri={}, response=\"{response}\"",
            quote(username),
            quote(realm),
            quote(nonce),
            quote(uri),
        );
        if self.algorithm == Algorithm::Sha256 {
            header.push_str(", algorithm=SHA-256");
        }
        if let Some(opaque) = &self.opaque {
            let _ = write!(header, ", opaque={}", quote(opaque));
        }
        if self.qop_auth {
            let _ = write!(header, ", qop=auth, nc={count}, cnonce={}", quote(cnonce));
        }
        header
    }
}

/// Parses `key=value, key="quoted value"` lists. Keys come back lowercased.
fn parse_params(text: &str) -> Vec<(String, String)> {
    let mut params = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches([' ', '\t', ',']);
        let Some((key, after)) = rest.split_once('=') else {
            return params;
        };
        let after = after.trim_start();
        let value = if let Some(quoted) = after.strip_prefix('"') {
            let mut value = String::new();
            let mut consumed = quoted.len();
            let mut chars = quoted.char_indices();
            while let Some((index, c)) = chars.next() {
                match c {
                    '"' => {
                        consumed = index + 1;
                        break;
                    }
                    '\\' => value.extend(chars.next().map(|(_, escaped)| escaped)),
                    _ => value.push(c),
                }
            }
            rest = &quoted[consumed..];
            value
        } else {
            let end = after.find(',').unwrap_or(after.len());
            rest = &after[end..];
            after[..end].trim().to_owned()
        };
        params.push((key.trim().to_ascii_lowercase(), value));
    }
}

fn quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        if matches!(c, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials(username: &str, password: &str) -> Credentials {
        Credentials {
            username: username.to_owned(),
            password: password.to_owned(),
        }
    }

    fn digest(value: &str) -> DigestChallenge {
        match Challenge::parse(value) {
            Some(Challenge::Digest(digest)) => digest,
            other => panic!("expected a digest challenge, got {other:?}"),
        }
    }

    const UNUSED: ClientNonce<'static> = ClientNonce {
        value: "",
        count: 1,
    };

    #[test]
    fn parses_a_typical_camera_challenge() {
        let challenge = digest(r#"Digest realm="IP Camera(C1234)", nonce="abc123", stale="FALSE""#);
        assert_eq!(challenge.realm, "IP Camera(C1234)");
        assert_eq!(challenge.nonce, "abc123");
        assert_eq!(challenge.algorithm, Algorithm::Md5);
        assert!(!challenge.qop_auth);
        assert!(!challenge.stale);
    }

    #[test]
    fn parses_unquoted_and_escaped_parameters() {
        let challenge = digest(
            r#"Digest realm="a \"quoted\" realm",nonce="n,1", algorithm=SHA-256, qop="auth-int, auth", stale=true, opaque="xyz""#,
        );
        assert_eq!(challenge.realm, r#"a "quoted" realm"#);
        assert_eq!(challenge.nonce, "n,1");
        assert_eq!(challenge.algorithm, Algorithm::Sha256);
        assert!(challenge.qop_auth);
        assert!(challenge.stale);
        assert_eq!(challenge.opaque.as_deref(), Some("xyz"));
    }

    #[test]
    fn rejects_what_it_cannot_answer() {
        assert_eq!(Challenge::parse("Negotiate"), None);
        assert_eq!(
            Challenge::parse(r#"Digest realm="r", nonce="n", algorithm=MD5-sess"#),
            None
        );
        assert_eq!(Challenge::parse(r#"Digest realm="r""#), None);
    }

    #[test]
    fn strongest_prefers_sha256_then_md5_then_basic() {
        let headers = [
            r#"Basic realm="r""#,
            r#"Digest realm="r", nonce="md5""#,
            r#"Digest realm="r", nonce="sha", algorithm=SHA-256"#,
        ];
        let Some(Challenge::Digest(best)) = Challenge::strongest(headers) else {
            panic!("expected a digest challenge");
        };
        assert_eq!(best.nonce, "sha");
        assert_eq!(Challenge::strongest([headers[0]]), Some(Challenge::Basic));
        assert_eq!(Challenge::strongest([]), None);
    }

    #[test]
    fn basic_authorization() {
        // RFC 7617 §2
        let header = Challenge::Basic.authorization(
            &credentials("Aladdin", "open sesame"),
            "DESCRIBE",
            "rtsp://cam/s",
            UNUSED,
        );
        assert_eq!(header, "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==");
    }

    #[test]
    fn digest_md5_with_qop_matches_rfc_2617() {
        let challenge = Challenge::parse(
            r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#,
        )
        .unwrap();
        let header = challenge.authorization(
            &credentials("Mufasa", "Circle Of Life"),
            "GET",
            "/dir/index.html",
            ClientNonce {
                value: "0a4f113b",
                count: 1,
            },
        );
        assert_eq!(
            header,
            concat!(
                r#"Digest username="Mufasa", realm="testrealm@host.com", "#,
                r#"nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", uri="/dir/index.html", "#,
                r#"response="6629fae49393a05397450978507c4ef1", "#,
                r#"opaque="5ccc069c403ebaf9f0171e9517f40e41", "#,
                r#"qop=auth, nc=00000001, cnonce="0a4f113b""#,
            )
        );
    }

    #[test]
    fn digest_sha256_matches_rfc_7616() {
        let challenge = Challenge::parse(
            r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm=SHA-256, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#,
        )
        .unwrap();
        let header = challenge.authorization(
            &credentials("Mufasa", "Circle of Life"),
            "GET",
            "/dir/index.html",
            ClientNonce {
                value: "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
                count: 1,
            },
        );
        assert!(
            header.contains(
                r#"response="753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1""#
            ),
            "{header}"
        );
        assert!(header.contains("algorithm=SHA-256"), "{header}");
    }

    #[test]
    fn digest_without_qop_omits_client_nonce() {
        let challenge = Challenge::parse(r#"Digest realm="cam", nonce="abc""#).unwrap();
        let header = challenge.authorization(
            &credentials("admin", "pw"),
            "DESCRIBE",
            "rtsp://cam/s",
            UNUSED,
        );
        // md5("admin:cam:pw") = HA1, md5("DESCRIBE:rtsp://cam/s") = HA2,
        // response = md5(HA1:abc:HA2); cross-checked with md5sum.
        assert_eq!(
            header,
            concat!(
                r#"Digest username="admin", realm="cam", nonce="abc", "#,
                r#"uri="rtsp://cam/s", response="f8fedd0330306cbb1ee27c5bee14572a""#,
            )
        );
    }
}
