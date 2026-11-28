# RTP listener

For `rtp://address:port`, maek receives RTP over UDP. It joins a multicast group, or listens on a local unicast address, and reports bitrate, loss, and jitter for each interval. It reports no fps, because nothing describes the stream. Health follows the thresholds: loss above 2 % is degraded, loss above 10 % or bitrate below 10 kbps is down, silence is unmeasured (`no packets`), and an address it cannot listen on is down (`cannot listen on address`). A host name is rejected at startup.

## Sub-features

- `rtp-measure` reports bitrate, loss, and jitter for a unicast stream.
- `rtp-classify` reports healthy at 0 % loss, degraded at 5 %, and down at 20 %.
- `rtp-multicast` joins a multicast group and measures what arrives.
- `rtp-silence` reports `unmeasured no packets` when nothing arrives, including after a stream stops.
- `rtp-bind-failed` reports `down cannot listen on address`.
- `rtp-hostname` refuses `rtp://<hostname>:port` at startup.

## How to get to it (user POV)

- Run `maek rtp://GROUP:PORT` or `maek rtp://LOCAL-ADDRESS:PORT`, in the TUI or with `--headless`.
- List the URL under `[[streams]]` in a config file.

## Driving it with maekctl

Preconditions:

- The baseline from `README.md` holds.
- Each bullet gets its own port from `maekctl port` and its own fixture NAME, in the same command line that uses them.

- **Measure a clean stream.** Run `P=$(maekctl port); maekctl fixture rtp clean -- --port $P; maekctl cli rtp-healthy --lines 4 --secs 10 -- --headless --interval 0.5 rtp://127.0.0.1:$P; maekctl fixture stop clean`. Exit `0`. Lines 2 to 4 read `rtp://127.0.0.1:<P> healthy bitrate=1619kbps loss=0.00% jitter=0.…ms`, with no `fps=`. That is 200 packets/s × 1012 bytes × 8.
- **Degraded at 5 % loss.** Run the same with fixture `lossy -- --port $P --drop-every 20` and label `rtp-degraded`. Lines 2 to 4 read `degraded bitrate=1538kbps loss=5.00%`.
- **Down at 20 % loss.** Run the same with fixture `heavy -- --port $P --drop-every 5` and label `rtp-down`. Lines read `down bitrate=1295kbps loss=20.00%`.
- **Multicast.** Run `P=$(maekctl port); maekctl fixture rtp mcast -- --host 239.255.77.1 --port $P; maekctl cli rtp-multicast --lines 3 --secs 10 -- --headless --interval 0.5 rtp://239.255.77.1:$P; maekctl fixture stop mcast`. The lines read `rtp://239.255.77.1:<P> healthy bitrate=1619kbps loss=0.00%`.
- **Silence.** Run `P=$(maekctl port); maekctl cli rtp-silent --lines 2 --secs 8 -- --headless --interval 0.5 rtp://127.0.0.1:$P`. Both lines read `unmeasured no packets`.
- **Stream stops.** Run `P=$(maekctl port); maekctl fixture rtp brief -- --port $P --duration 2.5; maekctl cli rtp-stops --lines 5 --secs 12 -- --headless rtp://127.0.0.1:$P`. The lines read `healthy` at 1619 kbps, then one partial window, then `unmeasured no packets`.
- **Cannot listen.** Run `maekctl cli rtp-bind --lines 1 --secs 8 -- --headless rtp://127.0.0.1:1`. The line reads `rtp://127.0.0.1:1 down cannot listen on address`.
- **Host name refused.** Run `maekctl cli rtp-hostname --secs 5 -- --headless rtp://localhost:5004`. Exit `1`. stdout is empty. stderr is `Error: rtp://localhost:5004: rtp:// needs the IP address to listen on, such as a multicast group or 0.0.0.0`.

## Gotchas

- The first line can be partial or `no packets`, because the sender and the listener race to start. Judge from the second line on.
- `rtp://127.0.0.1:1` fails only because ports below `/proc/sys/net/ipv4/ip_unprivileged_port_start` (1024 here) need privilege. Under root it would bind, so check that value before relying on this case.
- Multicast works here through loopback (`IP_MULTICAST_LOOP`). A host with no multicast route can fail the join and report `cannot listen on address`. Report that as an environment limit, not a regression.
- A bind failure is retried with backoff, so its second line comes 2 s later. Use `--lines 1`, or `--secs` of at least 4 for more.
- maek has no `fps` for rtp://, by design. A missing `fps=` is correct here, and an error for rtsp://.
- Stop each sender before reusing its port. A leftover sender inflates bitrate and hides loss. `maekctl doctor` lists the senders still running.
