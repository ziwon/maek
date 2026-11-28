# TUI

Without `--headless`, maek takes over the terminal. A summary line counts streams by health. Under it a tab line names three views, `1 Streams   2 Detail   3 Events`, and marks the active one in black on cyan. A help line at the bottom lists the keys of the current view. Streams is the table: one row per stream (state, name, time in that state, bitrate, loss, jitter, fps, a 20-observation bitrate trend, and info), sortable with `s`. Detail shows the selected stream's URL, health, and reason, with charts of bitrate, loss, jitter, and fps over its last 120 observations. Events lists health changes, newest first, in local time. The terminal is restored on exit. Credentials in URLs never appear on screen.

## Sub-features

- `tui-summary` counts streams per health: `● healthy`, `▲ degraded`, `◌ unmeasured`, `✖ down`, `? unknown`.
- `tui-tabs` names the views on line 2. `1`, `2`, `3`, `Tab`, and `Shift-Tab` switch views. The active tab is bold black on cyan, never reverse video.
- `tui-table` shows columns `STATE NAME FOR BITRATE LOSS JITTER FPS TREND INFO`, with `—` for values that were not measured and the reason in INFO. FOR shows `—` until the first observation and resets on each health change.
- `tui-sort` makes `s` cycle the Streams order through config order, health (down, unmeasured, degraded, unknown, healthy, then by name), name, loss, and bitrate (largest first, streams with no measurement last). The tab line ends with `sorted by <key>`.
- `tui-select` moves the reverse-video selection with `j`/`Down` and `k`/`Up` through the listed order, starting on the first stream. The selection stays on its stream when the order changes.
- `tui-detail` makes `Enter` open Detail for the selected stream: its name, credential-free URL, `last <n> observations`, health, `for <duration>`, and the reason when unmeasured or unreachable. Below are four charts (`bitrate`, `loss`, `jitter`, `fps`), each headed by its latest value, min, and max. The newest observation is at the right edge. A gap is an observation without a measurement, and a measured zero draws `▁`. `j`/`k` show the next or previous stream. An `rtp://` stream with no frame rate shows `no frame rate for rtp://` in place of the fps chart.
- `tui-events` lists changes newest first: local `HH:MM:SS` (with the date in front when it is not today), stream, `from -> to` colored by the new health, and the cause text. `j`/`k` scroll. While scrolled, the tab line ends with `<n> newer changes above`, and new changes leave the rows on screen where they are. Selecting Events again (`3`, or `Tab` onto it) shows the newest change. An empty log says `no health changes yet`. With no known system time zone, times are UTC and the header reads `TIME (UTC)`.
- `tui-quit` exits with status 0 on `q` or `Ctrl-C` from any view, and on `Esc` from Streams. `Esc` from Detail or Events returns to Streams.
- `tui-no-credentials` shows the credential-free URL wherever a URL appears, in every view.

## How to get to it (user POV)

- Run `maek <urls…>`, `maek -c FILE`, `maek --demo`, or `maek` with a default config. Streams shows first. Press `2` for Detail and `3` for Events.

## Driving it with maekctl

Preconditions:

- The baseline from `README.md` holds.
- For `tui-table` with a live reason, a silent RTP port is enough: `P=$(maekctl port)` in the same command line.
- For the `rtp://` Detail recipe, an RTP sender: `P=$(maekctl port); maekctl fixture rtp sender -- --port $P`.

