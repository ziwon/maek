# The TUI

Without `--headless`, maek takes over the terminal and draws a dashboard. It has four views. Switch between them with `1` to `4`, or with `Tab` and `Shift-Tab`. The bottom line lists the keys of the current view, each key in reverse video before its label.

This is the Streams view of `maek --demo --interval 0.1` in a terminal of 108 columns and 18 lines, sorted by health right after the demo's first incident:

```text
╭─ maek ──────────────────────────────────────────────────────────────────────────────────────── 10:47:58 ─╮
│ 6 streams   ████████████████████████████████████████████████████████████   4 healthy  1 degraded  1 down │
│ 16.5 Mbps   ───────────────────────────────────────────                                       history on │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────╯
╭─ 1 streams ─ 2 detail ─ 3 events ─ 4 history ──────────────────────────────────────────────── by health ─╮
│    NAME           STATE            FOR       BITRATE    LOSS             JITTER  FPS    TREND            │
│    studio-feed    ✖ down            0s     1119 kbps   10.9% ████████   56.3 ms   12    ████▆▆▅▅▅▅▅▆▆▇▅▆ │
│ ▌  lobby          ▲ degraded        0s     1103 kbps    3.9% ███░░░░░   33.5 ms    9    ███████████▇▇▆▅▅ │
│    loading-dock   ● healthy         4s     7593 kbps    0.2%             4.8 ms   15    ──────────────── │
│    parking-north  ● healthy         4s     3601 kbps    0.0%             3.9 ms   15    ──────────────── │
│    parking-south  ● healthy         4s     2268 kbps    0.2%             2.8 ms   25    ──────────────── │
│    server-room    ● healthy         4s      828 kbps    0.1%             3.5 ms   30    ──────────────── │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────╯
╭─ lobby ─ rtsp://demo.invalid/lobby ──────────────────────────────────────────────────── degraded for 0s ─╮
│ bitrate 1103 kbps                  loss 3.9%                          jitter 33.5 ms                     │
│ ▇▇▇▇▇█▇▇▇▇▇▇▇▇▇▇▇▇▇▇▇▇▇▇▇▆▆▅▄▄     ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁█▇▆▆▂     ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▄▄▆█▃     │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────╯
  q  quit   ↑↓  select   enter  detail   s  sort   a  add   d  remove   p  pause   tab/1-4  view
```

The same screen in colour is [`assets/dashboard.svg`](assets/dashboard.svg).

## Panels

The screen has three panels:

- **Summary**, titled `maek`, with the local time at the right. In a replay of a capture file it is capture time. When maek cannot find the system time zone, the time is UTC and has ` UTC` after it.
  - Its meter splits one row of cells among the streams in proportion to their health: healthy in green, then degraded, unmeasured and down in their colours, paused gray and unknown dim. Every health that has a stream gets one cell at least, so one stream in trouble among a hundred still shows.
  - Beside the meter are the counts, each a bold number in its health's colour.
  - Under the meter is the sum of the bitrates measured now, and its trend over the last observations. The trend is a dim line while the sum holds steady, and blue bars once it moves.
  - At the right of that line is `history on` in green, `off`, or `stopped` in red. With alerts configured, `alerts <n> sent` follows, and `· <m> failed` in red once an alert failed.
- **Views**, which holds the current view. Its border names the views after their keys, with the active one bold. At the right of the border is the Streams order, how far Events is scrolled, or the time that History's numbers reach.
- **Selected stream**, in the Streams view only. Its border names the stream and its URL, with `<health> for <time>` at the right. Inside are small charts of its bitrate, loss and jitter under their latest values. The reason nothing was measured, or `TLS unverified`, shows at the right of the values.

The Views panel always keeps a row for every stream, or 10 of them. Room beyond that goes to the Selected stream panel first, then to the Summary panel. Without room for the Summary panel, a one-line header counts the streams in each health and gives the total bitrate and the time instead. Which panels show depends only on the terminal's height and the number of streams. Nothing a view lists, and no notice, makes a panel come or go.

