# Captured traffic

maek can read captured network traffic in two ways. `maek sense` lists the streams in it as a config. `--capture` and `--capture-file` measure the streams in it instead of connecting to them.

## Builds with capture

Both need a build made with `--features capture`, which needs libpcap (`libpcap-dev` on Debian and Ubuntu). Other builds say so and exit 1.

```console
$ cargo build --release -p maek --features capture
```

Capturing on an interface needs root, or `CAP_NET_RAW` and `CAP_NET_ADMIN` on the binary. Without them, maek exits 1 with `cannot capture on <iface>: permission denied (run as root, or grant CAP_NET_RAW and CAP_NET_ADMIN to the maek binary)`. To see traffic between cameras and recorders, capture on a switch's mirror port.

## Finding streams with maek sense

`maek sense` reads captured network traffic and prints a config listing the streams in it, ready for `-c`:

```console
$ tcpdump -i eth0 -w lobby.pcap        # or any pcap or pcapng file
$ maek sense --read lobby.pcap > streams.toml
$ maek -c streams.toml
```

`--read FILE` reads the whole file, and `--interface IFACE` captures for 30 s. `--seconds N` changes either.

```toml
# maek sense: read 2496 packets, 3.0 s of traffic, from lobby.pcap

# from 10.0.0.20:554 to 10.0.0.9, auth required, RTP over TCP, 1 track, ~1619 kbps
[[streams]]
url = "rtsp://10.0.0.20/live"

# from 10.0.0.31:40000 to group 239.1.1.1, joined by 10.0.0.9, ~1619 kbps, 200 packets/s
[[streams]]
url = "rtp://239.1.1.1:5004"

# unicast RTP from 10.0.0.7:40000 to 10.0.0.9:5004, ~138 kbps, 100 packets/s; only 10.0.0.9 can listen to it
```

## What maek sense reports

- maek finds an RTSP session by the requests a client sends, on any port, not by port number. Each URL a client requested gets one `[[streams]]`.
- The comment above it gives the server and clients, `auth required` when the server answered 401, how SETUP carried RTP, the tracks in the SDP, and the bitrate.
- URLs never include credentials, so add `user:password@` where auth is required.
- A UDP flow is RTP when every packet but its RTCP parses as RTP version 2 with one SSRC, there are at least 20, and their sequence numbers mostly advance by one.
- RTP sent to a multicast group gets one `[[streams]]` per group and port, with the hosts whose IGMPv2 or IGMPv3 reports joined it. A group joined with no RTP seen is a comment.
- RTP to a unicast address that no RTSP session set up is a comment, because only the host it goes to can listen to it.

Nothing found prints `# no streams found in <file or interface>` and exits 0.

## Measuring captured traffic

Each stream maek measures over the network costs its camera one more session, and many cameras allow only two or three. On a switch's mirror port, or on the recorder itself, the streams are already on the wire. There maek can measure the packets it captures instead. That adds no load, and it measures the stream the recorder receives, with its real loss.

```console
$ maek -c streams.toml --capture eth0            # as root, or with CAP_NET_RAW and CAP_NET_ADMIN
$ maek --headless -c streams.toml --capture-file lobby.pcap
lobby degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
```

maek opens no session and listens on no port.

## How packets match streams

- An `rtp://` stream is the UDP sent to its address and port.
- An `rtsp://` stream is the session whose requests name its URL, or its path on its server's address and port. A host name is resolved once, when the stream is added.
- maek measures the track it would measure itself, the first video track of the DESCRIBE reply, interleaved on the connection or in the UDP ports its SETUP reply named. The SDP gives the clock rate, and fps for video.
- A session that began before the capture is picked up at its next request that names the URL, such as a keepalive, and measured from the next whole interval. Until then it reads `unmeasured not seen on the wire`, as does RTP over UDP whose SETUP the capture missed.
- Without the DESCRIBE reply, maek measures the first interleaved channel that carries RTP, and reports no fps.
- An `rtsps://` stream reads `unmeasured encrypted`. A capture cannot see inside TLS.
- When libpcap drops packets, maek cannot tell that loss from the network's, so that interval reads `unmeasured capture dropped packets`.
- `transport` and `tls_verify` do not apply. Adding, removing and pausing streams in the TUI or through the API change what maek matches.

## Intervals and discovery

Each interval of capture time, starting at a whole multiple of the interval, gives one observation per stream. The interval the capture began in gives none, since the capture saw only part of it.

With no stream URLs, and no streams in `-c` or the default config, maek monitors what it finds: each RTSP session and multicast RTP flow `maek sense` would list, from the interval after it appears. A stream that stops stays, and reads `unmeasured no packets`, so it can alert.

## Replaying a capture file

`--capture-file` replays a pcap or pcapng file as fast as it reads. Time is the capture's, so `FOR`, the Events and History views, `--events` and the API all give the time the packets were captured. As with `--demo`, history stays in memory and alerts are off. `--headless` exits 0 at the end of the file, and the TUI keeps the last state on screen until you quit.