- **Start.** Run `maekctl tui start -- --demo --interval 0.2`, then `maekctl tui wait '6 streams'`, then `maekctl tui capture tui-start`. Line 1 is ` maek  6 streams   6 ● healthy`. Line 2 is the tab line ` 1 Streams   2 Detail   3 Events`, ending with `sorted by config order`. Line 3 is the header `STATE … NAME … FOR … BITRATE … LOSS … JITTER … FPS … TREND … INFO`. The last line is ` q quit   ↑/↓ select   enter detail   s sort   tab/1-3 view`.
- **Initial selection.** Run `maekctl tui selected tui-start`. It prints one line, `4: ● healthy     lobby …`.
- **Move down.** Run `maekctl tui keys j j`, then `maekctl tui capture tui-select-2`, then `maekctl tui selected tui-select-2`. It prints only `6: ● healthy     parking-south …`.
- **Move up.** Run `maekctl tui keys Up`, then `maekctl tui capture tui-select-1`, then `maekctl tui selected tui-select-1`. It prints only `5: ● healthy     parking-north …`.
- **Time in state.** Run `maekctl tui wait '▲ degraded[[:space:]]+studio-feed' 15`, then `maekctl tui capture tui-for`. Rows with a fresh health change show `0s` in FOR, while streams healthy since startup show their elapsed seconds. The capture may land on the next observation.
- **Sort by health.** Run `maekctl tui start -- --demo --interval 0.1`, `maekctl tui wait '6 streams'`, `maekctl tui keys s`, `maekctl tui wait 'sorted by health' 3`, then `maekctl tui capture sort-before`. The rows read `loading-dock`, `lobby`, `parking-north`, `parking-south`, `server-room`, `studio-feed`, and `maekctl tui selected sort-before` prints `5: ● healthy     lobby …`. Then run `maekctl tui wait '▲ degraded[[:space:]]+studio-feed' 15` and `maekctl tui capture sort-incident`. Line 4 is `▲ degraded    studio-feed         0s        1211 kbps   3.9%    78.1 ms   11 …`, and `maekctl tui selected sort-incident` prints `6: ● healthy     lobby …`, because the selection followed lobby down a row. Each further `s` moves the label to `sorted by name`, `sorted by loss`, `sorted by bitrate`, and back to `sorted by config order`.
- **Detail.** Continuing from there, run `maekctl tui keys k`, then `maekctl tui capture select-up` and `maekctl tui selected select-up`, which prints the row above lobby (`5: ● healthy     loading-dock …` when nothing else is unhealthy). Run `maekctl tui keys Enter`, `maekctl tui wait 'last [0-9]+ observations' 3`, and `maekctl tui capture detail`. The view shows that stream, with a sparkline under each heading. Observed, with the long gap before `last …` shortened and the chart rows left out:

  ```text
   loading-dock   rtsp://demo.invalid/dock                                     last 77 observations
   ● healthy   for 7s

   bitrate  7598 kbps   min 6930 kbps   max 7608 kbps
   loss     0.1%   min 0.0%   max 0.3%
   jitter   4.4 ms   min 1.2 ms   max 5.9 ms
   fps      15   min 15   max 15
  ```

  The help line is ` q quit   ↑/↓ stream   esc back   tab/1-3 view`. Run `maekctl tui keys Escape` and `maekctl tui capture detail-esc`. The tab line again ends with `sorted by health`, `maekctl tui selected detail-esc` prints the loading-dock row, and `maekctl tui status` prints `running`.
