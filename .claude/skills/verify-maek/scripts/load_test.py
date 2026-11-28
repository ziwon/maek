#!/usr/bin/env python3
"""Load-test maek with many streams, and report what it cost and what it got wrong.

Verification fixture only. It starts N senders that lose nothing (rtp_send.py
for --kind rtp, fake_camera.py for --kind rtsp), runs one headless maek on
all of them, and reports:

  false loss   windows where maek reported loss > 0 (the senders drop nothing,
               so any loss is the receiver's own)
  bitrate      measured against rate * (12 + payload) * 8 / 1000
  cpu          maek's user + system time over the steady part, in cores
  drops        the kernel's UDP receive-buffer errors during the run
               (system-wide, from /proc/net/snmp)
  senders      packets each sender says it sent, against rate * seconds

maek runs with HOME and the XDG dirs pointed into --workdir, so it never
reads the user's config or history.

usage: load_test.py --bin target/release/maek --streams 100 --kind rtp
                    [--secs 30] [--rate 350] [--payload 1400] [--workdir DIR]
"""

import argparse
import json
import os
import re
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
WARMUP = 5
COOLDOWN = 3


def free_ports(count: int, kind: int) -> list[int]:
    held, ports = [], []
    for _ in range(count):
        sock = socket.socket(socket.AF_INET, kind)
        sock.bind(("127.0.0.1", 0))
        held.append(sock)
        ports.append(sock.getsockname()[1])
    for sock in held:
        sock.close()
    return ports


def udp_counters() -> dict[str, int]:
    lines = [line.split() for line in Path("/proc/net/snmp").read_text().splitlines() if line.startswith("Udp:")]
    return dict(zip(lines[0][1:], map(int, lines[1][1:])))