How tall each panel is follows what it holds. A panel of rows takes the rows it has and no more, since blank lines inside a border read as data that failed to arrive. What a short list leaves goes to the Selected stream panel, whose charts say more the taller they are, so in the Streams view the charts grow to fill the screen. In Detail, whose charts also grow, the Views panel takes every line. In Events and History the room a short list leaves stays empty.

## Colours

Every colour on screen answers one question, because maek draws in three vocabularies that never borrow from each other:

- **Health** is green, yellow, magenta, red and gray. It says how a stream is doing against its thresholds, and how maek's own work is going when it fails. Nothing else uses these colours.
- **Measured data over time** is blue, where no single stream's health owns it, as the total bitrate's trend does not.
- **The interface** is the cyan selection bar, the raised ground under the selected row's cells, the reversed key chips, and dim and bold.

In the rows, healthy streams recede so that the ones in trouble stand out. A healthy or unknown row is dim, a degraded, unmeasured or down row is in its health's colour, and a paused row is gray. A stream's own chart takes that stream's colour, since it belongs to its row. The Summary panel does the opposite, since it shows the whole site at a glance. A healthy site is green there.

A figure maek did not measure is dim, never a health colour, so colour on a number always means maek measured something there. A zero it did measure keeps its health: 0.0% loss on a stream maek is watching is health, while `0s` of downtime with no incident is an absence.

The colours are the terminal's own named colours. Every state keeps its symbol and its word, so nothing depends on colour alone. A bar `▌` marks the selected row, and each of its cells sits on a ground a shade above the panel's while the gutters between them stay on the panel's, so the row reads as the values it holds. With `NO_COLOR` there is no second ground, and the bar and the bold name mark the row alone.

With `NO_COLOR` set, maek draws no colour, only bold and dim:

- A cell of the meter for a stream in trouble shows its state's symbol (`▲`, `◌`, `✖`) instead of a coloured block.
- Paused cells are `▒` and unknown cells are `░`, with or without colour.
- The keys on the bottom line are bold instead of reversed.

## Views

| View | What it shows | Keys |
|---|---|---|
| Streams | One row per stream: its name, health, how long it has held it, bitrate, loss, jitter, fps, a bitrate trend, and in INFO the URL or the reason nothing was measured. A bar after the loss fills as loss nears `loss_down_pct`, so a full bar means the stream is down by loss. Loss too small to fill a cell draws no bar. The trend is a flat `─` while the bitrate holds steady, and bars from zero once it moves. The Selected stream panel's loss chart reaches up to `loss_down_pct` and its jitter chart up to `jitter_degraded_ms`, so a healthy stream's charts stay low | `j`/`k` or arrows select a stream, `Enter` opens it in Detail, `s` changes the sort order, `a` adds a stream, `d` removes the selected one, `p` pauses or resumes it |
| Detail | The selected stream's URL, health, and reason, with charts of bitrate, loss, jitter, and fps over its last 120 observations, each with the latest value, min, and max. A gap in a chart is an observation without a measurement. The loss and jitter charts reach up to the same limits as the Selected stream panel's. An `rtp://` stream has no frame rate, so its fps chart reads `no frame rate for rtp://` | `j`/`k` show the next or previous stream |
| Events | The last 1000 health changes, newest first, in local time, with the measurement or reason behind each | `j`/`k` scroll |
| History | One row per stream, in the Streams order: its downtime and incidents over the last 24 hours, 7 days and 30 days, as `maek history` counts them, and its last incident in local time | `j`/`k` select a stream |

This is the Detail view of the demo's lobby stream while it is down, in a terminal of 108 columns and 30 lines:

![The Detail view of a stream that is down: four charts, of bitrate, loss, jitter and fps, drawn in red, with loss and jitter rising over the last observations.](assets/detail.svg)

### Streams order and narrow terminals

