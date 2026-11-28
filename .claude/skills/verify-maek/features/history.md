# History

maek records every health change in a SQLite file, `$XDG_STATE_HOME/maek/history.sqlite3` (or `~/.local/state/maek/history.sqlite3`), as one session per run. `maek history` reads it back as one row per stream: time down and incidents over the last 24 hours, 7 days and 30 days, and the last incident in UTC. A health lasts until the stream's next change in the same session, or until the session was last seen, so time with maek stopped is never counted. DOWN counts down and unmeasured time. An incident is an entry into degraded, unmeasured or down from healthy or from a session start, and a pause is neither downtime nor an incident. `--no-history` and `history = false` turn recording off, `history_path` moves the file, and `--demo` never writes it. The TUI's History view and `GET /v1/history` show the same numbers while maek runs, and the TUI shows in red when history stopped. The file never holds a password.

## Sub-features

- `history-record` writes a session row, a `stream` row per stream, and a `transition` row per health change, with the cause text as `detail`. The session is seen every 30 s and on a clean exit: `q` in the TUI, or SIGINT or SIGTERM in headless.
- `history-show` prints `NAME  24H DOWN  24H INCIDENTS  7D DOWN  7D INCIDENTS  30D DOWN  30D INCIDENTS  LAST INCIDENT`, with durations like the TUI's `FOR` column and `—` for no incident.
- `history-csv` prints the same columns comma-separated, durations in whole seconds, an empty last field for no incident.
- `history-sessions` appends a session per run. Time between runs is not counted, and each run's first problem verdict is an incident.
- `history-runtime` records streams added and paused or resumed through the API or the TUI. An added stream gets its `stream` row with its name, and pause and resume rows have detail `operator`.
- `history-off` writes nothing with `--no-history` or `history = false`, and `history-demo` writes nothing with `--demo`.
- `history-no-file` makes `maek history` with no file print `no history at <path>; maek records it while it monitors` on stderr and exit 0.
- `history-error` prints `history stopped: cannot open <path>: …` once on stderr in headless when the file cannot be opened or written, and keeps monitoring. The TUI shows it in red above the help line while it runs, and prints it after it exits. `GET /v1/status` carries it as `history.error`.
- `history-live` makes the TUI's History view (`features/tui.md`, `tui-history`) and `GET /v1/history` (`features/api.md`, `api-history`) read the file while maek writes it. Each read first records that the session is running, so the current health counts until the read, and a `maek history` run right after shows the same numbers.
- `history-no-credentials` stores streams by credential-free id only.

## How to get to it (user POV)

- Run maek as usual (TUI or `--headless`). History is on by default.
- Run `maek history`, `maek history --csv`, or `maek history --db PATH`.
- Press `4` in the TUI, or `GET /v1/history` with `--listen`.
- Config keys `history = false` and `history_path = "…"`, and the flag `--no-history`.

## Driving it with maekctl

Preconditions:

- The baseline from `README.md` holds, in a run made by `maekctl new` that no recipe has written history into yet, since `history-off` and `history-demo` check that the state dir stays empty.
- maekctl isolates `XDG_STATE_HOME` into `scratch/state`, so the file is `target/verify/current/scratch/state/maek/history.sqlite3`. `maekctl cleanup` deletes it. `maekctl db LABEL` copies it to `evidence/LABEL.sqlite3` and prints its rows to `evidence/LABEL.rows.txt`, so run it before cleanup.

- **No file yet.** Run `maekctl cli nodb -- history` and `maekctl cli nodb-csv -- history --csv`. Both exit `0` with empty stdout and stderr `no history at /…/scratch/state/maek/history.sqlite3; maek records it while it monitors`.
- **Off.** Run `P=$(maekctl port); maekctl fixture rtp s2 -- --port $P; maekctl cli nohist --secs 3 -- --headless --no-history --interval 0.5 rtp://127.0.0.1:$P; maekctl db nohist`. maek prints `healthy` lines, and `db` prints `no history file at …/scratch/state/maek/history.sqlite3` and `state dir holds: ` with nothing after it.
- **Demo.** Run `maekctl cli demo --secs 3 -- --demo --headless --events --interval 0.1; maekctl db demo`. The events print as usual, and `db` again prints an empty state dir.
- **A stream that stops.** Run `P=$(maekctl port); maekctl fixture rtp s1 -- --port $P --duration 3; maekctl cli run1 --secs 8 -- --headless --interval 0.5 rtp://127.0.0.1:$P`. stdout is six `healthy` lines, then `unmeasured no packets`. Then `maekctl cli hist1 -- history` printed:

  ```
  NAME                  24H DOWN  24H INCIDENTS  7D DOWN  7D INCIDENTS  30D DOWN  30D INCIDENTS  LAST INCIDENT
  rtp://127.0.0.1:5603        4s              1       4s             1        4s              1  2026-11-28T09:10:13Z
  ```

  `maekctl cli hist1-csv -- history --csv` printed `NAME,24H DOWN,24H INCIDENTS,7D DOWN,7D INCIDENTS,30D DOWN,30D INCIDENTS,LAST INCIDENT` and `rtp://127.0.0.1:5603,4,1,4,1,4,1,2026-11-28T09:10:13Z`. `maekctl db run1` printed the session `1 | 1795857009850 | 1795857017858` (8.0 s, ended by the SIGTERM from `--secs`) and the rows `unknown | healthy | bitrate=1619kbps …` at `…010451` and `healthy | unmeasured | no packets` at `…013354`. Unmeasured is 17858 − 13354 = 4504 ms, which shows as `4s`.
