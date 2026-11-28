# Load

maek should watch a site's worth of streams (50 to 100 cameras) without inventing loss of its own and without needing much of the machine. This file is how to measure that, and what was measured.

## Sub-features

- `load-rtp` measures N `rtp://` streams with senders that drop nothing.
- `load-rtsp` measures N `rtsp://` streams over interleaved TCP from N fake cameras.
- `load-receiver-dropped` overflows a stock Linux's socket buffer with frame bursts: those intervals must read `unmeasured receiver dropped packets`, never loss, and maek warns once that the buffer is short.

## How to get to it (user POV)

- Run `maek -c FILE` with many `[[streams]]`.

## Driving it with maekctl

Preconditions:

- A release build: `~/.cargo/bin/cargo build --release -p maek`. A debug build measures the debug build.
- `uptime` and `nproc` noted. The numbers below are from a 24-core host with a load average of 2.4 to 4.8.

- **Run.** `python3 -I .claude/skills/verify-maek/scripts/load_test.py --bin target/release/maek --streams 100 --kind rtp --secs 30`. It starts the senders and one headless maek with isolated HOME and XDG dirs, and prints the result. `--kind rtsp` uses fake cameras. `--json` prints one line for scripts.
- **Read the result.** `windows_with_loss` must be 0: the senders drop nothing, so any loss is maek's own. `bitrate_kbps_min` and `_max` sit near `expected_kbps` (350 packets/s × 1412 bytes × 8 = 3953.6 kbps). `senders_sent_min` equals `senders_sent_expected`, and `streams_reporting` equals `--streams`. `maek_cpu_cores` is maek's CPU over the steady part, and `udp_rcvbuf_errors` is the kernel's count of datagrams dropped at full socket buffers (system-wide). When the kernel drops at maek's sockets, `not_healthy` counts the steady windows that read `unmeasured receiver dropped packets`, and `windows_with_loss` stays 0. `socket_rb_bytes` is what `ss -m` shows for maek's sockets, twice what the kernel grants, and `stderr_lines` is 1 when maek warned that the grant is short.

Observed on 2026-11-28, each stream 350 packets/s of 1412 bytes (3.95 Mbps), 30 s runs, the first 5 s and last 3 s of each stream left out:

| Case | Streams | Runs | Windows | Windows with loss | maek CPU, cores (median, range) | Bitrate range, kbps |
|---|---|---|---|---|---|---|
| rtp | 50 | 5 | 5750 | 0 | 0.112 (0.112–0.114) | 3942–3965 |
| rtp | 100 | 5 | 11500 | 0 | 0.172 (0.171–0.175) | 3942–3965 |
| rtp | 200 | 3 | 13800 | 0 | 0.264 (0.263–0.269) | 3942–3965 |
| rtp | 400 | 3 | 27600 | 0 | 0.466 (0.461–0.476) | 3931–3976 |
| rtsp | 50 | 3 | 3000 | 0 | 0.125 (0.120–0.127) | 3942–3965 |
| rtsp | 100 | 3 | 5900 | 0 | 0.201 (0.198–0.204) | 3942–3965 |
| rtp, 416 KB socket buffer | 100 | 5 | 11500 | 0 | 0.169 (0.167–0.171) | 3942–3965 |
| rtp, 416 KB socket buffer | 400 | 5 | 46000 | 0 | 0.461 (0.452–0.466) | 3920–3987 |

`udp_rcvbuf_errors` was 0 in every run, every stream reported, and every sender sent all 10500 packets. Memory stayed under 16 MB.

- **Frame bursts.** Add `--sender-args "--fps 25 --iframe-every 25 --iframe-packets 300"`. Each sender then sends every frame's packets back-to-back, with a 300-packet first frame in each group of 25, at the same average rate.

Observed on 2026-11-28 with frame bursts, 3 runs each, same streams and run length:

| Socket buffer | First frame, packets | Streams | Windows | Windows with loss | Largest loss | Kernel buffer drops | maek CPU, cores |
|---|---|---|---|---|---|---|---|
| 8 MiB (this host) | 100 | 100 | 6900 | 0 | 0 % | 0 | 0.10 |
| 8 MiB (this host) | 100 | 400 | 27600 | 0 | 0 % | 0 | 0.31 |
| 8 MiB (this host) | 300 | 100 | 6900 | 0 | 0 % | 0 | 0.09 |
| 8 MiB (this host) | 300 | 400 | 27600 | 0 | 0 % | 0 | 0.31 |
| 416 KB (stock Linux) | 100 | 100 | 6900 | 0 | 0 % | 0 | 0.10 |
| 416 KB (stock Linux) | 100 | 400 | 27600 | 0 | 0 % | 0 | 0.32 |
| 416 KB (stock Linux) | 300 | 100 | 6900 | 69 | 33.14 % | 5280 | 0.09 |
| 416 KB (stock Linux) | 300 | 400 | 27600 | 262 | 33.14 % | 19568 | 0.31 |

The last two rows are false loss: the senders dropped nothing, the kernel counted the drops at maek's sockets, and maek reported them as stream loss and marked streams down. A 300-packet burst is about 690 KB of kernel memory, more than a 416 KB buffer holds, so it overflows before maek's task runs. The buffer is the limit, not how maek reads.

- **Packets this host drops.** maek now reads the kernel's count of the packets it dropped at each socket. Run the 100-stream burst case with the stock-Linux build (see Gotchas). `windows_with_loss` must be 0 and `udp_rcvbuf_errors` above 0, with the drops in `not_healthy` as `unmeasured receiver dropped packets`, and `stderr_lines` 1.

Observed on 2026-11-29, 100 streams with 300-packet first frames, 30 s runs, both builds with a 416 KB socket buffer (`socket_rb_bytes` 425984):

