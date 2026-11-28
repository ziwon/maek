# HTTP API

With `--listen ADDR`, or `api_listen` in the config, maek serves a JSON API on that address in both front ends. `GET /v1/streams` lists each stream's id, name, health, since, paused flag, and current observation. `POST /v1/streams` adds a stream, `DELETE /v1/streams/{id}` removes it, and `POST /v1/streams/{id}/pause` and `…/resume` pause and resume it, with the same effect as the TUI's `a`, `d`, and `p`. `GET /v1/events?limit=N` lists health changes, newest first. `{id}` is the credential-free URL, percent-encoded. Errors are `{"error": "…"}`. A loopback address needs no token. Any other address refuses to start without `api_token`, and with a token set every request needs `Authorization: Bearer <token>`. No answer, and no line maek prints, contains a password.

## Sub-features

- `api-listen` starts the server on `--listen ADDR` or the config's `api_listen`. The flag wins. Without either, no port is opened.
- `api-list` answers `GET /v1/streams` with `200` and one object per stream, `{id, name, health, since, paused, latest}`. `latest` is `{bitrate_kbps, loss_pct, jitter_ms, fps}`, or `{reason}`, or `null` while the stream is paused or `unknown`. `fps` is `null` for `rtp://`.
- `api-add` answers `POST /v1/streams` with `{"url": …, "name": …, "transport": …}` (`name` and `transport` optional) with `201 {"id": …}` and starts the collector. A stream already monitored is `409`, a URL the command line refuses, or an `rtp://` URL with a transport, is `422` with the command line's message, and a body that is not that object, or a `transport` other than `"tcp"` or `"udp"`, is `400`. An RTSP stream without `transport` gets `--rtsp-transport` (`features/rtsp-session.md`).
- `api-remove` answers `DELETE /v1/streams/{id}` with `204` and no body, and stops the collector. An unknown id is `404`.
- `api-pause` answers `POST …/pause` and `…/resume` with `200` and the stream. Pausing stops the collector and resuming restarts it, as `p` does. A second pause is `409 … is already paused`, a resume of a running stream is `409 … is not paused`, and an unknown id is `404`.
- `api-events` answers `GET /v1/events` with the newest 100 changes first, `{stream, name, from, to, at, cause}`, and `?limit=N` with at most N (capped at 1000). `cause` is `operator` for a pause or resume. A removed stream's changes stay, named by its id.
- `api-errors` answers a path the API does not have with `404 {"error":"no such endpoint"}`, and a method a known path does not take with `405` and an `Allow` header.
- `api-headless-events` prints pauses and resumes made through the API in `--headless --events` output, as `<name> healthy -> paused operator`.
- `api-tui` shows streams the API adds, pauses, or removes in the running TUI within one redraw.
- `api-auth` refuses to start on a non-loopback address without `api_token` (`Error: --listen 0.0.0.0:<port> needs api_token`, exit 1). With `api_token`, a request without the header, or with a wrong token, is `401` with `WWW-Authenticate: Bearer`, on any address.
- `api-bind-error` exits 1 with `Error: cannot listen on 127.0.0.1:<port>: Address already in use (os error 98)` when the port is taken.
- `api-no-credentials` names a stream added with `rtsp://admin:secret@…` by its credential-free id in every answer, and never repeats the posted URL.

## How to get to it (user POV)

- Run `maek --headless --listen 127.0.0.1:7070 <urls…>`, or the TUI with `--listen`, then send requests with `curl` or any HTTP client.
- Put `api_listen = "127.0.0.1:7070"` (and `api_token = "…"`) at the top of the config file.

## Driving it with maekctl

Preconditions:

- The baseline from `README.md` holds.
- `curl` and `ss` are installed.
- Two RTP senders and four free ports, kept in a file because later commands need them: `P=$(maekctl port); Q=$(maekctl port); L=$(maekctl port); T=$(maekctl port); maekctl fixture rtp first -- --port $P; maekctl fixture rtp second -- --port $Q; echo "P=$P Q=$Q L=$L T=$T" >target/verify/current/scratch/ports`. Start every later command line with `. target/verify/current/scratch/ports;`.
- `maekctl cli` returns only when maek exits, so start it in the background in a subshell, `( … >/dev/null 2>&1 & )`, and wait for the port: `until curl -s -o /dev/null http://127.0.0.1:$L/; do sleep 0.1; done`. Its `LABEL.stdout` fills while maek runs.
- Run one maek at a time. Before the next recipe starts one, wait for the last one to exit: `until [ -s target/verify/current/evidence/LABEL.exit ]; do sleep 0.5; done`.

