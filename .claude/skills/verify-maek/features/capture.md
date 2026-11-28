# Measure streams from captured traffic

`maek --capture-file FILE` (a pcap or pcapng file) or `maek --capture IFACE` measures streams from captured packets instead of connecting to them. It opens no RTSP session and binds no port. An `rtp://` stream is the UDP sent to its address and port. An `rtsp://` stream is the session whose requests name its URL, or its path on its server's address and port. maek measures that session's video track, interleaved or in the UDP ports its SETUP reply named, with fps when the capture saw the DESCRIBE reply's SDP. A session that began before the capture reads `unmeasured not seen on the wire` until its next request names the URL, then measures from the next whole interval. `rtsps://` reads `unmeasured encrypted`, and an interval in which libpcap dropped packets reads `unmeasured capture dropped packets`. With no streams to measure, maek monitors each RTSP session and multicast RTP flow `maek sense` would list. A replay runs as fast as the file reads, in capture time: `FOR`, the Events and History views and `--events` show when the packets were captured. History stays in memory, alerts are off, `--headless` exits 0 at the end of the file, and the TUI keeps the last state. Both options need a build with `--features capture`.

## Sub-features

- `capture-measure` prints, for `make_pcap.py --measure`'s capture and a config naming its streams, the lines below, whose numbers follow from the generator, and exits 0 at the end of the file.
- `capture-events` prints each health change at the capture time it happened.
- `capture-roundtrip` measures every stream `maek sense --read` lists for the same file.
- `capture-discover` monitors the same streams with no config at all, each from the interval after it appeared.
- `capture-tui` shows the streams in the TUI, the stream that stops in the Events and History views at capture time, and holds the last state once the file ends.
- `capture-pcapng` replays the pcapng form of the capture with the same output.
- `capture-errors` names a missing file, and refuses `--capture` with `--capture-file`.
- `capture-permission` exits 1 with the permission message for `--capture` without capture privilege.
- `capture-default-build` exits 1 with the rebuild message in a build without `--features capture`, which links no libpcap.
- `capture-live` measures streams on a live interface. Not run on this host, which cannot capture without root.

## How to get to it (user POV)

- Build with `cargo build -p maek --features capture`.
- Replay a file: `maek --headless -c streams.toml --capture-file lobby.pcap`, or the TUI without `--headless`. Without `-c` or stream URLs, maek reads the default config if there is one, and otherwise monitors what it finds.
- Measure live, as root or with `CAP_NET_RAW` and `CAP_NET_ADMIN` on the binary: `maek -c streams.toml --capture eth0`, on a switch's mirror port or on the recorder itself.
- `maek sense --read FILE > streams.toml` writes a config for the same file.

## Driving it with maekctl

Preconditions:

- The baseline from `README.md` holds, with `maekctl build --features capture` (it prints `features: capture`), except for `capture-default-build`, which needs `maekctl build` and goes last.
- `maekctl pcap measure --measure` has written the capture, and `maekctl config capture` has written the config below.
- `editcap` (Wireshark) is installed, for `capture-pcapng` only.

```toml capture.toml
[[streams]]
name = "lossy"
url = "rtsp://10.0.0.40/live"

[[streams]]
name = "udp-video"
url = "rtsp://10.0.0.41:8554/main"
transport = "tcp"

[[streams]]
name = "group"
url = "rtp://239.1.1.2:5004"

[[streams]]
name = "late"
url = "rtsp://10.0.0.43/live"

[[streams]]
name = "stops"
url = "rtsp://10.0.0.44/live"

[[streams]]
name = "tls"
url = "rtsps://admin:secret@10.0.0.45/live"

[[streams]]
name = "main"
url = "rtsp://admin:secret@10.0.0.46/main"

[[streams]]
name = "sub"
url = "rtsp://10.0.0.46:554/sub"
```

Write the config with `sed -n '/^```toml capture.toml$/,/^```$/p' .claude/skills/verify-maek/features/capture.md | sed '1d;$d' | maekctl config capture`. `udp-video` names a transport and the session runs over UDP, so the line for it shows that a capture ignores `transport`. `late` leaves out the trailing `/` its client requests, and `sub` adds the default port, so both match by address and path. `main` and `tls` carry a password that no output may show.

