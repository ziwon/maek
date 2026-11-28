#!/usr/bin/env python3
"""A webhook receiver, to catch the alerts maek sends.

Verification fixture only. It answers every POST, on any path, with --status
(default 204) after --delay seconds (default 0), and logs each one to --log
as one JSON object per line: the time it arrived, the path, the
Content-Type, and the body, parsed when it is JSON. Any other method gets
405 and is logged the same way.
"""

import argparse
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Sink(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, address, options):
        super().__init__(address, Handler)
        self.options = options
        self.log_lock = threading.Lock()
        self.log_file = open(options.log, "a", buffering=1) if options.log else None

    def log(self, entry: dict) -> None:
        line = json.dumps({"t": round(time.time(), 3), **entry}, sort_keys=True, ensure_ascii=False)
        with self.log_lock:
            if self.log_file:
                self.log_file.write(line + "\n")
            print(line, flush=True)


class Handler(BaseHTTPRequestHandler):
    server: Sink

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length).decode("utf-8", "replace")
        try:
            body = json.loads(raw)
        except ValueError:
            body = raw
        status = self.server.options.status
        arrived = round(time.time(), 3)
        time.sleep(self.server.options.delay)
        self.server.log({"t": arrived, "method": "POST", "path": self.path,
                         "content_type": self.headers.get("Content-Type"), "body": body, "status": status})
        self.send_response(status)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def refuse(self):
        self.server.log({"method": self.command, "path": self.path, "status": 405})
        self.send_response(405)
        self.send_header("Content-Length", "0")
        self.end_headers()

    do_GET = do_PUT = do_DELETE = refuse

    def log_message(self, format, *args):
        pass


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=0, help="0 picks a free port")
    parser.add_argument("--port-file", help="write the bound port here once listening")
    parser.add_argument("--log", help="append one JSON line per request here")
    parser.add_argument("--status", type=int, default=204, help="the status every POST gets (default 204)")
    parser.add_argument("--delay", type=float, default=0.0, help="seconds to wait before answering a POST")
    options = parser.parse_args()

    server = Sink((options.host, options.port), options)
    port = server.server_address[1]
    if options.port_file:
        with open(options.port_file, "w") as handle:
            handle.write(f"{port}\n")
    print(f"READY webhook_sink http://{options.host}:{port}/ status={options.status} delay={options.delay}",
          flush=True)
    try:
        server.serve_forever(poll_interval=0.2)
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
