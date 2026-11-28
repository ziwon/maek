# RTSP session

For `rtsp://[user:password@]host[:port]/path`, maek holds one RTSP session open, with RTP interleaved on the connection (TCP, the default) or sent to a UDP port pair of maek's (`transport = "udp"`, `--rtsp-transport udp`, or `"transport": "udp"` in an API POST). Over TCP, loss shows only the gaps the server made. Over UDP it also shows what the network lost. It sends DESCRIBE, SETUP of the first video track, and PLAY, then reports bitrate, loss, jitter, and fps for each interval. It answers Digest or Basic challenges with the URL's credentials. Every failure becomes a stated reason: unmeasured when the server answers but gives no media (`credentials required`, `credentials rejected`, `no media track`, `setup refused`, `no packets`), down when it cannot be reached (`connection failed`, `not an RTSP server`, `server answered <status>`, `timed out`). `rtsps://` is refused at startup.

## Sub-features

- `rtsp-measure` reports bitrate, loss, jitter, and fps from an open camera.
- `rtsp-video-track` sets up the video track even when audio is listed first.
- `rtsp-auth` authenticates with Digest credentials from the URL.
- `rtsp-auth-missing` reports `unmeasured credentials required` when the URL has no credentials.
- `rtsp-auth-rejected` reports `unmeasured credentials rejected` for a wrong password, or for a camera that rejects everyone.
- `rtsp-server-errors` reports `down server answered 404`, `down not an RTSP server`, and `down connection failed`.
- `rtsp-no-media` reports `unmeasured no media track`, `unmeasured setup refused`, and `unmeasured no packets`.
- `rtsp-loss` reports sequence gaps in the server's stream as loss.
- `rtsp-no-credentials-shown` keeps credentials out of every name and line.
- `rtsps-refused` refuses `rtsps://` at startup.
- `rtsp-udp` sets up the video track with `client_port=<even>-<odd>` and measures the RTP sent there, `--drop-every` included, as `loss=5.00%`.
- `rtsp-udp-refused` reports `unmeasured setup refused` when the server refuses the transport asked for (461), in either direction, and never retries with the other one. A silent UDP server reports `unmeasured no packets`.
- `rtsp-transport-default` gives `--rtsp-transport` to every RTSP stream that names no transport: command-line URLs, config streams without `transport`, and streams added from the TUI's add line or `POST /v1/streams`.
- `rtsp-transport-errors` refuses `transport` on an `rtp://` stream (exit 1, or `422` from the API), and a value other than `tcp` or `udp` (exit 1 with line and column, exit 2 for the flag, `400` from the API).
- `rtsp-udp-ports` closes a UDP stream's port pair when it is paused, and binds a new pair when it is resumed.
- `rtsp-udp-interop` reads a real server (mediamtx) over UDP.

## How to get to it (user POV)

- Run `maek rtsp://user:pass@camera/path`, in the TUI or with `--headless`.
- List the URL under `[[streams]]` in a config file, with an optional `name` and `transport = "tcp"` or `"udp"`.
- Pass `--rtsp-transport udp` to make UDP the transport of every RTSP stream that names none.
- `POST /v1/streams` with `{"url": …, "transport": "udp"}` (`features/api.md`).

## Driving it with maekctl

Preconditions:

- The baseline from `README.md` holds.
- Cameras come from `maekctl fixture camera NAME -- --mode MODE`. `maekctl fixture port NAME` prints the port, and the camera serves any path.