- **Measure a replay.** Run `maekctl cli capture-config --secs 20 -- --headless -c target/verify/current/scratch/capture.toml --capture-file target/verify/current/scratch/measure.pcap`. Exit `0`, within a second, since the replay ends with the file. Check it with `diff <(sed -n '/^```text capture-config$/,/^```$/p' .claude/skills/verify-maek/features/capture.md | sed '1d;$d') target/verify/current/evidence/capture-config.stdout`, which prints nothing. The capture runs from START − 0.1 s to START + 6 s, and START is a whole second, so the six intervals from START are whole, and the one the capture began in is not reported. The numbers follow from `make_pcap.py`'s docstring:
  - `lossy`: 200 packets/s with every 20th missing is 190 of 200 a second, `loss=5.00%`, degraded above 2 %. 190 × 1012 bytes × 8 = 1538.24 kbps. A frame every 8 packets is 25 fps, and no missing packet ends one.
  - `udp-video`: the video track's 100 packets/s × 512 × 8 = 409.6 kbps and 100 / 4 = 25 fps. The audio track's SETUP came first, and its 50 packets/s do not count.
  - `group`: 200 × 1012 × 8 = 1619.2 kbps, with no fps, as for any `rtp://`.
  - `late`: `not seen on the wire` for the first three intervals, since the session names its URL at START + 2.51 s, then 50 × 212 × 8 = 84.8 kbps with no fps, because no SDP was seen.
  - `stops`: 100 × 512 × 8 = 409.6 kbps and 25 fps for three intervals, then `no packets`.
  - `tls`: `encrypted` every interval.
  - `main`: 100 × 1012 × 8 = 809.6 kbps, 25 fps. `sub`, on the same server: 50 × 312 × 8 = 124.8 kbps, 50 / 2 = 25 fps.
  - RTP timestamps advance with capture time, so jitter is 0.

```text capture-config
lossy degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
udp-video healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
group healthy bitrate=1619kbps loss=0.00% jitter=0.0ms
late unmeasured not seen on the wire
stops healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
tls unmeasured encrypted
main healthy bitrate=810kbps loss=0.00% jitter=0.0ms fps=25.0
sub healthy bitrate=125kbps loss=0.00% jitter=0.0ms fps=25.0
lossy degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
udp-video healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
group healthy bitrate=1619kbps loss=0.00% jitter=0.0ms
late unmeasured not seen on the wire
stops healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
tls unmeasured encrypted
main healthy bitrate=810kbps loss=0.00% jitter=0.0ms fps=25.0
sub healthy bitrate=125kbps loss=0.00% jitter=0.0ms fps=25.0
lossy degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
udp-video healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
group healthy bitrate=1619kbps loss=0.00% jitter=0.0ms
late unmeasured not seen on the wire
stops healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
tls unmeasured encrypted
main healthy bitrate=810kbps loss=0.00% jitter=0.0ms fps=25.0
sub healthy bitrate=125kbps loss=0.00% jitter=0.0ms fps=25.0
lossy degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
udp-video healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
group healthy bitrate=1619kbps loss=0.00% jitter=0.0ms
late healthy bitrate=85kbps loss=0.00% jitter=0.0ms
stops unmeasured no packets
tls unmeasured encrypted
main healthy bitrate=810kbps loss=0.00% jitter=0.0ms fps=25.0
sub healthy bitrate=125kbps loss=0.00% jitter=0.0ms fps=25.0
lossy degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
udp-video healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
group healthy bitrate=1619kbps loss=0.00% jitter=0.0ms
late healthy bitrate=85kbps loss=0.00% jitter=0.0ms
stops unmeasured no packets
tls unmeasured encrypted
main healthy bitrate=810kbps loss=0.00% jitter=0.0ms fps=25.0
sub healthy bitrate=125kbps loss=0.00% jitter=0.0ms fps=25.0
lossy degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
udp-video healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
group healthy bitrate=1619kbps loss=0.00% jitter=0.0ms
late healthy bitrate=85kbps loss=0.00% jitter=0.0ms
stops unmeasured no packets
tls unmeasured encrypted
main healthy bitrate=810kbps loss=0.00% jitter=0.0ms fps=25.0
sub healthy bitrate=125kbps loss=0.00% jitter=0.0ms fps=25.0
```

- **Health changes at capture time.** Run the same with `--events` and label `capture-events`. Exit `0`. START is 2025-11-28T03:20:00Z, so the first interval ends at `03:20:01Z`, and `late` and `stops` change when the fourth one ends. Check with `diff <(sed -n '/^```text capture-events$/,/^```$/p' .claude/skills/verify-maek/features/capture.md | sed '1d;$d') target/verify/current/evidence/capture-events.stdout`.

