# Demo mode

`maek --demo` simulates streams instead of touching the network. With no other streams it monitors a built-in set of six. With streams from the command line or a config, it simulates those instead. Each simulated stream follows a fixed sequence seeded by its URL, so the same streams always produce the same observations: long healthy stretches broken by lossy, stalled, or unreachable incidents.

## Sub-features

- `demo-builtin` monitors six built-in streams: `lobby`, `parking-north`, `parking-south`, `loading-dock`, `server-room`, and `studio-feed`.
- `demo-deterministic` produces the same observations on every run.
- `demo-incidents` moves streams from healthy to degraded, down, and unmeasured over time.
- `demo-events` prints the first verdict for each stream and each later change, with its UTC time and cause.
- `demo-given-streams` simulates the streams it is given in place of the built-in set, without connecting to them.

## How to get to it (user POV)

- Run `maek --demo` for the TUI.
- Run `maek --demo --headless` for plain lines.
- Run `maek --demo --headless --events` to see health changes.
- Run `maek --demo <urls…>` or `maek --demo -c FILE` to simulate your own list.

## Driving it with maekctl

Preconditions:

- The baseline from `README.md` holds.

- **Built-in set, headless.** Run `maekctl cli demo-builtin --lines 6 -- --demo --headless`. Exit `0`. stdout has six lines in this order: `lobby`, `parking-north`, `parking-south`, `loading-dock`, `server-room`, `studio-feed`, each `healthy bitrate=…kbps loss=…% jitter=…ms fps=…`. The first line is exactly `lobby healthy bitrate=1730kbps loss=0.22% jitter=4.9ms fps=15.3`.
- **Determinism.** Run `maekctl cli demo-a --lines 600 -- --demo --headless --interval 0.02`, then the same with label `demo-b`. `cmp target/verify/current/evidence/demo-a.stdout target/verify/current/evidence/demo-b.stdout` reports no difference.
- **Incidents.** Run `awk '{print $2}' target/verify/current/evidence/demo-a.stdout | sort | uniq -c`. The counts are `37 degraded`, `22 down`, `541 healthy`. The first non-healthy line is line 192, `studio-feed degraded bitrate=1211kbps loss=3.90% jitter=78.1ms fps=11.2`.
- **Health changes.** Run `maekctl cli events-incident --lines 7 -- --demo --headless --events --interval 0.02`. Exit `0`. Lines 1–6 show `unknown -> healthy` for the six built-in streams in order. The observed first and seventh lines follow. Only the timestamps vary between runs.

  ```text
  2026-11-28T04:31:57Z lobby unknown -> healthy bitrate=1730kbps loss=0.22% jitter=4.9ms fps=15.3
  2026-11-28T04:32:00Z studio-feed healthy -> degraded bitrate=1211kbps loss=3.90% jitter=78.1ms fps=11.2
  ```

- **Unmeasured incident.** Run `maekctl cli demo-long --lines 1000 --secs 60 -- --demo --headless --interval 0.01`. Exit `0`. Line 901 is `lobby unmeasured no packets`. The headless loop takes observations every 100 ms, so it prints at most 60 lines a second here, and the default `--secs 15` stops it at line 900.
- **TUI.** Run `maekctl tui start -- --demo --interval 0.1`, then `maekctl tui wait '6 streams'`, then `maekctl tui capture demo-tui-start`. The Summary panel reads `│ 6 streams   `, a green meter and `   6 healthy │`, and six rows show `rtsp://demo.invalid/…` (and `rtp://239.1.1.1:5004` for `studio-feed`) in INFO. Then `maekctl tui wait '▲ degraded' 15` and `maekctl tui capture demo-tui-incident`. The `studio-feed` row reads `▲ degraded` in yellow while the healthy rows are dim, and the Summary panel counts `5 healthy  1 degraded`. Finish with `maekctl tui keys q` and `maekctl tui stop`.
- **Given streams.** Run `maekctl cli demo-given --lines 2 -- --demo --headless rtsp://admin:secret@10.255.255.1/live rtp://239.9.9.9:5004`. Exit `0`, two `healthy` lines named `rtsp://10.255.255.1/live` and `rtp://239.9.9.9:5004`, no `connection failed` (nothing was contacted), and `grep secret target/verify/current/evidence/demo-given.stdout` finds nothing.

## Gotchas

- `--demo` proves the front ends and health classification on simulated input. It never proves a collector, so use a fixture from `rtp-listen.md` or `rtsp-session.md` for that.
- The first incident comes at step 32 (`studio-feed`). At the default 1 s interval that is about 32 s into the TUI, so pass `--interval 0.1` to see one in about 3 s.
- In demo mode, `down` usually means loss above 10 % (a measured sample), not unreachable. `timed out` outages are rarer and come after the first 300 steps.
- The exact numbers above depend on the stream URLs (the seed) and the simulator. A change to `maek-core/src/collect/sim.rs` changes them legitimately, so re-derive them before calling a mismatch a bug.
