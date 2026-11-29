# Streams

maek measures RTSP sessions and RTP it receives. This page lists the URLs it takes, how it decides a stream's health, and every reason it gives when it measured nothing.

## URL forms

| URL | What maek does |
|---|---|
| `rtsp://[user:password@]host[:port]/path` | Measures the first video track, or the first track when there is no video, over interleaved TCP (default) or unicast UDP |
| `rtsps://[user:password@]host[:port]/path` | The same over TLS, with RTP interleaved inside it. See [RTSP over TLS](#rtsp-over-tls) |
| `rtp://group:port` | Joins the multicast group and measures the RTP it receives |
| `rtp://local-address:port` | Listens on that local address, such as `rtp://0.0.0.0:5004` |

`maek --demo` simulates streams instead. `--capture IFACE` and `--capture-file FILE` measure them in captured packets, without connecting. See [Captured traffic](capture.md).

A stream is known by its URL without credentials, such as `rtsp://10.0.0.5/live` for `rtsp://admin:secret@10.0.0.5/live`. maek shows, logs and stores only that form.

## Measurements

In each interval, maek measures a stream's bitrate, packet loss and jitter from the RTP packets it receives, and its frame rate (fps) for a video track. An `rtp://` stream has no SDP to give a frame rate, so it has none.

## Health

Each observation gives a stream one health:

| Health | Symbol | Meaning |
|---|---|---|
| `unknown` | `?` | No observation yet, or the stream was resumed and has not been observed since |
| `healthy` | `●` | Measured, and within every threshold |
| `degraded` | `▲` | Measured, with loss above `loss_degraded_pct` or jitter above `jitter_degraded_ms` |
| `unmeasured` | `◌` | The server answers or the address is open, but maek measured no media. The reason says why |
| `down` | `✖` | Measured, with loss above `loss_down_pct` or bitrate below `min_bitrate_kbps`, or not reachable at all. The reason says why |
| `paused` | `⏸` | You paused the stream. maek does not collect it |

maek applies the down limits first. A measurement with loss above `loss_down_pct`, or bitrate below `min_bitrate_kbps`, is down even when its jitter is also high. [Thresholds](configuration.md#thresholds) gives the defaults.

## Reasons

When maek measures nothing in an interval, it gives the reason in place of the numbers: in the TUI's INFO column and Selected stream panel, in headless lines, in the Events view, in alerts and in the API.

| Reason | Health | Meaning |
|---|---|---|
| `credentials required` | unmeasured | The server answered 401, and the URL has no `user:password@`, or the server offers neither Basic nor Digest authentication |
| `credentials rejected` | unmeasured | The server answered 401 again to the credentials in the URL |
| `no media track` | unmeasured | The server's SDP lists no media |
| `setup refused` | unmeasured | The server refused SETUP or PLAY. Over UDP, a camera that refuses UDP reads this |
| `no packets` | unmeasured | No RTP arrived in the interval |
| `receiver dropped packets` | unmeasured | The kernel dropped packets at maek's socket in the interval. See [Packets this host drops](performance.md#packets-this-host-drops) |
| `not seen on the wire` | unmeasured | A capture has not shown the stream's media yet. See [How packets match streams](capture.md#how-packets-match-streams) |
| `capture dropped packets` | unmeasured | libpcap dropped packets in the interval, so maek cannot tell the network's loss from the capture's |
| `encrypted` | unmeasured | An `rtsps://` stream in a capture, which cannot see inside TLS |
| `bad URL` | down | maek cannot use the URL, such as a host name that is not valid for TLS |
| `connection failed` | down | The TCP connection could not be made, or the server closed it |
| `cannot listen on address` | down | maek cannot listen on the `rtp://` address, or on a UDP port pair for an RTSP session |
| `timed out` | down | The server did not accept the connection, or answer a request, within 5 s |
| `not an RTSP server` | down | The server answered with something that is not RTSP |
| `server answered <status>` | down | The server answered DESCRIBE with an error status, such as `server answered 404` |
| `TLS handshake failed` | down | The server does not speak TLS, or shares no TLS version with maek. A server that never answers the handshake reads this after 5 s |
| `certificate not trusted` | down | The server's certificate has an unknown issuer, has expired, or names another host |

## Retries

When a stream fails, maek reports the reason and tries again after 2 s, then after 4, 8 and 16 s, and then every 30 s. A session that ran for more than 30 s before it failed starts again from 2 s. A failing stream therefore prints its reason once per retry, not once per interval.

An RTSP session that plays but stays silent reads `no packets` in each interval. After 10 s of silence, or 3 intervals when that is longer, maek closes the session and retries it as above.

## RTSP over TCP or UDP

By default maek asks an RTSP camera to send RTP over the RTSP connection (TCP). TCP resends what the network loses, so the loss column shows only the gaps the camera made itself. Over UDP, the loss column also shows what the network lost on the way, which is what a viewer sees.

- `transport = "udp"` or `"tcp"` in a `[[streams]]` entry sets one stream.
- `--rtsp-transport udp` sets every `rtsp://` stream that does not name its own: URLs on the command line, config streams without `transport`, and streams you add while maek runs.
- `"transport": "udp"` in a `POST /v1/streams` body sets that one stream.

Over UDP, maek takes RTP only from the camera's address. A camera that refuses UDP reads `unmeasured setup refused`, and maek does not fall back to TCP. The camera must be able to send UDP to maek's address, so UDP does not work through NAT, or through a firewall that blocks it. An `rtp://` stream that names a transport is an error.

maek keeps an RTSP session alive with an `OPTIONS` request every half of the session timeout the server gives, or every 30 s when it gives none.

## RTSP over TLS

An `rtsps://` stream runs the same session as `rtsp://` inside TLS, on port 322 unless the URL names another, with RTP interleaved on the TLS connection. UDP would need SRTP, which maek does not speak. So `transport = "udp"` on an `rtsps://` stream is an error, and `--rtsp-transport udp` leaves it on TCP.

maek checks the server's certificate against the certificates the operating system trusts, and against the host in the URL. A private CA works once it is installed in the OS. When `SSL_CERT_FILE` or `SSL_CERT_DIR` is set, maek trusts those certificates instead.

- A certificate maek does not trust reads `down certificate not trusted`.
- A server that does not speak TLS reads `down TLS handshake failed`, after 5 s if it never answers.
- maek never falls back to plain RTSP.

Most cameras ship a self-signed certificate. To accept any certificate a stream's server presents, use one of these:

- `tls_verify = false` in its `[[streams]]` entry.
- `--tls-insecure` for URLs on the command line and streams you add while maek runs. Config streams keep verifying unless they set `tls_verify`.
- `"tls_verify": false` in a `POST /v1/streams` body.

```toml
[[streams]]
name = "gate"
url = "rtsps://admin:secret@10.0.0.7/live"
tls_verify = false          # rtsps:// only
```

Such a stream shows `TLS unverified` in the TUI's INFO column and on its Detail line, and `--headless` warns about each one when it starts:

```console
$ maek --headless --tls-insecure rtsps://127.0.0.1:16511/live
warning: rtsps://127.0.0.1:16511/live: TLS unverified; maek accepts any certificate this server presents
rtsps://127.0.0.1:16511/live healthy bitrate=1619kbps loss=0.00% jitter=0.1ms fps=26.0
```

`tls_verify` on a stream that is not `rtsps://` is an error.

## RTP

An `rtp://` URL names an IP address and a port, never a host name.

- A multicast group, such as `rtp://239.1.1.1:5004`, makes maek join the group and measure the RTP sent to it.
- Any other address, such as `rtp://0.0.0.0:5004` or `rtp://192.0.2.9:5004`, makes maek listen on that local address and port.

maek receives an `rtp://` stream on a UDP socket of its own, as it does an RTSP stream over UDP. [Packets this host drops](performance.md#packets-this-host-drops) explains how maek tells the kernel's drops from the stream's loss.
