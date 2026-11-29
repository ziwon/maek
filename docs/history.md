# History

maek records every health change in a file, so it can tell you later how often a stream was down.

## The history file

The file is `~/.local/state/maek/history.sqlite3`, or `$XDG_STATE_HOME/maek/history.sqlite3` when `XDG_STATE_HOME` is set. maek creates its directory so that only you can read it. Each run of maek adds a session to the file.

The file names streams by their URL without credentials. `--demo` and `--capture-file` keep their history in memory, so simulated and replayed streams never reach the file.

Two config keys change where and whether maek records. Put both above the config's first `[table]`:

```toml
history = false                                  # record nothing, like --no-history
history_path = "/var/lib/maek/history.sqlite3"   # record here instead
```

## Reading the history

`maek history` reads the file back:

```console
$ maek history
NAME                  24H DOWN  24H INCIDENTS  7D DOWN  7D INCIDENTS  30D DOWN  30D INCIDENTS  LAST INCIDENT
rtp://127.0.0.1:5603        7s              2       7s             2        7s              2  2026-11-28T09:10:29Z
```

- `--csv` prints the same columns as comma-separated values, with durations in whole seconds.
- `--db PATH` reads another file. Without `--db`, `maek history` reads `history_path` from the default config file.
- With no file, `maek history` says so and exits 0: `no history at <path>; maek records it while it monitors`.

## What the numbers count

- The columns cover the last 24 hours, 7 days and 30 days.
- DOWN is the time a stream was down or unmeasured, when maek got no media from it. Durations read like the TUI's `FOR` column, such as `12s`, `3m` or `2h05m`.
- An incident is a move into degraded, unmeasured or down from healthy, or a stream's first verdict in a session when that verdict is a problem.
- LAST INCIDENT is in UTC.
- A stream holds a health until its next change, and never past the last moment maek was running. Time with maek stopped counts as nothing, so a crash or a night with maek off is not downtime.
- A running maek records that it is running every 30 s, and when it exits: `q` in the TUI, or `Ctrl-C` or `SIGTERM` with `--headless`.
- Paused time is not downtime, and a pause neither ends an incident nor starts one.

## While maek runs

The TUI's [History view](tui.md#history) and [`GET /v1/history`](api.md#requests) show the same numbers while maek runs. Each read also records that maek is running, so the current health counts until the moment of the read, and a `maek history` run right after agrees.

## When maek cannot write the file

When maek cannot write the file, it goes on monitoring without history:

- `--headless` prints why on stderr.
- The TUI shows why in red, and prints it again when it exits.
- `GET /v1/status` gives the same reason.
