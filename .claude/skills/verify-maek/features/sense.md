# Sense streams in captured traffic

`maek sense --read FILE` (a pcap or pcapng file) or `maek sense --interface IFACE` reads captured traffic and prints, on stdout, a config that `maek -c` accepts. It has one `[[streams]]` for each RTSP URL a client requested, found by content on any port, and one for each multicast group and port that carried RTP. Each has a comment saying what was seen: server and client, `auth required` after a 401, how SETUP carried RTP, the track count from the SDP, and the bitrate. Unicast RTP flows that no RTSP session set up, and groups joined with no RTP seen, appear only as comments. The first line says what was read and for how long. `--seconds N` limits the capture (30 s by default on an interface). The subcommand exists only in a build with `--features capture`, which links libpcap.

## Sub-features

- `sense-read` prints the expected config for `make_pcap.py`'s capture: RTSP over TCP with a split, reordered DESCRIBE and a 401, RTSP over UDP on port 8554, RTSP over IPv6, a multicast group with its IGMPv3 join, a unicast flow, and a silent IGMPv2 group, with the noise left out.
- `sense-roundtrip` feeds that output back as `maek -c`, headless and in the TUI with `--demo`.
- `sense-nothing` prints `# no streams found in <file>` for a capture of noise alone, and exits 0.
- `sense-seconds` reads only the first N seconds of a file with `--seconds N`.
- `sense-pcapng` reads the same capture in pcapng form with the same findings.
- `sense-permission` exits 1 with the permission message for `--interface` without capture privilege.
- `sense-args` refuses both or neither of `--interface` and `--read` (exit 2), and names a missing file (exit 1).
- `sense-default-build` has no libpcap in a default build's `ldd`, where `maek sense` exits 1 with the rebuild message.

## How to get to it (user POV)

- Build with `cargo build -p maek --features capture`, then run `maek sense --read capture.pcap > streams.toml`, or `maek sense --interface eth0 --seconds 60` as root or with `CAP_NET_RAW` and `CAP_NET_ADMIN`.
- Run `maek -c streams.toml` on the result.

## Driving it with maekctl

Preconditions:

- The baseline from `README.md` holds, except for the build: these recipes need two builds of the same `target/debug/maek`, in the order below.
- `editcap` (Wireshark) is installed for `sense-pcapng` only.

- **Default build.** Run `maekctl build`, which prints `features: none`. `ldd target/debug/maek | grep -c libpcap` prints `0`. Run `maekctl cli sense-default --secs 5 -- sense`. Exit `1`. stderr is `Error: maek sense needs a build with --features capture`.
- **Capture build.** Run `maekctl build --features capture`, which prints `features: capture`. `ldd target/debug/maek` now lists `libpcap.so`.
- **Read a capture.** Run `maekctl pcap sense`, then `maekctl cli sense-read --secs 10 -- sense --read target/verify/current/scratch/sense.pcap`. Exit `0`. Check the whole output with `diff <(sed -n '/^```toml$/,/^```$/p' .claude/skills/verify-maek/features/sense.md | sed '1d;$d') target/verify/current/evidence/sense-read.stdout`, which prints nothing. The expected output is the block below. Its numbers follow from `make_pcap.py`'s docstring: 1012-byte packets at 200/s are 1619.2 kbps.

```toml
# maek sense: read 2496 packets, 3.0 s of traffic, from target/verify/current/scratch/sense.pcap

# from 10.0.0.20:554 to 10.0.0.9, auth required, RTP over TCP, 1 track, ~1619 kbps
[[streams]]
url = "rtsp://10.0.0.20/live"

# from 10.0.0.21:8554 to 10.0.0.9, RTP over UDP, 2 tracks, ~410 kbps
[[streams]]
url = "rtsp://10.0.0.21:8554/main"

# from [fd00::22]:554 to fd00::9, RTP over TCP, 1 track, ~85 kbps
[[streams]]
url = "rtsp://[fd00::22]/stream1"

# from 10.0.0.31:40000 to group 239.1.1.1, joined by 10.0.0.9, ~1619 kbps, 200 packets/s
[[streams]]
url = "rtp://239.1.1.1:5004"

# unicast RTP from 10.0.0.7:40000 to 10.0.0.9:5004, ~138 kbps, 100 packets/s; only 10.0.0.9 can listen to it
# group 239.1.1.9 joined by 10.0.0.10, but no RTP to it was seen
```