def cpu_seconds(pid: int) -> float:
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def status_field(pid: int, name: str) -> str:
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith(name + ":"):
            return " ".join(line.split()[1:])
    return "?"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", required=True, help="the maek binary to test (use a release build)")
    parser.add_argument("--streams", type=int, required=True)
    parser.add_argument("--kind", choices=["rtp", "rtsp"], default="rtp")
    parser.add_argument("--secs", type=int, default=30, help="how long the senders run")
    parser.add_argument("--rate", type=int, default=350, help="packets per second per stream")
    parser.add_argument("--payload", type=int, default=1400)
    parser.add_argument("--sender-args", default="",
                        help="extra rtp_send.py arguments, such as '--fps 25 --iframe-every 25 --iframe-packets 100'")
    parser.add_argument("--workdir", help="scratch dir (default: a new temp dir)")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    work = Path(args.workdir or tempfile.mkdtemp(prefix="maek-load-"))
    work.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, HOME=str(work / "home"), XDG_CONFIG_HOME=str(work / "config"),
               XDG_STATE_HOME=str(work / "state"), XDG_DATA_HOME=str(work / "data"),
               XDG_CACHE_HOME=str(work / "cache"))
    expected_kbps = args.rate * (12 + args.payload) * 8 / 1000
    fixtures: list[subprocess.Popen] = []
    maek = None
    try:
        if args.kind == "rtp":
            ports = free_ports(args.streams, socket.SOCK_DGRAM)
            urls = [f"rtp://127.0.0.1:{port}" for port in ports]
        else:
            for index in range(args.streams):
                port_file = work / f"cam{index}.port"
                port_file.unlink(missing_ok=True)
                fixtures.append(subprocess.Popen(
                    [sys.executable, "-I", str(SCRIPTS / "fake_camera.py"), "--mode", "open",
                     "--rate", str(args.rate), "--payload", str(args.payload),
                     "--port-file", str(port_file)],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
            deadline = time.monotonic() + 30
            while not all((work / f"cam{i}.port").exists() and (work / f"cam{i}.port").read_text().strip()
                          for i in range(args.streams)):
                if time.monotonic() > deadline:
                    raise SystemExit("cameras did not start")
                time.sleep(0.1)
            urls = [f"rtsp://127.0.0.1:{(work / f'cam{i}.port').read_text().strip()}/live"
                    for i in range(args.streams)]

        config = work / "load.toml"
        config.write_text("interval = 1.0\n" + "".join(
            f'[[streams]]\nname = "s{index:03}"\nurl = "{url}"\n' for index, url in enumerate(urls)))
        out = open(work / "maek.stdout", "w")
        err = open(work / "maek.stderr", "w")
        maek = subprocess.Popen([str(Path(args.bin).resolve()), "--headless", "--no-history", "-c", str(config)],
                                stdout=out, stderr=err, env=env, cwd=work)
        time.sleep(1.0)

        sender_logs = []
        if args.kind == "rtp":
            for index, port in enumerate(ports):
                log = open(work / f"send{index}.log", "w")
                sender_logs.append(work / f"send{index}.log")
                fixtures.append(subprocess.Popen(
                    [sys.executable, "-I", str(SCRIPTS / "rtp_send.py"), "--port", str(port),
                     "--rate", str(args.rate), "--payload", str(args.payload),
                     "--duration", str(args.secs), "--ssrc", str(0x10000 + index), *args.sender_args.split()],
                    stdout=log, stderr=subprocess.STDOUT))
        started = time.monotonic()

        time.sleep(WARMUP)
        udp_before, cpu_before, wall_before = udp_counters(), cpu_seconds(maek.pid), time.monotonic()
        # ss prints each socket on one line and its memory on the next.
        sockets = subprocess.run(["ss", "-u", "-a", "-n", "-m", "-p"], capture_output=True, text=True).stdout.splitlines()
        granted = sorted({size for socket, memory in zip(sockets, sockets[1:]) if f"pid={maek.pid}," in socket
                          for size in re.findall(r"rb(\d+)", memory)})
        time.sleep(max(args.secs - WARMUP - COOLDOWN, 1))
        udp_after, cpu_after, wall_after = udp_counters(), cpu_seconds(maek.pid), time.monotonic()
        threads, rss = status_field(maek.pid, "Threads"), status_field(maek.pid, "VmRSS")

        if args.kind == "rtp":
            for fixture in fixtures:
                fixture.wait(timeout=args.secs + 20)
        maek.send_signal(signal.SIGTERM)
        maek.wait(timeout=20)
        out.close()
        err.close()
    finally:
        for fixture in fixtures:
            if fixture.poll() is None:
                fixture.terminate()
        if maek is not None and maek.poll() is None:
            maek.kill()

    pattern = re.compile(r"^(s\d+) (\w+) (?:bitrate=(\d+)kbps loss=([\d.]+)% jitter=([\d.]+)ms)?(.*)$")
    per_stream: dict[str, list[tuple[str, float, float, float, str]]] = {}
    for line in (work / "maek.stdout").read_text().splitlines():
        match = pattern.match(line)
        if match:
            name, health, kbps, loss, jitter, rest = match.groups()
            per_stream.setdefault(name, []).append(
                (health, float(kbps or 0), float(loss or 0), float(jitter or 0), rest.strip()))
    windows, lossy, not_healthy, bitrates, jitters, max_loss = 0, 0, {}, [], [], 0.0
    for name, rows in per_stream.items():
        # Each stream prints one line per second: drop the partial windows at both ends.
        for health, kbps, loss, jitter, rest in rows[WARMUP:len(rows) - COOLDOWN]:
            windows += 1
            if health != "healthy":
                key = f"{health} {rest}".strip() if not kbps else health
                not_healthy[key] = not_healthy.get(key, 0) + 1
            if kbps:
                bitrates.append(kbps)
                jitters.append(jitter)
                if loss > 0:
                    lossy += 1
                    max_loss = max(max_loss, loss)

    sent = []
    for log in sender_logs:
        match = re.search(r"DONE sent=(\d+)", log.read_text())
        sent.append(int(match.group(1)) if match else 0)

    result = {
        "kind": args.kind, "streams": args.streams, "secs": args.secs, "sender_args": args.sender_args,
        "pps_per_stream": args.rate, "expected_kbps": round(expected_kbps, 1),
        "streams_reporting": len(per_stream), "steady_windows": windows,
        "windows_with_loss": lossy, "max_loss_pct": max_loss, "not_healthy": not_healthy,
        "bitrate_kbps_median": statistics.median(bitrates) if bitrates else None,
        "bitrate_kbps_min": min(bitrates) if bitrates else None,
        "bitrate_kbps_max": max(bitrates) if bitrates else None,
        "jitter_ms_max": max(jitters) if jitters else None,
        "maek_cpu_cores": round((cpu_after - cpu_before) / (wall_after - wall_before), 3),
        "maek_threads": threads, "maek_rss": rss, "socket_rb_bytes": granted,
        "udp_rcvbuf_errors": udp_after["RcvbufErrors"] - udp_before["RcvbufErrors"],
        "udp_in_errors": udp_after["InErrors"] - udp_before["InErrors"],
        "senders_sent_min": min(sent) if sent else None,
        "senders_sent_expected": args.rate * args.secs if sent else None,
        "maek_exit": maek.returncode, "stderr_lines": len((work / "maek.stderr").read_text().splitlines()),
        "workdir": str(work),
    }
    if args.json:
        print(json.dumps(result))
    else:
        for key, value in result.items():
            print(f"{key:24} {value}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