- **Events.** Run `maekctl tui keys 3`, `maekctl tui wait 'STREAM +CHANGE' 3`, `maekctl tui capture events`, and `date +%T`. The header is `TIME      STREAM              CHANGE                  CAUSE`, and the top row's time matches the local clock (`13:55:21` KST, not `04:55:21` UTC). Rows run newest first. The demo's first incident scrolls off the first screen within seconds, so press `j` in batches (`maekctl tui keys j j j j j j j j j j`) until `maekctl tui wait 'studio-feed +healthy -> degraded' 1` matches, then `maekctl tui capture events-incident`. Observed: `13:57:39  studio-feed         healthy -> degraded     bitrate=1211kbps loss=3.90% jitter=78.1ms fps=11.2`, with the tab line ending `126 newer changes above`. In `events-incident.ansi` the change text is drawn with `ESC[38;5;3m` (yellow, for degraded). `maekctl tui keys 3` shows the newest change again, without the note.
- **Scrolled events stay put.** Run `maekctl tui start -- --demo --interval 0.1`, `maekctl tui wait '6 streams'`, `maekctl tui keys 3`, `maekctl tui wait 'unknown -> healthy' 3`, then `maekctl tui keys j j j`, wait half a second, and `maekctl tui capture events-scrolled`. The tab line ends with `3 newer changes above`, and the top row is the fourth newest. Run `maekctl tui wait '[0-9] (▲ degraded|✖ down|◌ unmeasured)' 15`, then `maekctl tui capture events-scrolled-change`. The summary now counts a problem and the note says `5 newer changes above`, but the rows on screen are the same three `unknown -> healthy` rows as before. `maekctl tui keys 3` brings the newest change (`studio-feed …`) to the top and removes the note.
- **Switching and leaving views.** From Events, `maekctl tui keys Tab` shows Streams (the tab line ends with `sorted by …`), and `maekctl tui keys BTab` shows Events again. In `.ansi` the active tab is `ESC[1m ESC[38;5;0m ESC[48;5;6m 3 Events `. `maekctl tui keys Escape` from Events shows Streams while `maekctl tui status` stays `running`. A second `Escape` ends with `exited 0`. In fresh sessions, `2` then `q` prints `exited 0`, and `3` then `C-c` prints `exited 0`.
- **Quit.** Run `maekctl tui keys q`, then `maekctl tui status`. It prints `exited 0`. `maekctl tui capture tui-after-quit` shows a blank screen (the alternate screen is gone), apart from tmux's own `Pane is dead` line. Run `maekctl tui stop`. Repeat with `Escape` and with `C-c` in place of `q`. Each prints `exited 0`.
- **Startup error.** Run `maekctl tui start -- rtp://localhost:5004`, then `maekctl tui wait 'Error:' 3`. It prints `Error: rtp://localhost:5004: rtp:// needs the IP address …`, and `maekctl tui status` prints `exited 1`. Run `maekctl tui stop`.
- **Unmeasured row and hidden credentials.** Run `P=$(maekctl port); maekctl tui start -- --interval 0.3 rtp://127.0.0.1:$P rtsp://admin:secret@127.0.0.1:1/cam`, then `maekctl tui wait '◌ unmeasured' 10`, then `maekctl tui capture tui-reasons`. The summary reads ` maek  2 streams   1 ◌ unmeasured   1 ✖ down`. The first row reads `◌ unmeasured` with `—` in BITRATE, LOSS, JITTER and FPS and `no packets` in INFO. The second row (NAME `rtsp://127.0.0.1:1…`) reads `✖ down` with `connection failed` in INFO. Then `maekctl tui keys j Enter` and `maekctl tui capture tui-reasons-detail`. The title is ` rtsp://127.0.0.1:1/cam` once (the stream is named after its URL), the status line is ` ✖ down   for 6s   connection failed`, and each chart reads `—   min —   max —`. `maekctl tui keys k` and `maekctl tui capture tui-reasons-detail-rtp` show ` ◌ unmeasured   for 6s   no packets` and `no frame rate for rtp://`. `maekctl tui keys 3` and `maekctl tui capture tui-reasons-events` list `unknown -> unmeasured   no packets` above `unknown -> down         connection failed`. `grep -c secret` on `tui-reasons.txt`, `tui-reasons-detail.txt`, `tui-reasons-detail-rtp.txt` and `tui-reasons-events.txt` prints `0` for each. Finish with `maekctl tui keys q` and `maekctl tui stop`.
- **rtp:// Detail.** With the RTP sender from the preconditions, run `maekctl tui start -- --interval 0.3 rtp://127.0.0.1:$P` (same shell line as `P`), `maekctl tui wait '1 ● healthy' 10`, `maekctl tui keys 2`, and `maekctl tui capture rtp-detail`. The headings read `bitrate  1619 kbps` (200 × (12 + 1000) × 8 / 1000), `loss     0.0%   min 0.0%   max 0.0%`, and `jitter   0.1 ms …`, and the fps chart is replaced by ` fps` over ` no frame rate for rtp://`. Finish with `maekctl tui keys q`, `maekctl tui stop`, and `maekctl fixture stop sender`.

## Gotchas

- Selection is styling only. The plain `.txt` capture cannot show it. `maekctl tui selected LABEL` parses the `.ansi` capture, because tmux writes reverse video as `ESC[7m` or `ESC[0;7m` and a plain grep misses one of them. It reports every reverse-video line, which is why the active tab uses color.
- maek handles one key per pass of its loop and redraws in between, so a capture taken right after `maekctl tui keys` can show a partial result. Wait for the expected text with `maekctl tui wait`, or about half a second, before capturing.
- Pass each key as its own argument to `maekctl tui keys`. A single quoted argument such as `'2 q'` types the characters `2`, space, and `q`. In zsh, an unquoted `$var` is not split into words either.
- Under `sorted by health`, the demo's first incident leaves `studio-feed` alone at the top for about one second (steps 32 to about 41). Then `lobby` goes down and sorts above it, since down is worse than degraded. Press `s` before the incident and capture right after the wait.
- Before a stream's first observation its row is `? unknown`, with its URL in INFO. Live collectors report after one interval, so wait for the state you want with `maekctl tui wait`, not a fixed sleep.
- Charts scale from zero to the window's peak, but never below one unit (1 kbps, 1 %, 1 ms, 1 fps), so 0.1 % loss draws low bars, not full ones. A constant value fills its chart.
- A `wait` that times out saves the screen to `evidence/wait-timeout-*.txt` and prints the TUI status. `exited 1` means maek failed. A startup error stays in the pane's scrollback, which `wait` and `capture` include, so look for `Error:` there.
- tmux's `Pane is dead (status 0, …)` line reports the wrapper shell, not maek. Trust `maekctl tui status` for maek's exit status.
- The NAME and STREAM columns are 18 cells wide, so a URL-named stream is cut off there. Match rows by INFO or by an explicit `name`. Detail shows the full URL.
- The default size is 140x24. Narrower terminals truncate INFO first, and Detail charts show the newest observations that fit. Pass `--size WxH` when the claim is about layout.
- `maekctl tui start` refuses to start while this run's TUI exists, even an exited one. Run `maekctl tui stop` between starts.
