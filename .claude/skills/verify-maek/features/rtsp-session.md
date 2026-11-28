# RTSP session

For `rtsp://[user:password@]host[:port]/path`, maek holds one RTSP session open over TCP-interleaved transport. It sends DESCRIBE, SETUP of the first video track, and PLAY, then reports bitrate, loss, jitter, and fps for each interval. It answers Digest or Basic challenges with the URL's credentials. Every failure becomes a stated reason: unmeasured when the server answers but gives no media (`credentials required`, `credentials rejected`, `no media track`, `setup refused`, `no packets`), down when it cannot be reached (`connection failed`, `not an RTSP server`, `server answered <status>`, `timed out`). `rtsps://` is refused at startup.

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

## How to get to it (user POV)

- Run `maek rtsp://user:pass@camera/path`, in the TUI or with `--headless`.
- List the URL under `[[streams]]` in a config file, with an optional `name`.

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
- **Cleanup.** Run `for m in auth reject not-found not-rtsp no-media setup-refused silent; do maekctl fixture stop $m; done`, or `maekctl cleanup` at the end of the run.

## Gotchas

- The fake camera stands in for a real device at the network boundary. It proves maek's protocol handling and reasons. The mediamtx recipes prove interoperability with one real server, not with any particular camera brand.
- The mediamtx recipes need docker and, the first time, network access to pull `bluenviron/mediamtx:1`. Quote URLs that contain `?`, because zsh treats `?` as a glob.
- Never stop ffmpeg with `pkill -f <pattern>`. The pattern also matches the shell running the command, which kills it. Use `-t` so ffmpeg exits on its own, or kill the pid from `pgrep -x ffmpeg`.
- After a failure, the collector reconnects after 2 s, 4 s, 8 s, … up to 30 s. A `--secs 4` run prints each reason once or twice. The healthy stream prints every interval.
- A `silent` camera reports `no packets` each interval. After max(10 s, 3 × interval) of silence, maek tears the session down and reconnects, which shows in the requests log as a new `connect`.
- Over TCP, "loss" means sequence gaps the server produced, not network loss. That is why `--drop-every` on the camera is the way to drive it.
- The `?nocreds` and `?wrong` suffixes only make the URLs distinct, because maek drops a second stream with the same credential-free URL. Without them, two of the three `auth` streams disappear.
- `fps` comes from RTP marker bits: rate / `--frame-every` (25 by default) over each interval, so short intervals alternate around 25. Dropped packets take their markers with them.