```text capture-events
2025-11-28T03:20:01Z lossy unknown -> degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
2025-11-28T03:20:01Z udp-video unknown -> healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
2025-11-28T03:20:01Z group unknown -> healthy bitrate=1619kbps loss=0.00% jitter=0.0ms
2025-11-28T03:20:01Z late unknown -> unmeasured not seen on the wire
2025-11-28T03:20:01Z stops unknown -> healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
2025-11-28T03:20:01Z tls unknown -> unmeasured encrypted
2025-11-28T03:20:01Z main unknown -> healthy bitrate=810kbps loss=0.00% jitter=0.0ms fps=25.0
2025-11-28T03:20:01Z sub unknown -> healthy bitrate=125kbps loss=0.00% jitter=0.0ms fps=25.0
2025-11-28T03:20:04Z late unmeasured -> healthy bitrate=85kbps loss=0.00% jitter=0.0ms
2025-11-28T03:20:04Z stops healthy -> unmeasured no packets
```

- **Round trip through `maek sense`.** Run `maekctl cli capture-sense --secs 20 -- sense --read target/verify/current/scratch/measure.pcap`, then `maekctl config found < target/verify/current/evidence/capture-sense.stdout` and `maekctl cli capture-found --secs 20 -- --headless -c target/verify/current/scratch/found.toml --capture-file target/verify/current/scratch/measure.pcap`. Both exit `0`. sense lists seven streams: the late session under the URL its client requested, `rtsp://10.0.0.43/live/`, and no `rtsps://`. `sort target/verify/current/evidence/capture-found.stdout | uniq -c` prints the block below: each stream sense listed, measured as in `capture-measure`.

```text capture-found
      6 rtp://239.1.1.2:5004 healthy bitrate=1619kbps loss=0.00% jitter=0.0ms
      6 rtsp://10.0.0.40/live degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
      6 rtsp://10.0.0.41:8554/main healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
      3 rtsp://10.0.0.43/live/ healthy bitrate=85kbps loss=0.00% jitter=0.0ms
      3 rtsp://10.0.0.43/live/ unmeasured not seen on the wire
      3 rtsp://10.0.0.44/live healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
      3 rtsp://10.0.0.44/live unmeasured no packets
      6 rtsp://10.0.0.46/main healthy bitrate=810kbps loss=0.00% jitter=0.0ms fps=25.0
      6 rtsp://10.0.0.46/sub healthy bitrate=125kbps loss=0.00% jitter=0.0ms fps=25.0
```

- **Discover with no config.** Run `maekctl cli capture-discover --secs 20 -- --headless --capture-file target/verify/current/scratch/measure.pcap`. Exit `0`. The same seven streams appear, each named by its URL. The five sessions whose requests came before START are monitored from the first interval. The group's flow is RTP once it has 20 packets, so it joins after the first interval. The late session joins after its GET_PARAMETER, from the fourth. A found stream has nothing to report before it is found, so no `not seen` line appears. `sort target/verify/current/evidence/capture-discover.stdout | uniq -c` prints:

```text capture-discover
      5 rtp://239.1.1.2:5004 healthy bitrate=1619kbps loss=0.00% jitter=0.0ms
      6 rtsp://10.0.0.40/live degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
      6 rtsp://10.0.0.41:8554/main healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
      3 rtsp://10.0.0.43/live/ healthy bitrate=85kbps loss=0.00% jitter=0.0ms
      3 rtsp://10.0.0.44/live healthy bitrate=410kbps loss=0.00% jitter=0.0ms fps=25.0
      3 rtsp://10.0.0.44/live unmeasured no packets
      6 rtsp://10.0.0.46/main healthy bitrate=810kbps loss=0.00% jitter=0.0ms fps=25.0
      6 rtsp://10.0.0.46/sub healthy bitrate=125kbps loss=0.00% jitter=0.0ms fps=25.0
```

