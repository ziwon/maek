//! The TOML config file: streams, interval, health thresholds and alerts.

use std::env;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use maek_core::alert::AlertRules;
use maek_core::health::{Health, Thresholds};
use maek_core::model::{RtspTransport, StreamSpec};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};

use crate::api::Token;
use crate::notify::{Alerting, Webhook};

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Seconds between observations of a stream.
    pub interval: Option<f64>,
    #[serde(default)]
    thresholds: ThresholdOverrides,
    #[serde(default)]
    streams: Vec<StreamEntry>,
    /// Where to serve the HTTP API.
    pub api_listen: Option<SocketAddr>,
    pub api_token: Option<Token>,
    /// Whether to record health changes in the history file. On unless
    /// `false`.
    pub history: Option<bool>,
    /// Where the history file is.
    pub history_path: Option<PathBuf>,
    #[serde(default, deserialize_with = "alerting")]
    pub alerts: Option<Alerting>,
}

/// Every field is optional so a config only names what it changes.
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThresholdOverrides {
    loss_degraded_pct: Option<f64>,
    loss_down_pct: Option<f64>,
    jitter_degraded_ms: Option<f64>,
    min_bitrate_kbps: Option<f64>,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamEntry {
    name: Option<String>,
    url: String,
    #[serde(default, deserialize_with = "transport")]
    transport: Option<RtspTransport>,
    tls_verify: Option<bool>,
}

/// maek-core has no serde, so its `FromStr` reads the value.
fn transport<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<RtspTransport>, D::Error> {
    String::deserialize(deserializer)?
        .parse()
        .map(Some)
        .map_err(serde::de::Error::custom)
}

/// `[alerts]` as written. A key left out keeps its [`AlertRules`] default.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AlertsTable {
    notify: Option<Vec<Problem>>,
    recovery: Option<bool>,
    cooldown_secs: Option<u64>,
    #[serde(default)]
    webhooks: Vec<Webhook>,
}

/// The states `notify` can name.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Problem {
    Degraded,
    Unmeasured,
    Down,
}

/// Reads `[alerts]`, which must name somewhere to send them and something
/// to send.
fn alerting<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Alerting>, D::Error> {
    let table = AlertsTable::deserialize(deserializer)?;
    if table.webhooks.is_empty() {
        return Err(D::Error::custom(
            "[alerts] needs at least one [[alerts.webhooks]]",
        ));
    }
    let defaults = AlertRules::default();
    let notify = match table.notify {
        None => defaults.notify,
        Some(states) if states.is_empty() => {
            return Err(D::Error::custom(
                "notify must name at least one of `degraded`, `unmeasured`, `down`",
            ));
        }
        Some(states) => states
            .into_iter()
            .map(|state| match state {
                Problem::Degraded => Health::Degraded,
                Problem::Unmeasured => Health::Unmeasured,
                Problem::Down => Health::Down,
            })
            .collect(),
    };
    Ok(Some(Alerting {
        rules: AlertRules {
            notify,
            recovery: table.recovery.unwrap_or(defaults.recovery),
            cooldown: table
                .cooldown_secs
                .map_or(defaults.cooldown, Duration::from_secs),
        },
        webhooks: table.webhooks,
    }))
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read config file {}", path.display()))?;
        // toml's own Display quotes the failing line, and serde's message
        // can quote a value, so either could show a camera password.
        toml::from_str(&text).map_err(|error| {
            let place = error.span().map(|span| {
                let before = &text[..span.start];
                let line = before.matches('\n').count() + 1;
                let line_start = before.rfind('\n').map_or(0, |i| i + 1);
                let column = before[line_start..].chars().count() + 1;
                format!("line {line}, column {column}: ")
            });
            anyhow!(
                "invalid config file {}: {}{}",
                path.display(),
                place.unwrap_or_default(),
                elide_values(error.message())
            )
        })
    }

    pub fn thresholds(&self) -> Thresholds {
        let defaults = Thresholds::default();
        let overrides = &self.thresholds;
        Thresholds {
            loss_degraded_pct: overrides
                .loss_degraded_pct
                .unwrap_or(defaults.loss_degraded_pct),
            loss_down_pct: overrides.loss_down_pct.unwrap_or(defaults.loss_down_pct),
            jitter_degraded_ms: overrides
                .jitter_degraded_ms
                .unwrap_or(defaults.jitter_degraded_ms),
            min_bitrate_kbps: overrides
                .min_bitrate_kbps
                .unwrap_or(defaults.min_bitrate_kbps),
        }
    }

    /// The listed streams. One without `transport` gets `rtsp_transport`,
    /// and an `rtsps://` one without `tls_verify` verifies its server.
    pub fn streams(&self, rtsp_transport: RtspTransport) -> Result<Vec<StreamSpec>> {
        let defaults = crate::Defaults {
            transport: rtsp_transport,
            tls_verify: true,
        };
        self.streams
            .iter()
            .map(|entry| {
                crate::stream_spec(
                    &entry.url,
                    entry.name.as_deref(),
                    entry.transport,
                    entry.tls_verify,
                    defaults,
                )
            })
            .collect()
    }
}