- **A second run appends.** With the sender gone, run `maekctl cli run2 --secs 4 -- --headless --events --interval 0.5 rtp://127.0.0.1:$P`. It prints `… unknown -> unmeasured no packets`. `maekctl cli hist2 -- history` then shows `7s` down and `2` incidents in each window, last at the second run's time. `maekctl db run2` lists sessions 1 and 2. The 11.5 s between them is not counted: 4504 + 3404 ms.
- **No credentials.** Run `maekctl fixture camera cam -- --mode auth; C=$(maekctl fixture port cam); maekctl cli cred --secs 4 -- --headless --events --interval 0.5 "rtsp://admin:secret@127.0.0.1:$C/live" "rtsp://admin:hunter2@127.0.0.1:$C/wrong"; maekctl db cred`. The rows hold `rtsp://127.0.0.1:4797/live | rtsp://127.0.0.1:4797/live` and `… /wrong | unknown | unmeasured | credentials rejected`. `strings target/verify/current/scratch/state/maek/history.sqlite3 | grep -cE 'secret|hunter2'` and the same on `evidence/cred.sqlite3` print `0`.
- **Runtime changes through the API.** Run headless with `--listen 127.0.0.1:$L` on `rtp://127.0.0.1:$P` in the background, as `features/api.md` does. Then `POST /v1/streams` `{"url": "rtp://127.0.0.1:$Q", "name": "added"}` (`201`), `POST …/pause` (`200`) and `…/resume` (`200`) for the first stream. `maekctl db api` lists the stream row `rtp://127.0.0.1:47641 | added` and the rows `healthy | paused | operator` and `paused | unknown | operator`. `maek history` lists `added` and the paused stream with `0s` and `0`.
- **Runtime changes in the TUI.** Run `maekctl tui start -- --interval 0.5 rtp://127.0.0.1:$P`, `maekctl tui wait '1 ● healthy'`, `maekctl tui keys p`, `maekctl tui wait paused`, `maekctl tui keys p`, `maekctl tui wait '1 ● healthy'`, `maekctl tui keys q`. `maekctl tui status` is `exited 0`, and `maekctl db tui` shows a new session with `healthy | paused | operator` and `paused | unknown | operator`, and a `last_seen_ms` after its last row.
- **A file that cannot be opened.** Run `CFG=$(printf 'history_path = "/proc/maek-cannot-write/history.sqlite3"\n\n[[streams]]\nurl = "rtp://127.0.0.1:%s"\n' $P | maekctl config badpath); maekctl cli badpath --secs 3 -- -c "$CFG" --headless --interval 0.5`. stdout keeps its `healthy` lines, and stderr is the single line `history stopped: cannot open /proc/maek-cannot-write/history.sqlite3: No such file or directory (os error 2)`.
- **Read while maek runs.** The TUI recipe **History of a stream that stops** in `features/tui.md` reads the same file from the History view, `maek history`, and `GET /v1/history` within a second, and all three show `12s` and `1` incident. `maekctl db rtp-history` then lists `last_seen_ms` past the last change (`1795859416047`, 22.5 s after `healthy | unmeasured` at `1795859393498`), set by the reads while History was open.
- **Stopped, in the TUI.** The TUI recipe **History stopped notice** in `features/tui.md` shows the `history stopped: …` line from **A file that cannot be opened** in red while maek runs.
- **Finish.** Run `maekctl cleanup`.

## Gotchas

- `maekctl cleanup` deletes `scratch/`, and the history file with it. Run `maekctl db LABEL` first.
- Every recipe that runs maek without `--demo` or `--no-history` writes history, so check `history-off` and `history-demo` in a fresh run.
- History is kept per run of `maekctl new`, not per recipe. A `maek history` after several recipes lists every stream they used.
- Durations are truncated to whole seconds, so 4.5 s unmeasured shows as `4s`. Read `LABEL.rows.txt` for milliseconds.
- `maekctl cli --secs` ends maek with SIGTERM, which is a clean exit. A `kill -9` leaves `last_seen_ms` at the last change or the last 30 s mark, by design.
- The demo's first incident is at step 32, but `--demo` writes to memory, so `maek history` never shows demo streams.