- **Round trip, headless.** Run `maekctl config sensed < target/verify/current/evidence/sense-read.stdout`, then `maekctl cli sensed-headless --secs 4 -- -c target/verify/current/scratch/sensed.toml --headless --interval 0.5`. Exit `124`, with no `Error:`. stdout has lines for the discovered streams, such as `rtp://239.1.1.1:5004 unmeasured no packets` and `rtsp://10.0.0.20/live down connection failed`, because the capture's addresses are synthetic.
- **Round trip, TUI.** Run `C=$(maekctl config sensed < target/verify/current/evidence/sense-read.stdout); maekctl tui start --size 160x14 -- -c "$C" --demo --interval 0.3`, then `maekctl tui wait '4 streams'` and `maekctl tui capture sensed-tui`. The streams are named by their URLs, and INFO lists each in full: `rtsp://10.0.0.20/live`, `rtsp://10.0.0.21:8554/main`, `rtsp://[fd00::22]/stream1` and `rtp://239.1.1.1:5004`. NAME is 24 cells, so the two longer ones end in `…` there (`rtsp://10.0.0.21:8554/m…`). At 140 columns INFO is too narrow to show them whole either. Then `maekctl tui keys q` and `maekctl tui stop`.
- **Nothing found.** Run `maekctl pcap noise --noise-only`, then `maekctl cli sense-noise --secs 10 -- sense --read target/verify/current/scratch/noise.pcap`. Exit `0`. stdout is exactly two lines: `# maek sense: read 515 packets, 2.9 s of traffic, from target/verify/current/scratch/noise.pcap` and `# no streams found in target/verify/current/scratch/noise.pcap`.
- **First seconds only.** Run `maekctl cli sense-seconds --secs 10 -- sense --read target/verify/current/scratch/sense.pcap --seconds 1`. The first line reads `read 871 packets, 1.0 s of traffic`. Every flow already has 20 packets in that second, so the streams and rates match `sense-read`.
- **pcapng.** Run `editcap -F pcapng target/verify/current/scratch/sense.pcap target/verify/current/scratch/sense.pcapng`, then `maekctl cli sense-pcapng --secs 10 -- sense --read target/verify/current/scratch/sense.pcapng`. From the second line on, stdout is the same as `sense-read.stdout`.
- **No capture privilege.** As a user without `CAP_NET_RAW`, run `maekctl cli sense-lo --secs 10 -- sense --interface lo`. Exit `1`. stderr is `Error: cannot capture on lo: permission denied (run as root, or grant CAP_NET_RAW and CAP_NET_ADMIN to the maek binary)`.
- **Argument errors.** `maekctl cli sense-both --secs 5 -- sense --interface lo --read x.pcap` exits `2` with `the argument '--interface <IFACE>' cannot be used with '--read <FILE>'`. `maekctl cli sense-none --secs 5 -- sense` exits `2` with `the following required arguments were not provided`. `maekctl cli sense-missing --secs 5 -- sense --read /nonexistent/lobby.pcap` exits `1` with `Error: cannot read /nonexistent/lobby.pcap: No such file or directory`.

## Gotchas

- Both builds write `target/debug/maek`, so the last `maekctl build` wins, and `maekctl doctor` calls either one fresh. Run the default-build checks before `maekctl build --features capture`, and read the `features:` line of the build you rely on.
- The first line repeats the `--read` path as given. Use the relative `target/verify/current/scratch/…` paths above, or the expected block will not match.
- `maekctl tui start` runs maek from `scratch/`, so pass the absolute path that `maekctl config` prints, not a relative one.
- Capturing on an interface needs root or `CAP_NET_RAW` and `CAP_NET_ADMIN`. Without them, only the permission error is reachable, and that is the only `--interface` proof here. On a host with them, `sudo setcap cap_net_raw,cap_net_admin+ep target/debug/maek` grants them until the next build replaces the file. Then `maekctl fixture camera` and `maekctl fixture rtp` traffic on `lo`, with maek monitoring the camera, should show as an RTSP entry and a unicast comment for 127.0.0.1. That recipe has not been run on this host.
- An option before `sense`, as in `maek --demo sense`, makes `sense` a stream URL, because top-level options and subcommands cannot be mixed.
- Rates are measured over each flow's first to last packet, so `--seconds` changes the packet count in the first line, not the rate of a steady flow.