`s` cycles the Streams order through config order, health (worst first), name, loss, and bitrate (largest first). The selection stays on the same stream when the order changes.

A terminal too narrow for every column leaves out INFO first, then the trend, the loss bar, fps and jitter, each whole. NAME, STATE and LOSS always stay.

Names longer than 24 cells end in `…`. The Selected stream panel and Detail show them whole, unless the panel's border is too short. Then the name and URL are cut and the health stays.

### The FOR column

`FOR` shows how long each stream has held its current health, such as `12s`, `3m`, `2h05m`, or `4d03h`. It shows a dim `—` until the first observation.

### Events

While Events is scrolled, new changes leave the rows on screen where they are, and the Views panel's border counts the newer changes above. Selecting Events again shows the newest change.

### History

History reads the [history file](history.md) when you select it, and every 5 s while it shows. The Views panel's border says what time its numbers reach (`as of 18:49:30`). A stream added since the last read shows `—` until the next read. With history off, the view says so.

A column that every stream leaves at zero is left out, and the border says what it would have said: `no downtime in 30D` where nothing was down, `no incident in 7D`, or `no downtime or incident in 30D` on a site that has been quiet all month. The window named is the widest one with nothing in it, so `no downtime or incident in 24H` means the day is clear while the week still has something. A stream maek has not read yet keeps every column, since nothing read is not a zero.

## Keys

| Key | Where | Action |
|---|---|---|
| `1` to `4` | Any view | Show Streams, Detail, Events or History |
| `Tab`, `Shift-Tab` | Any view | Show the next or the previous view |
| `j`, `k`, `↓`, `↑` | Any view | Move the selection, show the next stream, or scroll, as the table under [Views](#views) gives |
| `Enter` | Streams | Open the selected stream in Detail |
| `s` | Streams | Change the sort order |
| `a` | Streams | Add a stream |
| `d` | Streams | Remove the selected stream |
| `p` | Streams | Pause or resume the selected stream |
| `Esc` | Any view | Return to Streams, and quit from there |
| `q`, `Ctrl-C` | Any view | Quit |

## Notices

Trouble that would otherwise go unseen shows in red above the bottom line, outside the panels, in every view, for as long as it lasts. The Summary panel says `history stopped`, or counts the failed alerts, in red too:

```text
 history stopped: cannot open /proc/maek-cannot-write/history.sqlite3: No such file or directory (os error 2)
 alert to http://127.0.0.1:9665 failed: connection refused (2 failed)
```

- The `history stopped:` line stays once history stops.
- A capture that stops, because its interface went away or its file is damaged, shows `capture stopped:` and why.
- A receive buffer smaller than maek asks for shows `the kernel granted …` for as long as maek runs. See [Packets this host drops](performance.md#packets-this-host-drops).
- An alert line belongs to one webhook. It shows the newest failure, and how many alerts to that webhook failed since maek started. It goes away once an alert to that webhook is delivered.

## Adding, removing and pausing streams

In the Streams view, `a` opens an `add stream:` line. Type a URL, optionally followed by a space and a display name, and press `Enter`. maek checks the URL as it does on the command line. It shows what is wrong in the line, or it starts monitoring the stream and selects it. The password of `user:password@` shows as `•` while you type. `Esc` closes the line.

`d` asks `remove <name>? y/n` and removes the selected stream on `y`. Its past health changes stay in the Events view, under its URL.

`p` pauses the selected stream, and `p` again resumes it. maek stops collecting a paused stream. It closes the RTSP session, or stops listening on the `rtp://` address.

- The row reads `⏸ paused` in gray, and `FOR` counts the pause.
- The meter and the counts show paused streams.
- Sorting by health lists paused streams after healthy ones.
- A resumed stream is `unknown` until its next observation.
- Each pause and resume shows in the Events view with `operator` as its cause.

These changes last until maek exits. maek never writes the config file. With `--headless`, change streams through the [HTTP API](api.md).