- **Measure an open camera.** Run `maekctl fixture camera open -- --mode open; C=$(maekctl fixture port open); maekctl cli rtsp-open --lines 3 --secs 10 -- --headless --interval 0.5 rtsp://127.0.0.1:$C/live`. Exit `0`. The lines read `rtsp://127.0.0.1:<C>/live healthy bitrate=1619kbps loss=0.00% jitter=0.…ms fps=…`, with fps 24.0 or 26.0 (25 frames/s counted in 0.5 s windows). The first window can read 1635 kbps.
- **Requests on the wire.** Read `target/verify/current/evidence/fixture-open.requests.jsonl`. It shows `DESCRIBE rtsp://127.0.0.1:<C>/live` → `200`, then `SETUP …/live/trackID=0` (the video track, the second `m=` line) with transport `RTP/AVP/TCP;unicast;interleaved=0-1` → `200`, then `PLAY …/live/` → `200`. Each has `user_agent` `maek/0.1.0`. Stop the camera with `maekctl fixture stop open`.
- **Loss.** Run `maekctl fixture camera lossy -- --mode open --drop-every 20; C=$(maekctl fixture port lossy); maekctl cli rtsp-lossy --lines 3 --secs 10 -- --headless --interval 0.5 rtsp://127.0.0.1:$C/live`. Lines 2 and 3 read `degraded bitrate=1538kbps loss=5.00% … fps=20.0`. Every fifth frame marker falls on a dropped packet, so fps drops to 20 as well.
- **Every reason at once.** Start one camera for each mode: `for m in auth reject not-found not-rtsp no-media setup-refused silent; do maekctl fixture camera $m -- --mode $m; done`. Then write the config, closing it with `EOF` on its own line:

  ```
  p() { maekctl fixture port $1; }; X=$(maekctl port); maekctl config cameras <<EOF
  interval = 0.5
  [[streams]]
  name = "locked-good"
  url = "rtsp://admin:secret@127.0.0.1:$(p auth)/live"
  [[streams]]
  name = "locked-nocreds"
  url = "rtsp://127.0.0.1:$(p auth)/live?nocreds"
  [[streams]]
  name = "locked-wrongpw"
  url = "rtsp://admin:hunter2@127.0.0.1:$(p auth)/live?wrong"
  [[streams]]
  name = "rejects-all"
  url = "rtsp://admin:secret@127.0.0.1:$(p reject)/live"
  [[streams]]
  name = "not-found"
  url = "rtsp://127.0.0.1:$(p not-found)/live"
  [[streams]]
  name = "not-rtsp"
  url = "rtsp://127.0.0.1:$(p not-rtsp)/live"
  [[streams]]
  name = "no-media"
  url = "rtsp://127.0.0.1:$(p no-media)/live"
  [[streams]]
  name = "setup-refused"
  url = "rtsp://127.0.0.1:$(p setup-refused)/live"
  [[streams]]
  name = "silent"
  url = "rtsp://127.0.0.1:$(p silent)/live"
  [[streams]]
  name = "closed-port"
  url = "rtsp://127.0.0.1:$X/live"
  EOF
  ```

  Run `maekctl cli rtsp-modes --secs 4 -- --headless -c target/verify/current/scratch/cameras.toml`. Exit `124`. `sort -s -u -k1,1 target/verify/current/evidence/rtsp-modes.stdout` gives exactly:

  ```
  closed-port down connection failed
  locked-good healthy bitrate=…kbps loss=0.00% jitter=…ms fps=…
  locked-nocreds unmeasured credentials required
  locked-wrongpw unmeasured credentials rejected
  no-media unmeasured no media track
  not-found down server answered 404
  not-rtsp down not an RTSP server
  rejects-all unmeasured credentials rejected
  setup-refused unmeasured setup refused
  silent unmeasured no packets
  ```

