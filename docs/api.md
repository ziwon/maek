# HTTP API

`--listen ADDR` serves a JSON API on that address, in the TUI and with `--headless`. Other programs can read each stream's health and the health changes, and add, remove, pause, and resume streams as the TUI's keys do. Without `--listen`, or `api_listen` in the config, maek opens no port.

```console
$ maek --headless --listen 127.0.0.1:7070 rtp://239.1.1.1:5004 &
$ curl -s 127.0.0.1:7070/v1/streams
[{"id":"rtp://239.1.1.1:5004","name":"rtp://239.1.1.1:5004","health":"healthy","since":"2026-11-28T05:52:42Z","paused":false,"latest":{"bitrate_kbps":1619.2,"loss_pct":0.0,"jitter_ms":0.098249,"fps":null}}]
$ curl -s -X POST 127.0.0.1:7070/v1/streams/rtp%3A%2F%2F239.1.1.1%3A5004/pause
```

## Requests

| Request | Answer |
|---|---|
| `GET /v1/streams` | `200`, one object per stream: `id`, `name`, `health`, `since`, `paused`, and `latest`, which is `{bitrate_kbps, loss_pct, jitter_ms, fps}`, or `{reason}`, or `null` when the stream is paused or `unknown` |
| `POST /v1/streams` with `{"url": "…", "name": "…", "transport": "udp", "tls_verify": false}`, all but `url` optional | `201 {"id": "…"}`. `409` when the stream is already monitored. `422` when the command line would refuse the URL, or the config its settings, such as a transport on `rtp://`. `400` when the body is not that object |
| `DELETE /v1/streams/{id}` | `204`, or `404` |
| `POST /v1/streams/{id}/pause` or `…/resume` | `200` with the stream. `404` for an unknown stream, `409` when it is already paused, or not paused |
| `GET /v1/events?limit=N` | `200`, the `N` newest health changes, newest first (100 by default, at most 1000): `stream`, `name`, `from`, `to`, `at`, `cause` |
| `GET /v1/history` | `200`, one object per stream in the history, as `maek history` lists them: `id`, `name`, `windows`, and `last_incident`. `windows` has `24h`, `7d` and `30d`, each `{down_secs, unmeasured_secs, degraded_secs, paused_secs, incidents}` in whole seconds. `404` when history is off, `503` with the reason when it stopped |
| `GET /v1/status` | `200`, `{"history": {"enabled", "error"}, "alerts": {"webhooks": [{"host", "sent", "failed", "last_error"}]}, "receive_buffer": {"asked", "granted", "warning"}}` |

- `{id}` is the stream's `id`, percent-encoded: `rtp://239.1.1.1:5004` is `rtp%3A%2F%2F239.1.1.1%3A5004`.
- `since`, `at` and `last_incident` are UTC RFC 3339, as in `--events`.
- `cause` is the measurement or reason, or `operator` for a pause or resume.
- An error answer is `{"error": "…"}`. A path the API does not have is `404`, and a method a path does not take is `405`.

Changes last until maek exits, as in the TUI. With `--headless --events`, each pause and resume prints as a health change.

## Status

`GET /v1/status` watches a service-mode maek for the trouble the TUI shows in red.

- `history.enabled` is false only with `--no-history` or `history = false`. `error` says why history stopped.
- Each webhook, in config order, is named by its scheme, host and port. `sent` and `failed` count its alerts since maek started. `last_error` is the newest failure's reason until a later alert to it is delivered.
- `receive_buffer` is `null` until a stream that listens on UDP starts. Then `asked` and `granted` are its receive buffer in bytes. `warning` is the line `--headless` prints, or `null` when the kernel granted all of it. See [Packets this host drops](performance.md#packets-this-host-drops).

```json
{"history":{"enabled":true,"error":null},"alerts":{"webhooks":[{"host":"http://127.0.0.1:9665","sent":1,"failed":2,"last_error":null}]},"receive_buffer":{"asked":4194304,"granted":212992,"warning":"the kernel granted 208 KB of the 4096 KB receive buffer maek asks for, so bursts may be dropped here; raise net.core.rmem_max to 4194304"}}
```

## Credentials and tokens

No answer contains a password. Streams are named by their URL without credentials, and the API never repeats the URL of a `POST`.

A loopback address needs no token. Any other address needs `api_token` in the config, or maek refuses to start. Once `api_token` is set, on any address, a request without `Authorization: Bearer <token>` gets `401`.

```toml
api_listen = "0.0.0.0:7070"   # --listen overrides it
api_token = "a-long-random-string"
```

Put both keys above the config's first `[table]`, as TOML requires of top-level keys.