- **Start headless with the API.** Run `( maekctl cli api-headless --secs 60 -- --headless --events --listen 127.0.0.1:$L --interval 0.5 rtp://127.0.0.1:$P >/dev/null 2>&1 & )` and wait for the port. Run the next bullets, through **Errors**, within those 60 s.
- **List.** After a second, run `curl -sS -i http://127.0.0.1:$L/v1/streams`. Observed `HTTP/1.1 200 OK`, `Content-Type: application/json`, and `[{"id":"rtp://127.0.0.1:5561","name":"rtp://127.0.0.1:5561","health":"healthy","since":"2026-11-28T05:52:42Z","paused":false,"latest":{"bitrate_kbps":1619.2,"loss_pct":0.0,"jitter_ms":0.098249,"fps":null}}]`. 1619.2 kbps is 200 packets/s × (12 + 1000) bytes × 8.
- **Add.** Run `curl -sS -i -d "{\"url\": \"rtp://127.0.0.1:$Q\", \"name\": \"second\"}" http://127.0.0.1:$L/v1/streams`. Observed `HTTP/1.1 201 Created` and `{"id":"rtp://127.0.0.1:41153"}`. A second later, `curl -sS http://127.0.0.1:$L/v1/streams` lists a second object, `{"id":"rtp://127.0.0.1:41153","name":"second","health":"healthy","since":"2026-11-28T05:52:44Z","paused":false,"latest":{"bitrate_kbps":1619.2,…,"fps":null}}`.
- **Pause.** Run `ss -uanH "sport = :$Q"`. It prints maek's listener, `UNCONN 0 0 127.0.0.1:41153 0.0.0.0:*`. Run `curl -sS -i -X POST http://127.0.0.1:$L/v1/streams/rtp%3A%2F%2F127.0.0.1%3A$Q/pause`. Observed `HTTP/1.1 200 OK` and `{"id":"rtp://127.0.0.1:41153","name":"second","health":"paused","since":"2026-11-28T05:52:44Z","paused":true,"latest":null}`. The same command again is `HTTP/1.1 409 Conflict` with `{"error":"rtp://127.0.0.1:41153 is already paused"}`. `ss -uanH "sport = :$Q"` now prints nothing.
- **Resume.** Run the pause URL with `/resume` in place of `/pause`. Observed `HTTP/1.1 200 OK` and `{…,"health":"unknown","since":"2026-11-28T05:52:45Z","paused":false,"latest":null}`. A second later the stream lists as `"health":"healthy"` again, and `ss` prints the listener again.
- **Remove.** Run `curl -sS -i -X DELETE http://127.0.0.1:$L/v1/streams/rtp%3A%2F%2F127.0.0.1%3A$Q`. Observed `HTTP/1.1 204 No Content` with `Content-Length: 0` and no `Content-Type`. Again, it is `HTTP/1.1 404 Not Found` with `{"error":"rtp://127.0.0.1:41153 is not monitored"}`. `ss -uanH "sport = :$Q"` prints nothing.
- **Events.** Run `curl -sS "http://127.0.0.1:$L/v1/events?limit=4"`. Observed, newest first, the removed stream named by its id:

  ```text
  [{"stream":"rtp://127.0.0.1:41153","name":"rtp://127.0.0.1:41153","from":"unknown","to":"healthy","at":"2026-11-28T05:52:45Z","cause":"bitrate=1619kbps loss=0.00% jitter=0.0ms"},
   {"stream":"rtp://127.0.0.1:41153","name":"rtp://127.0.0.1:41153","from":"paused","to":"unknown","at":"2026-11-28T05:52:45Z","cause":"operator"},
   {"stream":"rtp://127.0.0.1:41153","name":"rtp://127.0.0.1:41153","from":"healthy","to":"paused","at":"2026-11-28T05:52:44Z","cause":"operator"},
   {"stream":"rtp://127.0.0.1:41153","name":"rtp://127.0.0.1:41153","from":"unknown","to":"healthy","at":"2026-11-28T05:52:44Z","cause":"bitrate=1635kbps loss=0.00% jitter=0.0ms"}]
  ```

  (line breaks added). Without `limit`, the list ends with the first stream's `unknown -> healthy`.