| Build | Runs | Windows | Windows with loss | Windows reading `receiver dropped packets` | Kernel buffer drops | maek CPU, cores | Warning lines on stderr |
|---|---|---|---|---|---|---|---|
| main, `RECEIVE_BUFFER = 212_992` | 1 | 2300 | 20, largest 33.14 % (16 `down`, 3 `degraded`) | 0 | 1300 | 0.093 | 0 |
| this change, request capped at 212992 | 3 | 6900 | 0 | 44 (6, 22, 16) | 3019 (660, 1451, 908) | 0.102 (0.099–0.102) | 1 in each run |

The warning each run printed: `warning: the kernel granted 208 KB of the 4096 KB receive buffer maek asks for, so bursts may be dropped here; raise net.core.rmem_max to 4194304`. No line in any of the three outputs reports loss above 0, the first 5 s included. Most drops fall in those first seconds, when 100 senders start together: the outputs hold 34, 76 and 46 `receiver dropped packets` lines in all, against 6, 22 and 16 in the steady windows.

- **What reading the drop count costs.** The kernel hands its drop count over only through `recvmsg`, which takes about 680 ns per 1412-byte datagram on this host against 156 ns for `recv` (a loop of 200000 reads in a scratch program, 3 rounds). Run `load_test.py --streams 400 --kind rtp --secs 30` five times on each of two release builds, alternating them, for example with a loop that calls the script with `--json` and `--bin` set in turn.

Observed on 2026-11-29, 400 streams, 30 s runs, load average 3.6 to 6.6 from other work on the 24-core host, so the two builds alternate:

| Build | Runs | Windows | Windows with loss | maek CPU, cores (median, range) |
|---|---|---|---|---|
| main | 5 | 46000 | 0 | 0.460 (0.458–0.471) |
| this change | 5 | 46000 | 0 | 0.496 (0.489–0.505) |

That is 0.036 cores more, 8 %, beyond the spread of either side. Every stream reported, every sender sent all 10500 packets, bitrate stayed between 3942 and 3965 kbps, and `udp_rcvbuf_errors` was 0. The cost is one more syscall a datagram. With one paced stream for 10 s, `strace -f -c -e trace=recvfrom,recvmsg` counted 7010 `recvfrom` on main, a read and a read that finds the queue empty for each packet, and 10510 with this change, which peeks at each header first, plus one `recvmsg` for the first datagram. 0.036 cores over 140000 packets a second is about 260 ns a peek, more than the 110 ns of a loop that peeks at one socket. At the 50 to 100 cameras of a site it comes to 0.005 to 0.009 cores.

With frame bursts (`--sender-args "--fps 25 --iframe-every 25 --iframe-packets 300"`, 8 MiB buffers, 3 runs each, alternating, load average 3.0 to 5.1):

| Build | Runs | Windows | Windows with loss | maek CPU, cores (median, range) |
|---|---|---|---|---|
| main | 3 | 27600 | 0 | 0.312 (0.312–0.313) |
| this change | 3 | 27600 | 0 | 0.335 (0.332–0.343) |

That is 0.023 cores more, the same peek on each packet.

Two other designs were measured on the way. `recvmsg` for every datagram took 0.600 cores against main's 0.462, 2 runs each. Skipping the peek for the first datagram after the queue had held a single one cost nothing measurable, 0.459 against main's 0.457 with 5 runs each, and 0.325 against 0.311 with bursts. That datagram cannot follow a drop only while a full buffer takes two datagrams and every drop comes from a full buffer, and host-wide UDP memory pressure can drop with the buffer nearly empty. A drop it missed would count as the stream's loss again, so maek peeks at every header.

## Gotchas

- This host's `net.core.rmem_max` is 128 MB, so maek's 4 MiB request is granted in full (`socket_rb_bytes` shows 8388608). A stock Linux caps it at 212992, which the kernel doubles to 425984. Changing `rmem_max` needs root, and this host refuses unprivileged user namespaces, so a stock Linux is emulated by a build that asks for no more than it would grant. Make a scratch worktree (`git worktree add --detach <dir> HEAD`), run `sed -i 's/set_recv_buffer_size(RECEIVE_BUFFER)/set_recv_buffer_size(RECEIVE_BUFFER.min(212_992))/' crates/maek-core/src/collect/listener.rs` in it, and build it with its own target dir: `CARGO_TARGET_DIR=<dir>-target ~/.cargo/bin/cargo build --release -p maek`. Its sockets get exactly that buffer (`socket_rb_bytes` shows 425984), and it still compares the grant with the 4 MiB it means to ask for, so it warns as maek on a stock Linux does. Remove the worktree afterwards with `git worktree remove --force <dir>`. The tables above that predate receiver drops used `RECEIVE_BUFFER = 212_992` in `collect/udp.rs`, where the constant lived then. That gets the same buffer but cannot warn, since it asks for no more than it gets.
- `socket_rb_bytes` once listed `2097152` beside maek's buffers. That was a browser's connected UDP socket whose line followed one of maek's in `ss`, and the script now pairs each socket with its own memory line.
- The limit was not reached, so these numbers say "enough for 400", not where it stops. CPU grew about 0.1 core per 100 streams.
- Everything runs over loopback, where a burst arrives as fast as the sender can loop. A real NIC delivers a 300-packet burst over a few milliseconds at 1 Gbps and adds interrupt load, so loopback is the harsher case for bursts. A NIC is not measured here.
- 400 senders are 400 Python processes. Check `senders_sent_min` and the bitrate range before trusting a run: a starved sender shows up as low bitrate, not as loss.
- The script never touches the user's config or history, but it does bind many local ports. Do not run two at once.