/// Replaces what is inside each double-quoted span of `message` with `…`.
/// serde double-quotes the user's string values, escaping any `"` in them
/// as `\"`, while keys and expected tokens sit in backticks and stay.
fn elide_values(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut chars = message.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '`' => {
                for c in chars.by_ref() {
                    out.push(c);
                    if c == '`' {
                        break;
                    }
                }
            }
            '"' => {
                out.push('…');
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            chars.next();
                        }
                        '"' => {
                            out.push('"');
                            break;
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// `$XDG_CONFIG_HOME/maek/config.toml`, falling back to `~/.config`.
pub fn default_path() -> Option<PathBuf> {
    let config_home = env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".config")))?;
    Some(config_home.join("maek").join("config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notify::{Format, WebhookUrl};

    fn parse(text: &str) -> Config {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn full_config() {
        let config = parse(
            r#"
            interval = 2.5

            [thresholds]
            loss_degraded_pct = 0.5
            min_bitrate_kbps = 100

            [[streams]]
            name = "lobby"
            url = "rtsp://admin:pw@10.0.0.5/live"
            transport = "udp"

            [[streams]]
            url = "rtsp://viewer:pw@10.0.0.6:8554/main"
            "#,
        );
        assert_eq!(config.interval, Some(2.5));

        let defaults = Thresholds::default();
        assert_eq!(
            config.thresholds(),
            Thresholds {
                loss_degraded_pct: 0.5,
                min_bitrate_kbps: 100.0,
                ..defaults
            }
        );

        let streams = config.streams(RtspTransport::Tcp).unwrap();
        let names: Vec<_> = streams.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["lobby", "rtsp://10.0.0.6:8554/main"]);
        assert_eq!(streams[0].url, "rtsp://admin:pw@10.0.0.5/live");
        assert_eq!(streams[0].id.as_str(), "rtsp://10.0.0.5/live");
        let transports: Vec<_> = streams.iter().map(|s| s.transport).collect();
        assert_eq!(transports, [RtspTransport::Udp, RtspTransport::Tcp]);
    }

    #[test]
    fn empty_config_means_defaults() {
        let config = parse("");
        assert_eq!(config, Config::default());
        assert_eq!(config.thresholds(), Thresholds::default());
        assert!(config.streams(RtspTransport::Tcp).unwrap().is_empty());
    }

    #[test]
    fn a_stream_without_a_transport_gets_the_default() {
        let config = parse(
            "[[streams]]\nurl = \"rtsp://cam/a\"\ntransport = \"tcp\"\n\
             [[streams]]\nurl = \"rtsp://cam/b\"",
        );
        let transports: Vec<_> = config
            .streams(RtspTransport::Udp)
            .unwrap()
            .iter()
            .map(|s| s.transport)
            .collect();
        assert_eq!(transports, [RtspTransport::Tcp, RtspTransport::Udp]);
    }

    #[test]
    fn a_transport_is_tcp_or_udp_and_only_for_rtsp() {
        let shown = load_error(
            "transport",
            "[[streams]]\nurl = \"rtsp://cam/live\"\ntransport = \"quic\"\n",
        );
        assert_eq!(
            shown,
            "line 3, column 13: RTSP transport must be tcp or udp"
        );

        let config = parse("[[streams]]\nurl = \"rtp://239.1.1.1:5004\"\ntransport = \"udp\"");
        let error = config.streams(RtspTransport::Tcp).unwrap_err();
        assert_eq!(
            error.to_string(),
            "rtp://239.1.1.1:5004: only rtsp:// streams take a transport"
        );
    }

    #[test]
    fn an_rtsps_stream_verifies_its_server_unless_it_says_not_to() {
        let config = parse(
            "[[streams]]\nurl = \"rtsps://cam/a\"\n\
             [[streams]]\nurl = \"rtsps://cam/b\"\ntls_verify = false\n\
             [[streams]]\nurl = \"rtsps://cam/c\"\ntransport = \"tcp\"",
        );
        let streams = config.streams(RtspTransport::Udp).unwrap();
        let settings: Vec<_> = streams
            .iter()
            .map(|s| (s.transport, s.tls_verify))
            .collect();
        assert_eq!(
            settings,
            [
                (RtspTransport::Tcp, true),
                (RtspTransport::Tcp, false),
                (RtspTransport::Tcp, true),
            ]
        );
    }

    #[test]
    fn tls_settings_that_cannot_apply_are_errors() {
        for (text, expected) in [
            (
                "[[streams]]\nurl = \"rtsps://admin:secret@cam/live\"\ntransport = \"udp\"",
                "rtsps://cam/live: rtsps:// streams carry media inside TLS; UDP transport would need SRTP",
            ),
            (
                "[[streams]]\nurl = \"rtsp://admin:secret@cam/live\"\ntls_verify = false",
                "rtsp://cam/live: only rtsps:// streams take tls_verify",
            ),
            (
                "[[streams]]\nurl = \"rtp://239.1.1.1:5004\"\ntls_verify = true",
                "rtp://239.1.1.1:5004: only rtsps:// streams take tls_verify",
            ),
        ] {
            let error = parse(text).streams(RtspTransport::Tcp).unwrap_err();
            assert_eq!(error.to_string(), expected);
        }

        let shown = load_error(
            "tls-verify",
            "[[streams]]\nurl = \"rtsps://cam/live\"\ntls_verify = \"no\"\n",
        );
        assert_eq!(
            shown,
            "line 3, column 14: invalid type: string \"…\", expected a boolean"
        );
    }

    #[test]
    fn misspelled_keys_are_errors() {
        for text in [
            "intervall = 1",
            "[thresholds]\nloss_warn = 2",
            "[[streams]]\nurl = \"rtsp://cam/s\"\nnmae = \"x\"",
        ] {
            let error = toml::from_str::<Config>(text).unwrap_err().to_string();
            assert!(error.contains("unknown field"), "{error}");
        }
    }

    #[test]
    fn stream_needs_a_url() {
        let error = toml::from_str::<Config>("[[streams]]\nname = \"x\"").unwrap_err();
        assert!(error.to_string().contains("missing field `url`"), "{error}");
    }

    #[test]
    fn api_keys_parse_and_the_token_is_checked() {
        let config = parse("api_listen = \"127.0.0.1:7070\"\napi_token = \"s3cr3t\"");
        assert_eq!(
            config.api_listen,
            Some(SocketAddr::from(([127, 0, 0, 1], 7070)))
        );
        assert_eq!(config.api_token, Token::try_from("s3cr3t".to_owned()).ok());
        assert!(!format!("{config:?}").contains("s3cr3t"));

        for (text, expected) in [
            ("api_listen = \"localhost\"", "invalid socket address"),
            ("api_token = \"\"", "api_token must be printable ASCII"),
            (
                "api_token = \"two words\"",
                "api_token must be printable ASCII",
            ),
        ] {
            let error = toml::from_str::<Config>(text).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn history_keys_parse() {
        let config = parse("history = false\nhistory_path = \"/var/lib/maek/history.sqlite3\"");
        assert_eq!(config.history, Some(false));
        assert_eq!(
            config.history_path,
            Some(PathBuf::from("/var/lib/maek/history.sqlite3"))
        );
    }

    /// Loads `text` from a file and returns what `main` would print after
    /// `invalid config file PATH: `.
    fn load_error(name: &str, text: &str) -> String {
        let path = env::temp_dir().join(format!("maek-{name}-{}.toml", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let error = Config::load(&path).unwrap_err();
        std::fs::remove_file(&path).unwrap();

        let shown = format!("{error:?}");
        let prefix = format!("invalid config file {}: ", path.display());
        shown.strip_prefix(&prefix).unwrap_or(&shown).to_owned()
    }

    #[test]
    fn syntax_errors_do_not_quote_the_line() {
        let shown = load_error(
            "syntax",
            "[[streams]]\nurl = \"rtsp://admin:secret@cam/live\" junk\n",
        );
        assert_eq!(
            shown,
            "line 2, column 38: unexpected key or value, expected newline, `#`"
        );

        // A quote inside backticks is toml's text, not a value.
        let shown = load_error("unclosed", "[[streams]]\nurl = \"rtsp://cam/live");
        assert_eq!(
            shown,
            "line 2, column 23: invalid basic string, expected `\"`"
        );
    }

    #[test]
    fn type_errors_hide_the_value() {
        let cases = [
            (
                "interval",
                "interval = \"rtsp://admin:secret@cam/live\"\n",
                "line 1, column 12: invalid type: string \"…\", expected f64",
            ),
            (
                "streams",
                "streams = \"rtsp://admin:secret@cam/live\"\n",
                "line 1, column 11: invalid type: string \"…\", expected a sequence",
            ),
            (
                "no-scheme",
                "interval = \"admin:secret@cam\"\n",
                "line 1, column 12: invalid type: string \"…\", expected f64",
            ),
            (
                "escaped-quote",
                "interval = \"admin:se\\\"cret@cam\"\n",
                "line 1, column 12: invalid type: string \"…\", expected f64",
            ),
            (
                "space",
                "interval = \"admin:se cret@cam\"\n",
                "line 1, column 12: invalid type: string \"…\", expected f64",
            ),
        ];
        let shown: Vec<_> = cases
            .iter()
            .map(|(name, text, _)| load_error(name, text))
            .collect();
        let expected: Vec<_> = cases.iter().map(|(.., expected)| *expected).collect();
        assert_eq!(shown, expected);
    }

    fn webhook(url: &str, format: Format) -> Webhook {
        Webhook {
            url: WebhookUrl::try_from(url.to_owned()).unwrap(),
            format,
        }
    }

    #[test]
    fn alerts_parse_with_defaults_for_what_is_left_out() {
        assert_eq!(parse("").alerts, None);

        let config = parse(
            r#"
            [alerts]
            notify = ["degraded", "down"]
            recovery = false
            cooldown_secs = 0

            [[alerts.webhooks]]
            url = "https://hooks.slack.com/services/T0/B0/secret"
            format = "slack"

            [[alerts.webhooks]]
            url = "http://127.0.0.1:9000/hook"
            "#,
        );
        assert_eq!(
            config.alerts,
            Some(Alerting {
                rules: AlertRules {
                    notify: [Health::Degraded, Health::Down].into(),
                    recovery: false,
                    cooldown: Duration::ZERO,
                },
                webhooks: vec![
                    webhook(
                        "https://hooks.slack.com/services/T0/B0/secret",
                        Format::Slack
                    ),
                    webhook("http://127.0.0.1:9000/hook", Format::Json),
                ],
            })
        );
        assert!(!format!("{config:?}").contains("secret"));

        let config = parse("[[alerts.webhooks]]\nurl = \"https://example.com/hook\"");
        assert_eq!(
            config.alerts.map(|alerts| alerts.rules),
            Some(AlertRules::default())
        );
    }

    #[test]
    fn alert_errors_never_show_a_webhook_url_past_its_host() {
        let cases = [
            (
                "plain-http",
                "[[alerts.webhooks]]\nurl = \"http://10.0.0.9:8080/hook/secret\"\n",
                "line 2, column 7: webhook http://10.0.0.9:8080: use https://, or http:// to a loopback address",
            ),
            (
                "not-a-url",
                "[[alerts.webhooks]]\nurl = \"hooks.slack.com/services/secret\"\n",
                "line 2, column 7: a webhook url must be a whole http:// or https:// URL",
            ),
            (
                "swapped",
                "[[alerts.webhooks]]\nurl = \"slack\"\nformat = \"https://hooks.slack.com/services/secret\"\n",
                "line 3, column 10: a webhook's format must be `json` or `slack`",
            ),
            (
                "bad-format",
                "[[alerts.webhooks]]\nurl = \"https://hooks.slack.com/services/secret\"\nformat = \"teams\"\n",
                "line 3, column 10: a webhook's format must be `json` or `slack`",
            ),
            (
                "unknown-key",
                "[[alerts.webhooks]]\nurl = \"https://hooks.slack.com/services/secret\"\nmethod = \"POST\"\n",
                "line 3, column 1: unknown field `method`, expected `url` or `format`",
            ),
            (
                "no-webhooks",
                "[alerts]\ncooldown_secs = 60\n",
                "line 1, column 1: [alerts] needs at least one [[alerts.webhooks]]",
            ),
            (
                "empty-notify",
                "[alerts]\nnotify = []\n[[alerts.webhooks]]\nurl = \"https://example.com/secret\"\n",
                "line 1, column 1: notify must name at least one of `degraded`, `unmeasured`, `down`",
            ),
            (
                "healthy",
                "[alerts]\nnotify = [\"healthy\"]\n[[alerts.webhooks]]\nurl = \"https://example.com/secret\"\n",
                "line 2, column 11: unknown variant `healthy`, expected one of `degraded`, `unmeasured`, `down`",
            ),
        ];
        let shown: Vec<_> = cases
            .iter()
            .map(|(name, text, _)| load_error(name, text))
            .collect();
        let expected: Vec<_> = cases.iter().map(|(.., expected)| *expected).collect();
        assert_eq!(shown, expected);
    }

    #[test]
    fn missing_file_is_named_in_the_error() {
        let error = Config::load(Path::new("/nonexistent/maek.toml")).unwrap_err();
        assert!(
            error.to_string().contains("/nonexistent/maek.toml"),
            "{error}"
        );
    }
}