- **Headless events.** Run `cat target/verify/current/evidence/api-headless.stdout`. Observed:

  ```text
  2026-11-28T05:52:42Z rtp://127.0.0.1:5561 unknown -> healthy bitrate=1635kbps loss=0.00% jitter=0.0ms
  2026-11-28T05:52:44Z second unknown -> healthy bitrate=1635kbps loss=0.00% jitter=0.0ms
  2026-11-28T05:52:44Z second healthy -> paused operator
  2026-11-28T05:52:45Z second paused -> unknown operator
  2026-11-28T05:52:45Z second unknown -> healthy bitrate=1619kbps loss=0.00% jitter=0.0ms
  ```

- **Errors.** Each with `curl -sS -i`:
  - `-d "{\"url\": \"rtp://127.0.0.1:$P\"}" http://127.0.0.1:$L/v1/streams` is `409 Conflict`, `{"error":"rtp://127.0.0.1:5561 is already monitored"}`.
  - `-d '{"url": "rtp://localhost:5004"}' http://127.0.0.1:$L/v1/streams` is `422 Unprocessable Entity`, `{"error":"rtp://localhost:5004: rtp:// needs the IP address to listen on, such as a multicast group or 0.0.0.0"}`.
  - `-d '{"url": ' http://127.0.0.1:$L/v1/streams` is `400 Bad Request`, `{"error":"the body must be a JSON object with a string \"url\", an optional string \"name\", and an optional \"transport\" of \"tcp\" or \"udp\""}`.
  - `-X POST http://127.0.0.1:$L/v1/streams/rtp%3A%2F%2F127.0.0.1%3A1/pause` is `404 Not Found`, `{"error":"rtp://127.0.0.1:1 is not monitored"}`.
  - `-X PUT http://127.0.0.1:$L/v1/streams` is `405 Method Not Allowed` with `Allow: GET, POST` and `{"error":"this path takes GET, POST"}`. `-I` (HEAD) on the same path gives the same status and header.
  - `http://127.0.0.1:$L/v2/streams` is `404 Not Found`, `{"error":"no such endpoint"}`.
