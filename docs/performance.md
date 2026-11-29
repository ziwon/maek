# Performance

This page covers the packets the host itself drops before maek reads them, and what a load test measured.

## Packets this host drops

The kernel holds what arrives for an `rtp://` stream, or for an RTSP stream over UDP, in a receive buffer until maek reads it, and drops what does not fit. A camera's burst can overflow it, and so can maek falling behind. The network delivered those packets, so their gap is not the stream's loss.

On Linux the kernel counts the packets it drops at each socket, and maek reads that count with the packets. An interval in which the kernel dropped packets at a stream's socket reads `unmeasured receiver dropped packets`, with no numbers, and the next interval measures only its own packets. Like any unmeasured interval, history counts it, and it alerts with the default `notify`. Other systems keep no such count, so there maek counts those packets as the stream's loss.

RTSP over TCP, `--demo` and a capture bind no such socket, and never warn.

## The receive buffer warning

maek asks for a 4 MiB receive buffer for each such socket. When the first stream that listens on UDP starts, maek checks what the kernel granted. If it is less:

- `--headless` prints one line on stderr.
- The TUI shows the line in red above the help line.
- `GET /v1/status` gives it under `receive_buffer`.

```console
$ maek --headless rtp://239.1.1.1:5004
warning: the kernel granted 208 KB of the 4096 KB receive buffer maek asks for, so bursts may be dropped here; raise net.core.rmem_max to 4194304
```

A stock Linux grants 212992 bytes, and an I-frame of 300 packets overflows that. To raise the limit now, and after a reboot:

```console
$ sudo sysctl -w net.core.rmem_max=4194304
$ echo 'net.core.rmem_max = 4194304' | sudo tee /etc/sysctl.d/90-maek.conf
```

On systems other than Linux, the warning gives no `net.core.rmem_max` advice.

## Load test

A load test ran a release build of maek in `--headless` mode with many streams over loopback, with senders that drop nothing, so any loss it reports is maek's own. Each stream was 350 packets/s of 1412 bytes (3.95 Mbps), for 30 s, on a 24-core host. [The load recipe](../.claude/skills/verify-maek/features/load.md) has the method, the script, and every table.

On 2026-11-28, with an 8 MiB socket buffer:

| Streams | Kind | Runs | Windows with loss | maek CPU, cores (median) |
|---|---|---|---|---|
| 50 | `rtp://` | 5 | 0 of 5750 | 0.112 |
| 100 | `rtp://` | 5 | 0 of 11500 | 0.172 |
| 200 | `rtp://` | 3 | 0 of 13800 | 0.264 |
| 400 | `rtp://` | 3 | 0 of 27600 | 0.466 |
| 50 | `rtsp://` over TCP | 3 | 0 of 3000 | 0.125 |
| 100 | `rtsp://` over TCP | 3 | 0 of 5900 | 0.201 |

Every stream reported a bitrate between 3931 and 3976 kbps, against 3953.6 kbps sent. Memory stayed under 16 MB.

Reading the kernel's drop count, added on 2026-11-29, costs one more syscall per datagram. At 400 `rtp://` streams, maek's CPU went from 0.460 to 0.496 cores (8 %, 5 runs each). At the 50 to 100 cameras of a site, that comes to 0.005 to 0.009 cores.

With frame bursts of 300 packets on a stock Linux socket buffer of 416 KB, the kernel drops packets at maek's sockets. Before maek read the drop count, 100 streams showed false loss of up to 33.14 % in 20 of 2300 windows. With it, 3 runs of 100 streams showed loss in none of 6900 windows. 44 windows read `unmeasured receiver dropped packets`, and maek printed the warning once in each run.

### What the load test did not measure

- It ran over loopback, where a burst arrives as fast as the sender can loop. A real network card spreads a 300-packet burst over a few milliseconds at 1 Gbps and adds interrupt load. So loopback is the harsher case for bursts, but no network card was measured.
- It did not find maek's limit. The numbers say maek handles 400 streams, not where it stops. CPU grew about 0.1 core per 100 streams.
- The host's `net.core.rmem_max` is 128 MB. A stock Linux was emulated by a build that asks for no more than 212992 bytes.
- The host ran other work, with a load average of 2.4 to 6.6.
- The 400 senders were Python processes. A starved sender shows as low bitrate, which the bitrate range rules out for these runs.