- **Auth on the wire.** In `fixture-auth.requests.jsonl`, the `locked-good` connection shows `DESCRIBE` with `auth` `none` → `401`, then `DESCRIBE` with `digest-ok` → `200`, and `SETUP` and `PLAY` with `digest-ok`. The `?wrong` URI shows `DESCRIBE` `bad` → `401`. No URI contains `admin:` or `secret`.
- **No credentials shown.** `grep -E 'secret|hunter2' target/verify/current/evidence/rtsp-modes.stdout target/verify/current/evidence/rtsp-modes.stderr` finds nothing.
- **rtsps refused.** Run `maekctl cli rtsps --secs 5 -- --headless rtsps://admin:secret@cam.local/s`. Exit `1`. stderr is `Error: rtsps://cam.local/s: rtsps:// (RTSP over TLS) is not supported yet`, with no credentials.
- **Real server, open.** Start mediamtx and publish H.264 + AAC to it: `docker run -d --rm --name maek-interop -p 127.0.0.1:18554:8554 bluenviron/mediamtx:1`, then `setsid ffmpeg -hide_banner -loglevel error -re -f lavfi -i testsrc=size=640x360:rate=25 -f lavfi -i sine=frequency=440:sample_rate=48000 -c:v libx264 -preset veryfast -tune zerolatency -g 25 -b:v 1000k -c:a aac -b:a 64k -f rtsp -rtsp_transport tcp rtsp://127.0.0.1:18554/cam -t 40 >/dev/null 2>&1 &`. After 3 s, run `maekctl cli interop --lines 6 --secs 15 -- --headless --interval 1 rtsp://127.0.0.1:18554/cam rtsp://127.0.0.1:18554/missing`. The `cam` lines read `healthy bitrate=7…kbps loss=0.00% jitter=…ms fps=25.0`, and `missing` reads `down server answered 404`. `docker logs maek-interop` shows `is reading from path 'cam', with TCP, 1 track (H264)`, so maek set up the video track out of two.
- **Real server, Digest.** Run `docker run -d --rm --name maek-interop-digest -p 127.0.0.1:18555:8554 -v "$PWD/.claude/skills/verify-maek/scripts/mediamtx-digest.yml:/mediamtx.yml:ro" bluenviron/mediamtx:1`, and publish as above to `'rtsp://pub:pubpass@127.0.0.1:18555/cam'`. Then run `maekctl cli interop-digest --secs 6 -- --headless --interval 1 'rtsp://viewer:secret@127.0.0.1:18555/cam' 'rtsp://127.0.0.1:18555/cam?nocreds' 'rtsp://viewer:wrong@127.0.0.1:18555/cam?wrong'`. `sort -s -u -k1,1` of its stdout gives `healthy … fps=25.0`, `unmeasured credentials required`, and `unmeasured credentials rejected`, with no `secret` in stdout. Stop both containers with `docker stop maek-interop maek-interop-digest`. ffmpeg exits on its own after 40 s.
- **UDP loss.** Run `maekctl fixture camera udplossy -- --mode open --transport udp --drop-every 20; C=$(maekctl fixture port udplossy); maekctl cli rtsp-udp-lossy --lines 4 --secs 10 -- --headless --interval 0.5 --rtsp-transport udp rtsp://127.0.0.1:$C/live`. Exit `0`. Observed:

  ```
  rtsp://127.0.0.1:23111/live degraded bitrate=1554kbps loss=4.95% jitter=0.0ms fps=20.0
  rtsp://127.0.0.1:23111/live degraded bitrate=1538kbps loss=5.00% jitter=0.1ms fps=20.0
  rtsp://127.0.0.1:23111/live degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=20.0
  rtsp://127.0.0.1:23111/live degraded bitrate=1522kbps loss=4.08% jitter=0.1ms fps=20.0
  ```

  1538 kbps is 190 packets/s × 1012 bytes × 8. `fixture-udplossy.requests.jsonl` shows `SETUP …/live/trackID=0` with transport `RTP/AVP;unicast;client_port=35930-35931` → `200`, an even port and the odd one above it.
- **Both transports and every UDP refusal.** Keep `udplossy` running and start four more cameras: `maekctl fixture camera tcplossy -- --mode open --drop-every 20; maekctl fixture camera tcponly -- --mode open; maekctl fixture camera udponly -- --mode open --transport udp; maekctl fixture camera udpsilent -- --mode silent --transport udp`. Write the config, closing it with `EOF` on its own line:

  ```
  p() { maekctl fixture port $1; }; maekctl config transports <<EOF
  interval = 0.5
  [[streams]]
  name = "udp-lossy"
  url = "rtsp://127.0.0.1:$(p udplossy)/live"
  transport = "udp"
  [[streams]]
  name = "tcp-lossy"
  url = "rtsp://127.0.0.1:$(p tcplossy)/live"
  [[streams]]
  name = "udp-to-tcp-only"
  url = "rtsp://127.0.0.1:$(p tcponly)/live"
  transport = "udp"
  [[streams]]
  name = "tcp-to-udp-only"
  url = "rtsp://127.0.0.1:$(p udponly)/live"
  transport = "tcp"
  [[streams]]
  name = "udp-silent"
  url = "rtsp://127.0.0.1:$(p udpsilent)/live"
  transport = "udp"
  EOF
  ```

  Run `maekctl cli transports --secs 5 -- --headless -c target/verify/current/scratch/transports.toml`. Exit `124`. Both `udp-lossy` and `tcp-lossy` read `degraded bitrate=1538kbps loss=5.00% … fps=20.0` from their second line, because these drops happen at the camera. `udp-to-tcp-only` and `tcp-to-udp-only` read `unmeasured setup refused`, and `udp-silent` reads `unmeasured no packets`. In the request logs, `tcponly` got only `SETUP` with `RTP/AVP;unicast;client_port=…` → `461`, once per connection, `udponly` got only `SETUP` with `RTP/AVP/TCP;unicast;interleaved=0-1` → `461`, and `tcplossy` got `interleaved=0-1` → `200`. No stream retried with the other transport.