- **TUI.** Wait for `api-headless.exit`, since that maek listens on `$P` for its full 60 s. Then run `maekctl tui start -- --listen 127.0.0.1:$T --interval 0.5 rtp://127.0.0.1:$P`, `maekctl tui wait '1 ● healthy' 10`, and `maekctl tui capture api-tui-before`. Run `curl -sS -i -d "{\"url\": \"rtp://127.0.0.1:$Q\", \"name\": \"second\"}" http://127.0.0.1:$T/v1/streams` (`201`), then `maekctl tui wait '● healthy +second' 5` and `maekctl tui capture api-tui-added`. The summary is ` maek  2 streams   2 ● healthy`, and the new row is `● healthy     second              0s        1619 kbps   0.0%    0.0 ms    —      █                     rtp://127.0.0.1:41153`. A `POST …/pause` for it, then `maekctl tui wait '⏸ paused +second' 5`, shows ` maek  2 streams   1 ● healthy   1 ⏸ paused` and `⏸ paused      second              0s        —           —       —         —      █ …`. Finish with `maekctl tui keys q`, `maekctl tui status` (`exited 0`), and `maekctl tui stop`.
- **Off loopback without a token.** Run `N=$(maekctl port); maekctl cli no-token --secs 5 -- --headless --listen 0.0.0.0:$N rtp://127.0.0.1:$P`. Exit `1`, stdout empty, stderr `Error: --listen 0.0.0.0:18573 needs api_token`.
- **Token.** Run `N=$(maekctl port); CFG=$(printf 'api_token = "verify-token-7f3a"\n' | maekctl config token); ( maekctl cli token --secs 8 -- -c $CFG --headless --listen 0.0.0.0:$N --interval 0.5 rtp://127.0.0.1:$P >/dev/null 2>&1 & ); until curl -s -o /dev/null http://127.0.0.1:$N/; do sleep 0.1; done; curl -sS -i http://127.0.0.1:$N/v1/streams; curl -sS -i -H 'Authorization: Bearer verify-token-7f3b' http://127.0.0.1:$N/v1/streams; curl -sS -i -H 'Authorization: Bearer verify-token-7f3a' http://127.0.0.1:$N/v1/streams`. The first two are `HTTP/1.1 401 Unauthorized` with `WWW-Authenticate: Bearer` and `{"error":"missing or wrong bearer token"}`. The third is `HTTP/1.1 200 OK` with the stream list.
- **Config address, and the flag wins.** Run `X=$(maekctl port); Y=$(maekctl port); CFG=$(printf 'api_listen = "127.0.0.1:%s"\n' $X | maekctl config listen); ( maekctl cli flag-wins --secs 4 -- -c $CFG --headless --listen 127.0.0.1:$Y rtp://127.0.0.1:$P >/dev/null 2>&1 & ); until curl -s -o /dev/null http://127.0.0.1:$Y/; do sleep 0.1; done; curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:$Y/v1/streams; curl -sS http://127.0.0.1:$X/v1/streams`. It prints `200`, then `curl: (7) Failed to connect to 127.0.0.1 port <X> …`. Without `--listen`, the same config serves on `$X`.
- **Port taken.** While any recipe's maek listens on a port, run `maekctl cli in-use --secs 3 -- --demo --headless --listen 127.0.0.1:<that port>`. Exit `1`, stderr `Error: cannot listen on 127.0.0.1:52581: Address already in use (os error 98)`.
- **No credentials.** Run `maekctl fixture camera cam -- --mode auth; C=$(maekctl fixture port cam); K=$(maekctl port); ( maekctl cli creds --secs 15 -- --headless --events --listen 127.0.0.1:$K --interval 0.5 rtp://127.0.0.1:$P >/dev/null 2>&1 & ); until curl -s -o /dev/null http://127.0.0.1:$K/; do sleep 0.1; done; curl -sS -i -d "{\"url\": \"rtsp://admin:secret@127.0.0.1:$C/live\", \"name\": \"gate\"}" http://127.0.0.1:$K/v1/streams | tee target/verify/current/evidence/curl-cred-add.txt`. Observed `HTTP/1.1 201 Created` and `{"id":"rtsp://127.0.0.1:32769/live"}`. Save each later answer the same way (`curl-cred-*.txt`). Three seconds later `GET /v1/streams` lists `{"id":"rtsp://127.0.0.1:32769/live","name":"gate","health":"healthy",…,"fps":24.0}}`. The same POST again is `409`, `{"error":"rtsp://127.0.0.1:32769/live is already monitored"}`, and with `rtsps://admin:secret@…` it is `422`, `{"error":"rtsps://127.0.0.1:32769/live: rtsps:// (RTSP over TLS) is not supported yet"}`. `GET /v1/events` names the stream `rtsp://127.0.0.1:32769/live`. `evidence/fixture-cam.requests.jsonl` shows `DESCRIBE` with `"auth": "none"` and 401, then `DESCRIBE`, `SETUP` (`interleaved=0-1`) and `PLAY`, each `digest-ok` with 200. After maek exits, `grep -l secret target/verify/current/evidence/curl-*.txt target/verify/current/evidence/*.stdout target/verify/current/evidence/*.stderr` finds nothing (exit 1).
- **Finish.** Run `maekctl cleanup`, then `pgrep -af "$PWD/target/debug/maek"`, which prints nothing once every `maekctl cli` run has reached its `--secs`.

## Gotchas

- Percent-encode the whole id, `/` included: `rtp://127.0.0.1:5004` is `rtp%3A%2F%2F127.0.0.1%3A5004`. An unencoded id splits into more path segments and gets `404 no such endpoint`.
- In zsh, quote a URL with `?` in it (`"http://127.0.0.1:$L/v1/events?limit=4"`), or the shell stops with `no matches found` before curl runs.
- The front end answers between redraws, every 100 ms at most, so a request waits that long. A stream added or resumed reads `unknown`, with `latest` `null`, until its first observation one interval later.
- `since` and `at` are whole UTC seconds, so a pause and resume within one second share a timestamp. Order comes from the list, newest first.
- `curl -d` sends `Content-Type: application/x-www-form-urlencoded`. maek ignores the request's content type, so `-H 'Content-Type: application/json'` is optional.
- `curl -i` keeps the `\r` of each header line. Strip it (`tr -d '\r'`) before matching a header with `grep -x` or `$`.
- Two maek processes cannot listen on one `rtp://` address. The second one's row reads `✖ down … cannot listen on address`, while its API still answers. Wait for the earlier maek's `LABEL.exit`.
- A stream's first window can catch one extra packet and read 1635 kbps in place of 1619.
- `--listen 0.0.0.0:<port>` is reachable from the network. Use it only with `api_token` and a short `--secs`.
- `maekctl cleanup` stops fixtures and the TUI, not a backgrounded `maekctl cli`. Each of those ends at its own `--secs`, so wait for the longest one before checking `pgrep`.
- Stream ids from the command line or config keep the URL as written. A URL with credentials is listed under its id without them, and that id is what goes in the path.
