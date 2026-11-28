#!/usr/bin/env python3
"""A fake RTSP camera, to drive maek's rtsp:// and rtsps:// collector.

Verification fixture only. It speaks enough RTSP/1.0 for DESCRIBE, SETUP,
PLAY, OPTIONS, GET_PARAMETER and TEARDOWN, then streams synthetic RTP,
interleaved on the connection or, with --transport udp, to the UDP ports
the client offered. The SDP lists an audio track before the video track, so
a client that measures "the first video track" has to pick the second m=
line.

With --tls it speaks RTSP over TLS (rtsps://), with the certificate and key
in --cert and --key. maekctl passes a self-signed one for 127.0.0.1 and
localhost. Each connection logs a "tls" event with the protocol version and
cipher, or a "tls-failed" event with OpenSSL's reason, such as the alert a
client sent when it refused the certificate.

Modes:
  open           no auth, streams after PLAY
  auth           Digest (MD5) auth for user "admin", password "secret"
  reject         answers every DESCRIBE with 401, whatever the credentials
  not-found      DESCRIBE -> 404
  not-rtsp       answers anything with an HTTP/1.1 response
  no-media       DESCRIBE -> 200 with an SDP that has no m= line
  setup-refused  SETUP -> 461 Unsupported Transport
  silent         PLAY succeeds but no packet is ever sent

Every request is logged to --log as one JSON object per line. The raw
Authorization header is never logged, only whether it verified.
"""

import argparse
import errno
import hashlib
import json
import re
import secrets
import select
import socket
import socketserver
import ssl
import struct
import sys
import threading
import time

MODES = ["open", "auth", "reject", "not-found", "not-rtsp", "no-media", "setup-refused", "silent"]
USER, PASSWORD, REALM = "admin", "secret", "maek-verify"
SSRC = 0x63616D31

SDP = (
    "v=0\r\n"
    "o=- 0 0 IN IP4 127.0.0.1\r\n"
    "s=maek-verify fake camera\r\n"
    "t=0 0\r\n"
    "m=audio 0 RTP/AVP 0\r\n"
    "a=control:trackID=1\r\n"
    "m=video 0 RTP/AVP 96\r\n"
    "a=rtpmap:96 H264/90000\r\n"
    "a=control:trackID=0\r\n"
)


def md5(text: str) -> str:
    return hashlib.md5(text.encode()).hexdigest()


def digest_ok(header: str, method: str, nonce: str) -> bool:
    if not header.lower().startswith("digest "):
        return False
    params = {}
    for key, _whole, quoted, bare in re.findall(r'(\w+)=("([^"]*)"|([^,\s]*))', header[7:]):
        params[key.lower()] = quoted if quoted else bare
    if params.get("username") != USER or params.get("nonce") != nonce:
        return False
    ha1 = md5(f"{USER}:{REALM}:{PASSWORD}")
    ha2 = md5(f"{method}:{params.get('uri', '')}")
    if params.get("qop"):
        expected = md5(f"{ha1}:{nonce}:{params.get('nc', '')}:{params.get('cnonce', '')}:{params['qop']}:{ha2}")
    else:
        expected = md5(f"{ha1}:{nonce}:{ha2}")
    return params.get("response") == expected


class Camera(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self, address, options):
        super().__init__(address, Handler)
        self.options = options
        self.log_lock = threading.Lock()
        self.log_file = open(options.log, "a", buffering=1) if options.log else None
        self.tls = None
        if options.tls:
            self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            self.tls.load_cert_chain(options.cert, options.key)

    def log(self, entry: dict) -> None:
        entry = {"t": round(time.time(), 3), **entry}
        line = json.dumps(entry, sort_keys=True)
        with self.log_lock:
            if self.log_file:
                self.log_file.write(line + "\n")
            print(line, flush=True)