- **Transport errors.** `printf '[[streams]]\nurl = "rtp://239.1.1.1:5004"\ntransport = "udp"\n' | maekctl config rtp-transport`, then `maekctl cli rtp-transport --secs 5 -- -c target/verify/current/scratch/rtp-transport.toml --headless`: exit `1`, stderr `Error: rtp://239.1.1.1:5004: only rtsp:// streams take a transport`. `printf '[[streams]]\nurl = "rtsp://admin:secret@127.0.0.1:1/live"\ntransport = "UDP"\n' | maekctl config bad-transport`, then `maekctl cli bad-transport --secs 5 -- -c target/verify/current/scratch/bad-transport.toml --headless`: exit `1`, stderr `Error: invalid config file target/verify/current/scratch/bad-transport.toml: line 3, column 13: RTSP transport must be tcp or udp`. `maekctl cli bad-flag --secs 5 -- --headless --rtsp-transport quic rtsp://127.0.0.1:1/live`: exit `2`, stderr `error: invalid value 'quic' for '--rtsp-transport <tcp|udp>': RTSP transport must be tcp or udp`. No stderr contains `secret`.
- **Streams added while maek runs.** Start `maekctl fixture camera authudp -- --mode auth --transport udp; maekctl fixture camera udp2 -- --mode open --transport udp`, and keep `udponly` and `tcponly`. Save the ports: `L=$(maekctl port); echo "L=$L U=$(maekctl fixture port udponly) A=$(maekctl fixture port authudp) U2=$(maekctl fixture port udp2) T=$(maekctl fixture port tcponly)" >target/verify/current/scratch/ports`, and start each later command line with `. target/verify/current/scratch/ports;`. Run `( maekctl cli api-udp --secs 45 -- --headless --events --listen 127.0.0.1:$L --interval 0.5 --rtsp-transport udp rtsp://127.0.0.1:$U/live >/dev/null 2>&1 & )` and wait with `until curl -s -o /dev/null http://127.0.0.1:$L/; do sleep 0.1; done`. Then POST to `http://127.0.0.1:$L/v1/streams`:
  - `{"url": "rtsp://admin:secret@127.0.0.1:$A/live", "name": "gate", "transport": "udp"}` is `201`. `fixture-authudp.requests.jsonl` shows `DESCRIBE` `none` → `401`, `DESCRIBE` `digest-ok` → `200`, `SETUP` with `RTP/AVP;unicast;client_port=49724-49725` `digest-ok` → `200`, and `PLAY` → `200`.
  - `{"url": "rtsp://127.0.0.1:$U2/live", "name": "yard"}` is `201`, and its `SETUP` offers `client_port=16476-16477`: the `--rtsp-transport` default.
  - `{"url": "rtsp://127.0.0.1:$T/live", "name": "door", "transport": "tcp"}` is `201`, and its `SETUP` is `RTP/AVP/TCP;unicast;interleaved=0-1` → `200`.
  - `{"url": "rtp://239.1.1.1:5004", "transport": "udp"}` is `422 Unprocessable Entity`, `{"error":"rtp://239.1.1.1:5004: only rtsp:// streams take a transport"}`.
  - `{"url": "rtsp://127.0.0.1:1/live", "transport": "quic"}` is `400 Bad Request`, with the body error of `features/api.md`.

  Two seconds later `GET /v1/streams` lists all four streams `healthy` with `"bitrate_kbps":1619.2,"loss_pct":0.0`.
