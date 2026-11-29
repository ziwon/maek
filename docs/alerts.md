# Alerts

maek can tell a webhook when a stream goes wrong, and again when it is healthy.

## Configuration

Add `[alerts]` to the config with at least one webhook:

```toml
[alerts]                            # all optional; these are the defaults
notify = ["unmeasured", "down"]     # any of degraded, unmeasured, down
recovery = true                     # say when the stream is healthy again
cooldown_secs = 300

[[alerts.webhooks]]
url = "https://hooks.slack.com/services/…"
format = "slack"                    # or "json", the default
```

| Key | Default | Meaning |
|---|---|---|
| `notify` | `["unmeasured", "down"]` | The states that send a problem alert. At least one of `degraded`, `unmeasured` and `down` |
| `recovery` | `true` | Send a recovery alert when the stream is healthy again |
| `cooldown_secs` | `300` | How long a stream waits before it sends the same or a milder problem again |
| `[[alerts.webhooks]]` `url` | none, required | Where to POST each alert. See [Webhook URLs](#webhook-urls) |
| `[[alerts.webhooks]]` `format` | `"json"` | `"json"` or `"slack"` |

## When a stream alerts

- A stream alerts when it enters a `notify` state, its first verdict at startup included. A first `healthy` is silent.
- After a problem alert, the same stream alerts again within `cooldown_secs` only for a worse state (degraded, then unmeasured, then down).
- A stream that recovers and fails again within the cooldown sends that problem when the cooldown ends, if it is still failing. So a flapping stream sends one problem and one recovery per cooldown.
- A recovery alert follows only a problem alert, and is never delayed.
- Pausing a stream sends nothing and ends its alerts. It sends no recovery, and after a resume its next problem alerts as a new one.
- `--demo` and `--capture-file` send no alerts, since their streams are not live.

## The json format

A `json` webhook receives one object per alert. `kind` is `problem` or `recovery`, and `detail` is the measurement or reason, as in `--events`:

```json
{"stream":"rtsp://10.0.0.5/live","name":"lobby","kind":"problem","from":"healthy","to":"down","at":"2026-11-28T04:05:06Z","detail":"connection failed"}
```

## The slack format

A `slack` webhook receives `{"text": "🔴 lobby is down (connection failed) since 04:05:06 UTC"}`, and later `{"text": "🟢 lobby recovered after 3m"}`.

A problem's mark is its health's colour in the TUI: 🟡 for degraded, 🟣 for unmeasured and 🔴 for down.

## Delivery

maek POSTs each alert with a 5 s timeout, and tries twice more, 1 s and 2 s later.

- Each webhook has its own queue, so a dead one delays no other.
- Only a 2xx answer counts, and maek follows no redirect.
- With `--headless`, an alert that still fails prints one line on stderr, such as `alert to https://hooks.slack.com failed after 3 attempts: it answered 404`.
- The TUI shows the newest failure in red until an alert to that webhook is delivered. See [Notices](tui.md#notices).
- `GET /v1/status` counts each webhook's deliveries and failures. See [Status](api.md#status).

When maek stops, it still sends the alerts it has queued. It starts no attempt more than 5 s after stopping, so a dead webhook holds it up for at most 10 s. Each alert it could not deliver prints on stderr.

## Webhook URLs

A webhook URL must be `https://`, or `http://` to a loopback address such as `127.0.0.1`. With `http://`, the host must be a loopback IP address, so `http://localhost` is refused.

Slack and similar services keep the secret in the path, so maek never prints more of a webhook URL than its scheme, host and port. Alerts name streams by their URL without credentials.