class Handler(socketserver.BaseRequestHandler):
    def setup(self):
        self.conn: socket.socket = self.request
        self.conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        # One SSL object must never read and write at once, so over TLS this
        # also guards reads.
        self.conn_lock = threading.Lock()
        self.stop = threading.Event()
        self.nonce = secrets.token_hex(8)
        self.channel = 0
        self.udp = None
        self.session = None
        self.streaming = False
        self.buffer = b""

    def finish(self):
        self.stop.set()
        if self.conn is not self.request:
            self.conn.close()
        if self.udp:
            for sock in self.udp:
                sock.close()

    def setup_udp(self, even: int, odd: int) -> str:
        local = self.conn.getsockname()[0]
        for _ in range(32):
            first = socket.socket(self.conn.family, socket.SOCK_DGRAM)
            other = socket.socket(self.conn.family, socket.SOCK_DGRAM)
            try:
                first.bind((local, 0))
                port = first.getsockname()[1]
                other.bind((local, port ^ 1))
                rtp, rtcp = (first, other) if port % 2 == 0 else (other, first)
                rtp.connect((self.client_address[0], even))
                rtcp.connect((self.client_address[0], odd))
            except OSError as error:
                first.close()
                other.close()
                if error.errno == errno.EADDRINUSE:
                    continue
                raise
            self.udp = rtp, rtcp
            return (f"RTP/AVP;unicast;client_port={even}-{odd};server_port="
                    f"{rtp.getsockname()[1]}-{rtcp.getsockname()[1]};ssrc={SSRC:08X}")
        raise OSError(errno.EADDRINUSE, "no RTP/RTCP port pair available")

    def send(self, data: bytes) -> bool:
        try:
            with self.conn_lock:
                self.conn.sendall(data)
            return True
        except OSError:
            self.stop.set()
            return False

    def read_more(self) -> bool:
        try:
            if self.conn is self.request:
                chunk = self.conn.recv(16384)
            else:
                # The streaming thread writes while this one waits for a
                # request, so wait outside the lock.
                while not self.conn.pending() and not select.select([self.conn], [], [], 0.5)[0]:
                    if self.stop.is_set():
                        return False
                with self.conn_lock:
                    chunk = self.conn.recv(16384)
        except OSError:
            return False
        if not chunk:
            return False
        self.buffer += chunk
        return True

    def next_request(self):
        while True:
            # Skip interleaved binary frames a client may send (RTCP).
            while self.buffer.startswith(b"$"):
                if len(self.buffer) < 4 and not self.read_more():
                    return None
                if len(self.buffer) < 4:
                    continue
                length = struct.unpack("!H", self.buffer[2:4])[0]
                while len(self.buffer) < 4 + length:
                    if not self.read_more():
                        return None
                self.buffer = self.buffer[4 + length:]
            if b"\r\n\r\n" in self.buffer:
                break
            if not self.read_more():
                return None
        head, self.buffer = self.buffer.split(b"\r\n\r\n", 1)
        lines = head.decode("latin-1").split("\r\n")
        parts = lines[0].split(" ")
        method = parts[0] if parts else ""
        uri = parts[1] if len(parts) > 1 else ""
        headers = {}
        for line in lines[1:]:
            name, _, value = line.partition(":")
            headers[name.strip().lower()] = value.strip()
        length = int(headers.get("content-length", "0") or 0)
        while len(self.buffer) < length:
            if not self.read_more():
                return None
        self.buffer = self.buffer[length:]
        return method, uri, headers

    def reply(self, cseq: str, status: str, headers: str = "", body: str = "") -> None:
        self.send(
            f"RTSP/1.0 {status}\r\nCSeq: {cseq}\r\nServer: maek-verify-camera\r\n{headers}"
            f"Content-Length: {len(body)}\r\n\r\n{body}".encode()
        )

    def handle(self):
        options = self.server.options
        mode = options.mode
        peer = self.client_address[1]
        self.server.log({"event": "connect", "peer": peer, "mode": mode})
        if self.server.tls:
            self.conn.settimeout(10)
            try:
                self.conn = self.server.tls.wrap_socket(self.conn, server_side=True)
            except OSError as error:
                reason = getattr(error, "reason", None) or str(error)
                self.server.log({"event": "tls-failed", "peer": peer, "error": reason})
                return
            self.conn.settimeout(None)
            self.server.log({"event": "tls", "peer": peer, "version": self.conn.version(),
                             "cipher": self.conn.cipher()[0]})
        while not self.stop.is_set():
            request = self.next_request()
            if request is None:
                break
            method, uri, headers = request
            cseq = headers.get("cseq", "0")
            authorization = headers.get("authorization", "")
            auth = "none"
            if authorization:
                auth = "digest-ok" if digest_ok(authorization, method, self.nonce) else "bad"
            status = self.respond(mode, method, uri, headers, cseq, auth)
            self.server.log({
                "event": "request", "peer": peer, "method": method, "uri": uri, "cseq": cseq,
                "user_agent": headers.get("user-agent", ""), "transport": headers.get("transport", ""),
                "auth": auth, "status": status,
            })
        self.server.log({"event": "disconnect", "peer": peer})

    def respond(self, mode, method, uri, headers, cseq, auth) -> str:
        if mode == "not-rtsp":
            self.send(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            return "HTTP 400"
        challenge = f'WWW-Authenticate: Digest realm="{REALM}", nonce="{self.nonce}"\r\n'
        if mode == "reject" and method == "DESCRIBE":
            self.reply(cseq, "401 Unauthorized", challenge)
            return "401"
        if mode == "auth" and method != "OPTIONS" and auth != "digest-ok":
            self.reply(cseq, "401 Unauthorized", challenge)
            return "401"
        if method == "OPTIONS":
            self.reply(cseq, "200 OK", "Public: OPTIONS, DESCRIBE, SETUP, PLAY, GET_PARAMETER, TEARDOWN\r\n"
                       + (f"Session: {self.session}\r\n" if self.session else ""))
            return "200"
        if method == "DESCRIBE":
            if mode == "not-found":
                self.reply(cseq, "404 Not Found")
                return "404"
            body = "v=0\r\n" if mode == "no-media" else SDP
            base = uri if uri.endswith("/") else uri + "/"
            self.reply(cseq, "200 OK", f"Content-Type: application/sdp\r\nContent-Base: {base}\r\n", body)
            return "200"
        if method == "SETUP":
            transport = headers.get("transport", "")
            selected = None
            if mode != "setup-refused" and self.server.options.transport == "udp":
                match = re.fullmatch(r"RTP/AVP;unicast;client_port=(\d+)-(\d+)", transport, re.I)
                if match:
                    even, odd = map(int, match.groups())
                    if 0 < even < odd <= 65535 and even % 2 == 0 and odd == even + 1:
                        selected = self.setup_udp(even, odd)
            elif mode != "setup-refused" and "TCP" in transport.upper():
                match = re.search(r"interleaved=(\d+)(?:-(\d+))?", transport)
                self.channel = int(match.group(1)) if match else 0
                selected = f"RTP/AVP/TCP;unicast;interleaved={self.channel}-{self.channel + 1}"
            if selected is None:
                self.reply(cseq, "461 Unsupported Transport")
                return "461"
            self.session = secrets.token_hex(4)
            self.reply(cseq, "200 OK",
                       f"Session: {self.session};timeout={self.server.options.session_timeout}\r\n"
                       f"Transport: {selected}\r\n")
            return "200"
        if method == "PLAY":
            if not self.session:
                self.reply(cseq, "455 Method Not Valid in This State")
                return "455"
            self.reply(cseq, "200 OK", f"Session: {self.session}\r\nRange: npt=0.000-\r\n")
            if mode != "silent" and not self.streaming:
                self.streaming = True
                threading.Thread(target=self.stream, daemon=True).start()
            return "200"
        if method == "GET_PARAMETER":
            self.reply(cseq, "200 OK", f"Session: {self.session}\r\n" if self.session else "")
            return "200"
        if method == "TEARDOWN":
            self.reply(cseq, "200 OK")
            self.stop.set()
            return "200"
        self.reply(cseq, "501 Not Implemented")
        return "501"

    def stream(self):
        options = self.server.options
        filler = b"\xab" * options.payload
        start = time.monotonic()
        index = 0
        while not self.stop.is_set():
            due = start + index / options.rate
            delay = due - time.monotonic()
            if delay > 0:
                time.sleep(delay)
            number = index
            index += 1
            if options.drop_every and number % options.drop_every == options.drop_every - 1:
                continue
            marker = number % options.frame_every == options.frame_every - 1
            timestamp = int(number * 90_000 / options.rate) & 0xFFFFFFFF
            packet = struct.pack("!BBHII", 0x80, (0x80 if marker else 0) | 96, number & 0xFFFF, timestamp, SSRC)
            packet += filler
            if self.udp:
                try:
                    self.udp[0].send(packet)
                    if index % 50 == 0:
                        self.udp[1].send(struct.pack("!BBHI", 0x80, 201, 1, SSRC))
                except OSError:
                    return
                continue
            frame = b"$" + bytes([self.channel]) + struct.pack("!H", len(packet)) + packet
            if index % 50 == 0:
                # A frame on the RTCP channel, which a client must not count as media.
                frame += b"$" + bytes([self.channel + 1]) + struct.pack("!H", 4) + b"junk"
            if not self.send(frame):
                return


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0],
                                     formatter_class=argparse.RawDescriptionHelpFormatter, epilog=__doc__)
    parser.add_argument("--mode", choices=MODES, default="open")
    parser.add_argument("--transport", choices=("tcp", "udp"), default="tcp",
                        help="tcp (default): RTP interleaved on the RTSP connection; udp: RTP and RTCP "
                             "to the client_port pair SETUP offers, from a server_port pair. "
                             "SETUP asking for the other one gets 461")
    parser.add_argument("--tls", action="store_true",
                        help="speak RTSP over TLS (rtsps://) with --cert and --key; maekctl passes a "
                             "self-signed certificate for 127.0.0.1 and localhost")
    parser.add_argument("--cert", help="with --tls: the certificate chain, PEM")
    parser.add_argument("--key", help="with --tls: the certificate's private key, PEM")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=0, help="0 picks a free port")
    parser.add_argument("--port-file", help="write the bound port here once listening")
    parser.add_argument("--log", help="append one JSON line per request here")
    parser.add_argument("--rate", type=float, default=200.0, help="RTP packets per second (default 200)")
    parser.add_argument("--payload", type=int, default=1000, help="payload bytes per packet (default 1000)")
    parser.add_argument("--frame-every", type=int, default=8, help="marker bit every Nth packet: fps = rate/N")
    parser.add_argument("--drop-every", type=int, default=0, help="skip every Nth sequence number, N >= 2")
    parser.add_argument("--session-timeout", type=int, default=60, help="seconds advertised in the Session header")
    options = parser.parse_args()
    if options.drop_every == 1:
        parser.error("--drop-every 1 would drop everything; use N >= 2")
    if options.tls and not (options.cert and options.key):
        parser.error("--tls needs --cert and --key")

    server = Camera((options.host, options.port), options)
    port = server.server_address[1]
    if options.port_file:
        with open(options.port_file, "w") as handle:
            handle.write(f"{port}\n")
    scheme = "rtsps" if options.tls else "rtsp"
    print(f"READY fake_camera mode={options.mode} {scheme}://{options.host}:{port}/live", flush=True)
    try:
        server.serve_forever(poll_interval=0.2)
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