- **UDP ports on pause and resume.** While `api-udp` runs, list maek's UDP sockets with `PID=$(pgrep -f "^$PWD/target/debug/maek .*--listen 127.0.0.1:$L"); ss -uanpH | grep "pid=$PID," | awk '{print $4}' | sort`. Observed three pairs, `gate`'s among them: `127.0.0.1:49724` and `127.0.0.1:49725`. Run `curl -sS -X POST http://127.0.0.1:$L/v1/streams/rtsp%3A%2F%2F127.0.0.1%3A$A%2Flive/pause` (`"health":"paused"`). The same `ss` now lists two pairs, `ss -uanH "( sport = :49724 or sport = :49725 )"` prints nothing, and binding both ports from another process succeeds. Resume with `/resume` in place of `/pause` (`"health":"unknown"`). A second later `ss` lists a new pair, `127.0.0.1:13298` and `127.0.0.1:13299`, `gate` is `healthy` again, and the camera's log shows a second `SETUP` offering `client_port=13298-13299`.
- **The TUI's add line.** Run `maekctl fixture camera tuicam -- --mode open --transport udp; TC=$(maekctl fixture port tuicam); maekctl tui start -- --interval 0.5 --rtsp-transport udp rtsp://127.0.0.1:$U/live`, `maekctl tui wait '1 ● healthy' 10`, `maekctl tui keys a`, `maekctl tui keys -l "rtsp://127.0.0.1:$TC/live tuicam"`, `maekctl tui keys Enter`, and `maekctl tui wait '● healthy +tuicam' 5`. `maekctl tui capture tui-udp-added` shows ` maek  2 streams   2 ● healthy` and `● healthy     tuicam              0s        1635 kbps   0.0%    0.1 ms    24 …`. `fixture-tuicam.requests.jsonl` shows `SETUP` with `RTP/AVP;unicast;client_port=55870-55871` → `200`. Finish with `maekctl tui keys q` (`exited 0`) and `maekctl tui stop`.
- **Real server, UDP.** Start mediamtx without a port mapping and use its bridge address, because over UDP it sends RTP from that address: `docker run -d --rm --name maek-interop-udp bluenviron/mediamtx:1; IP=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' maek-interop-udp)`. Publish to `rtsp://$IP:8554/cam` with the ffmpeg command of **Real server, open**, with `-t 60`. Write a config with `name = "cam-udp"`, `url = "rtsp://$IP:8554/cam"`, `transport = "udp"`, and `name = "cam-tcp"`, `url = "rtsp://$IP:8554/cam?tcp"`, at `interval = 1.0`, and run `maekctl cli interop-udp --secs 40 -- --headless -c <that config>`. Observed 39 `cam-udp` lines, every one `healthy`, such as `cam-udp healthy bitrate=696kbps loss=0.00% jitter=4.8ms fps=25.0`, across the 30 s keepalive. `docker logs maek-interop-udp` shows `[RTSP] [session e1e93223] is reading from path 'cam', with UDP, 1 track (H264)`, and `with TCP` for `cam-tcp`. Stop it with `docker stop maek-interop-udp`.
- **Cleanup.** Run `for m in auth reject not-found not-rtsp no-media setup-refused silent; do maekctl fixture stop $m; done`, or `maekctl cleanup` at the end of the run.

## Gotchas

- The fake camera stands in for a real device at the network boundary. It proves maek's protocol handling and reasons. The mediamtx recipes prove interoperability with one real server, not with any particular camera brand.
- The mediamtx recipes need docker and, the first time, network access to pull `bluenviron/mediamtx:1`. Quote URLs that contain `?`, because zsh treats `?` as a glob.
- Never stop ffmpeg with `pkill -f <pattern>`. The pattern also matches the shell running the command, which kills it. Use `-t` so ffmpeg exits on its own, or kill the pid from `pgrep -x ffmpeg`.
- After a failure, the collector reconnects after 2 s, 4 s, 8 s, … up to 30 s. A `--secs 4` run prints each reason once or twice. The healthy stream prints every interval.
- A `silent` camera reports `no packets` each interval. After max(10 s, 3 × interval) of silence, maek tears the session down and reconnects, which shows in the requests log as a new `connect`.
- Over TCP, "loss" means sequence gaps the server produced, not network loss. That is why `--drop-every` on the camera is the way to drive it. The fake camera drops before it sends, so UDP and TCP read the same 5.00%. Loss that only UDP shows needs a lossy link, which these recipes do not set up.
- A UDP window can read 4.95% or 4.08% in place of 5.00%, when the window holds 101 or 98 sequence numbers instead of 100.
- A camera answers a SETUP for the transport it was not started with by `461`. `--transport tcp` is the default, so a camera started without `--transport udp` also stands in for one that refuses UDP.
- Over UDP, maek counts RTP only from the RTSP server's address, and only from its `server_port` when the SETUP reply names one. A mediamtx published with `-p 127.0.0.1:…:8554` sends RTP from its container address to the docker bridge, which maek's loopback ports never receive, so use the container's address.
- UDP ports are ephemeral, so each session offers a new pair. `ss` shows them with maek's pid.
- The `?nocreds` and `?wrong` suffixes only make the URLs distinct, because maek drops a second stream with the same credential-free URL. Without them, two of the three `auth` streams disappear.
- `fps` comes from RTP marker bits: rate / `--frame-every` (25 by default) over each interval, so short intervals alternate around 25. Dropped packets take their markers with them.