- **The TUI.** Run `R=$(readlink -f target/verify/current); maekctl tui start --size 150x20 -- -c $R/scratch/capture.toml --capture-file $R/scratch/measure.pcap`, then `maekctl tui wait 'no packets'` and `maekctl tui capture capture-tui-streams`. At 150x20 the eight streams leave room for every panel. The Summary panel reads `│ 8 streams   `, its meter, and `   5 healthy  1 degraded  2 unmeasured │`, over `│ 4.6 Mbps` and `history on │`, and its border ends with the local time of the end of the file, `12:20:06 ─╮`: a replay shows capture time. `FOR` counts capture time up to the end of the file, START + 6 s: `lossy` shows `5s`, and `stops` and `late` show `2s`. `maekctl tui keys 3`, `maekctl tui wait 'stops +healthy -> unmeasured'` and `maekctl tui capture capture-tui-events` show the changes newest first, at the local time of 03:20:04Z and 03:20:01Z (here `12:20:04`, UTC+9). `maekctl tui keys 4`, `maekctl tui wait 'as of'` and `maekctl tui capture capture-tui-history` show `as of` the local time of 03:20:06Z, and the row `stops  2s  1  2s  1  2s  1  12:20:04`: down from START + 4 s to START + 6 s. `late` has `3s` and `tls` `5s`, unmeasured from their first verdict. Wait 4 s, then `maekctl tui keys 1` and `maekctl tui capture capture-tui-held`: `FOR` still shows `5s`, because a replay's time stops at the end of its file. `maekctl tui keys q` and `maekctl tui status` print `exited 0`, then `maekctl tui stop`.
- **pcapng.** Run `editcap -F pcapng target/verify/current/scratch/measure.pcap target/verify/current/scratch/measure.pcapng`, then the `capture-config` command with `measure.pcapng` and label `capture-pcapng`. `diff target/verify/current/evidence/capture-config.stdout target/verify/current/evidence/capture-pcapng.stdout` prints nothing.
- **Errors.** `maekctl cli capture-missing --secs 5 -- --headless --capture-file /nonexistent/lobby.pcap` exits `1` with `Error: cannot read /nonexistent/lobby.pcap: No such file or directory`. `maekctl cli capture-both --secs 5 -- --headless --capture lo --capture-file x.pcap` exits `2` with `the argument '--capture <IFACE>' cannot be used with '--capture-file <FILE>'`.
- **No capture privilege.** As a user without `CAP_NET_RAW`, run `maekctl cli capture-lo --secs 10 -- --headless --capture lo`. Exit `1`. stderr is `Error: cannot capture on lo: permission denied (run as root, or grant CAP_NET_RAW and CAP_NET_ADMIN to the maek binary)`.
- **No credential in the output.** `grep -l secret target/verify/current/evidence/*.stdout target/verify/current/evidence/*.stderr target/verify/current/evidence/*.txt` prints nothing, though `config-capture.toml` holds `secret` twice.
- **Default build.** Run `maekctl build`, which prints `features: none`. `ldd target/debug/maek | grep -c libpcap` prints `0`. `maekctl cli capture-default --secs 5 -- --headless --capture-file target/verify/current/scratch/measure.pcap` exits `1` with `Error: --capture-file needs a build with --features capture`, and `maekctl cli capture-default-lo --secs 5 -- --headless --capture lo` with `Error: --capture needs a build with --features capture`.
- **Live interface (not run on this host).** On a host where maek may capture, `sudo setcap cap_net_raw,cap_net_admin+ep target/debug/maek` after `maekctl build --features capture`. Start a camera with `maekctl fixture camera cam -- --mode open` and get its port with `C=$(maekctl fixture port cam)`. In one terminal, start `maekctl cli capture-live --secs 20 -- --headless --interval 0.5 --capture lo rtsp://127.0.0.1:$C/live`. Within a few seconds, in another, open a session for it to watch: `maekctl cli active --secs 12 -- --headless --interval 0.5 rtsp://127.0.0.1:$C/live`. `capture-live` should read `not seen on the wire` until that session's DESCRIBE, then `healthy bitrate=1619kbps loss=0.00% … fps=25.0` (200 packets/s × 1012 bytes × 8, and 200 / 8 frames) while it plays, then `no packets` once it ends. The camera's `fixture-cam.requests.jsonl` lists one DESCRIBE, from `active`: the capture opened no session. Without the capability, only `capture-permission` is reachable.

## Gotchas

- Run `capture-default-build` last: both builds write `target/debug/maek`, and the last `maekctl build` wins.
- A replay ends within a second, so `--secs` only bounds a hang. Exit `124` means the replay did not end, which is a bug.
- `maekctl pcap NAME` without `--measure` writes `maek sense`'s capture, which has no stream in the config above. Every line would read `not seen on the wire`.
- Intervals start at whole multiples of `--interval` in capture time, and the one the capture began in is not reported. With `--interval 0.5` the same file gives twelve intervals with the same bitrates and loss (label `capture-half`), but fps alternates `24.0` and `26.0`, because half a second holds 12.5 frames and an interval counts whole ones.
- A capture ignores `transport` and `tls_verify`. An `rtsps://` stream with `tls_verify = false` still shows `TLS unverified` in the TUI's INFO column, which describes the config, not the capture.
- The TUI's local times depend on the host's time zone. Compare against the UTC times of `capture-events`.
- Paths in the commands are relative to the repo root, except under `maekctl tui start`, which runs maek from `scratch/` and needs the absolute paths `readlink -f` gives.
