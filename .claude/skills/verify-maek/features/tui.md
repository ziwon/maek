# TUI

Without `--headless`, maek takes over the terminal. A summary line counts streams by health, a table shows one row per stream (state, name, time in that state, bitrate, loss, jitter, fps, a 20-observation bitrate trend, and info), and a help line sits at the bottom. The user moves the selection with arrows or `j`/`k` and quits with `q`, `Esc`, or `Ctrl-C`. The terminal is restored on exit. Credentials in URLs never appear on screen.

## Sub-features

- `tui-summary` counts streams per health: `● healthy`, `▲ degraded`, `◌ unmeasured`, `✖ down`, `? unknown`.
- `tui-table` shows columns `STATE NAME FOR BITRATE LOSS JITTER FPS TREND INFO`, with `—` for values that were not measured and the reason in INFO. FOR shows `—` until the first observation and resets on each health change.
- `tui-select` moves the reverse-video selection with `j`/`Down` and `k`/`Up`, starting on the first row.
- `tui-quit` exits with status 0 on `q`, `Esc`, or `Ctrl-C`.
- `tui-no-credentials` shows the credential-free URL wherever a URL appears.

## How to get to it (user POV)

- Run `maek <urls…>`, `maek -c FILE`, `maek --demo`, or `maek` with a default config.

## Driving it with maekctl

Preconditions:

- The baseline from `README.md` holds.
- For `tui-table` with a live reason, a silent RTP port is enough: `P=$(maekctl port)` in the same command line.

- **Start.** Run `maekctl tui start -- --demo --interval 0.2`, then `maekctl tui wait '6 streams'`, then `maekctl tui capture tui-start`. Line 1 is ` maek  6 streams   6 ● healthy`. Line 2 is the header `STATE … NAME … FOR … BITRATE … LOSS … JITTER … FPS … TREND … INFO`. The last line is ` q quit   ↑/↓ select`.
- **Initial selection.** Run `maekctl tui selected tui-start`. It prints one line, `3: ● healthy     lobby …`.
- **Move down.** Run `maekctl tui keys j j`, then `maekctl tui capture tui-select-2`, then `maekctl tui selected tui-select-2`. It prints only `5: ● healthy     parking-south …`.
- **Move up.** Run `maekctl tui keys Up`, then `maekctl tui capture tui-select-1`, then `maekctl tui selected tui-select-1`. It prints only `4: ● healthy     parking-north …`.
- **Time in state.** Run `maekctl tui wait '▲ degraded[[:space:]]+studio-feed' 15`, then `maekctl tui capture tui-for`. Rows with a fresh health change show `0s` in FOR while streams healthy since startup show their elapsed seconds. The capture may land on the next observation.
- **Quit.** Run `maekctl tui keys q`, then `maekctl tui status`. It prints `exited 0`. `maekctl tui capture tui-after-quit` shows a blank screen (the alternate screen is gone), apart from tmux's own `Pane is dead` line. Run `maekctl tui stop`. Repeat with `Escape` and with `C-c` in place of `q`. Each prints `exited 0`.
- **Startup error.** Run `maekctl tui start -- rtp://localhost:5004`, then `maekctl tui wait 'Error:' 3`. It prints `Error: rtp://localhost:5004: rtp:// needs the IP address …`, and `maekctl tui status` prints `exited 1`. Run `maekctl tui stop`.
- **Unmeasured row and hidden credentials.** Run `P=$(maekctl port); maekctl tui start -- --interval 0.3 rtp://127.0.0.1:$P rtsp://admin:secret@127.0.0.1:1/cam`, then `maekctl tui wait '◌ unmeasured' 10`, then `maekctl tui capture tui-reasons`. The summary reads ` maek  2 streams   1 ◌ unmeasured   1 ✖ down`. The first row reads `◌ unmeasured` with `—` in BITRATE, LOSS, JITTER and FPS and `no packets` in INFO. The second row (NAME `rtsp://127.0.0.1:1…`) reads `✖ down` with `connection failed` in INFO. `grep -c secret target/verify/current/evidence/tui-reasons.txt` prints `0`. Finish with `maekctl tui keys q` and `maekctl tui stop`.

## Gotchas

- Selection is styling only. The plain `.txt` capture cannot show it. `maekctl tui selected LABEL` parses the `.ansi` capture, because tmux writes reverse video as `ESC[7m` or `ESC[0;7m` and a plain grep misses one of them.
- Before a stream's first observation its row is `? unknown`, with its URL in INFO. Live collectors report after one interval, so wait for the state you want with `maekctl tui wait`, not a fixed sleep.
- A `wait` that times out saves the screen to `evidence/wait-timeout-*.txt` and prints the TUI status. `exited 1` means maek failed. A startup error stays in the pane's scrollback, which `wait` and `capture` include, so look for `Error:` there.
- tmux's `Pane is dead (status 0, …)` line reports the wrapper shell, not maek. Trust `maekctl tui status` for maek's exit status.
- The NAME column is 18 cells wide, so a URL-named stream is cut off there. Match rows by INFO or by an explicit `name`.
- The default size is 140x24. Narrower terminals truncate INFO first. Pass `--size WxH` when the claim is about layout.
- `maekctl tui start` refuses to start while this run's TUI exists, even an exited one. Run `maekctl tui stop` between starts.
