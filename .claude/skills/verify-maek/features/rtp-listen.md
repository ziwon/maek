# RTP listener

For `rtp://address:port`, maek receives RTP over UDP. It joins a multicast group, or listens on a local unicast address, and reports bitrate, loss, and jitter for each interval. It reports no fps, because nothing describes the stream. Health follows the thresholds: loss above 2 % is degraded, loss above 10 % or bitrate below 10 kbps is down, silence is unmeasured (`no packets`), and an address it cannot listen on is down (`cannot listen on address`). A host name is rejected at startup.

## Sub-features

- `rtp-measure` reports bitrate, loss, and jitter for a unicast stream.
- `rtp-classify` reports healthy at 0 % loss, degraded at 5 %, and down at 20 %.
- `rtp-multicast` joins a multicast group and measures what arrives.
- `rtp-silence` reports `unmeasured no packets` when nothing arrives, including after a stream stops.
- `rtp-bind-failed` reports `down cannot listen on address`.
- `rtp-hostname` refuses `rtp://<hostname>:port` at startup.
- `rtp-receiver-dropped` reads `unmeasured receiver dropped packets`, with no numbers, for the interval in which the kernel dropped packets at maek's own socket, and measures the next interval with only its own packets. On Linux only.
- `rtp-buffer-warning` prints one `warning: the kernel granted …` line on stderr when the kernel grants less receive buffer than the 4 MiB maek asks for, shows the same line in red in the TUI, and gives it in `GET /v1/status`. RTSP over TCP and a capture never warn.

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
- **Packets this host drops.** Stop maek long enough for its socket to overflow, then let it go on: `P=$(maekctl port); maekctl fixture rtp starve -- --port $P --rate 2000 --payload 1400; ( maekctl cli rtp-starved --secs 22 -- --headless rtp://127.0.0.1:$P >/dev/null 2>&1 & ); sleep 6; PID=$(pgrep -f "^$PWD/target/debug/maek --headless rtp://127.0.0.1:$P"); kill -STOP $PID; sleep 3; kill -CONT $PID; sleep 1; ss -uamnp | grep -A1 "pid=$PID,"; sleep 17; maekctl fixture stop starve; cat target/verify/current/evidence/rtp-starved.stdout`. `ss` shows the kernel's count of packets dropped at maek's socket, `d2366`. Observed on 2026-11-29, after six lines of `healthy bitrate=22592kbps loss=0.00%`:
  ```text
  rtp://127.0.0.1:38169 healthy bitrate=1344kbps loss=0.00% jitter=0.1ms
  rtp://127.0.0.1:38169 unmeasured receiver dropped packets
  rtp://127.0.0.1:38169 healthy bitrate=22592kbps loss=0.00% jitter=0.0ms
  ```
  The first is the interval maek was stopped in. The same run on main read `down bitrate=20855kbps loss=29.55%` in place of the second line, with `d2365`. 22592 kbps is 2000 packets/s × 1412 bytes × 8. maek's 8 MiB buffer holds about 3600 of these packets, 1.8 s of the stream, so a 3 s stop drops about 2400. With `sleep 6` it drops about 8400, which is more than the jump of 3000 sequence numbers that maek takes for the sender restarting. On main that run read `healthy bitrate=1220kbps loss=0.00%`, then `healthy bitrate=10511kbps loss=0.00%`, so the drops did not show at all. Now it reads `unmeasured receiver dropped packets` too (`d8366`).
- **Buffer warning.** It needs a kernel that grants less than 4 MiB. This host's `net.core.rmem_max` is 128 MB, and changing it needs root, so use a build that asks for no more than a stock Linux grants. Make a scratch worktree with `git worktree add --detach <dir> HEAD`, and in it run `sed -i 's/set_recv_buffer_size(RECEIVE_BUFFER)/set_recv_buffer_size(RECEIVE_BUFFER.min(212_992))/' crates/maek-core/src/collect/listener.rs`, then run `maekctl new` and `maekctl build` there, and the commands below from there too. Its sockets get the 425984 bytes a stock Linux gives (`ss -m` shows `rb425984`), and maek sees the shortfall a stock Linux shows it.
  - Start `maekctl fixture camera tcpcam -- --mode open; C=$(maekctl fixture port tcpcam); L=$(maekctl port); P=$(maekctl port); maekctl fixture rtp tuirtp -- --port $P`, then `maekctl tui start --size 140x24 -- --interval 0.5 --listen 127.0.0.1:$L rtsp://127.0.0.1:$C/live` and `maekctl tui wait '1 ● healthy' 10`. With only RTSP over TCP there is no notice, and `curl -s 127.0.0.1:$L/v1/status` ends with `"receive_buffer":null`.
  - Press `a`, type `rtp://127.0.0.1:$P cam-udp`, press `Enter`, and `maekctl tui wait '2 ● healthy' 10`. Observed above the help line, in red (`38;5;1` in the `.ansi` capture): ` the kernel granted 208 KB of the 4096 KB receive buffer maek asks for, so bursts may be dropped here; raise net.core.rmem_max to 4194304`. `/v1/status` now ends with `"receive_buffer":{"asked":4194304,"granted":212992,"warning":"the kernel granted 208 KB of the 4096 KB receive buffer maek asks for, so bursts may be dropped here; raise net.core.rmem_max to 4194304"}`. `q` exits 0.
  - With `--headless`, the same line prints once on stderr with `warning: ` before it, however many streams listen on UDP (`features/load.md`, 100 streams).
  - A capture binds no socket of its own: after `maekctl build --features capture`, `maekctl cli capture-no-warning --secs 20 -- --headless --capture-file "$(maekctl pcap measured --measure | tail -1)"` measures `rtp://239.1.1.2:5004` among the others, and its stderr is empty.
  - The real build on this host asks for 4 MiB and gets it. `/v1/status` then gives `"receive_buffer":{"asked":4194304,"granted":4194304,"warning":null}`, and nothing warns.
  - Run `maekctl cleanup` there, then `git worktree remove --force <dir>` from the repo.

## Gotchas

- The first line can be partial or `no packets`, because the sender and the listener race to start. Judge from the second line on.
- `rtp://127.0.0.1:1` fails only because ports below `/proc/sys/net/ipv4/ip_unprivileged_port_start` (1024 here) need privilege. Under root it would bind, so check that value before relying on this case.
- Multicast works here through loopback (`IP_MULTICAST_LOOP`). A host with no multicast route can fail the join and report `cannot listen on address`. Report that as an environment limit, not a regression.
- A bind failure is retried with backoff, so its second line comes 2 s later. Use `--lines 1`, or `--secs` of at least 4 for more.
- maek has no `fps` for rtp://, by design. A missing `fps=` is correct here, and an error for rtsp://.
- Stop each sender before reusing its port. A leftover sender inflates bitrate and hides loss. `maekctl doctor` lists the senders still running.
- Only Linux counts the packets it drops at a socket. On other systems a starved maek reads those packets as loss, as before. The buffer warning compares what the system reports, so it should work elsewhere too, without the advice about `net.core.rmem_max`. Only Linux was tried.
- `kill -STOP` stops the whole of maek, its clock included, so the interval it was stopped in is as long as the stop and reads a low bitrate. Judge the line after it, and the one after that.
