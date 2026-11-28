# Config and startup

maek reads streams, interval, and thresholds from a TOML file: `-c FILE`, or `$XDG_CONFIG_HOME/maek/config.toml` (falling back to `~/.config/maek/config.toml`) when no URLs are given. URLs on the command line add to the file's streams. A URL listed twice is monitored once. `--interval` overrides the file's interval. Thresholds change the verdicts. Anything maek cannot use stops it at startup with one `Error:` line naming the cause.

## Sub-features

- `config-default-path` reads `$XDG_CONFIG_HOME/maek/config.toml` when maek gets no arguments.
- `config-explicit` reads the file passed with `-c FILE`.
- `config-thresholds` changes verdicts through `[thresholds]` overrides.
- `config-merge` adds command-line URLs to the config's streams and drops duplicate URLs, keeping the first entry's name.
- `config-errors` rejects a missing default file, a file with no streams, an unknown key, and an unreadable `-c` file.
- `startup-errors` rejects a non-positive interval, a bad URL, `rtsps://`, and an `rtp://` host name.

## How to get to it (user POV)

- Run `maek` with no arguments.
- Run `maek -c FILE [urls…] [--interval S]`.

## Driving it with maekctl

Preconditions:

- The baseline from `README.md` holds, with no default config written yet in this run (`maekctl doctor` shows `(absent)`).

- **No config, no streams.** Run `maekctl cli noargs --secs 5 -- --headless`. Exit `1`. stderr is `Error: no streams given; pass stream URLs, use --demo, or list streams in <run>/scratch/config/maek/config.toml`. It names the isolated path, never the user's real one.
- **Default file with no streams.** Run `printf 'interval = 0.5\n' | maekctl config default`, then `maekctl cli noargs-empty --secs 5 -- --headless`. Exit `1`. stderr is `Error: <run>/scratch/config/maek/config.toml lists no streams`.
- **Default file with a stream.** Run `P=$(maekctl port); maekctl fixture rtp cfg -- --port $P --drop-every 20; printf 'interval = 0.5\n[[streams]]\nname = "studio"\nurl = "rtp://127.0.0.1:%s"\n' $P | maekctl config default; maekctl cli default-config --lines 3 --secs 8 -- --headless`. The lines read `studio degraded bitrate=1538kbps loss=5.00%`. Keep the sender running for the next three bullets, which reuse `$P`, so run them in the same command line or record the port.
- **Thresholds.** Run `printf 'interval = 0.5\n[thresholds]\nloss_degraded_pct = 6.0\n[[streams]]\nname = "studio"\nurl = "rtp://127.0.0.1:%s"\n' $P | maekctl config lenient`, then `maekctl cli thresholds --lines 3 --secs 8 -- --headless -c target/verify/current/scratch/lenient.toml`. The same 5 % stream now reads `studio healthy … loss=5.00%`.
- **Interval override.** Run `maekctl cli interval-file --secs 5 -- --headless -c target/verify/current/scratch/lenient.toml`, then `maekctl cli interval-flag --secs 5 -- --headless -c target/verify/current/scratch/lenient.toml --interval 2`. Both exit `124`. `wc -l` gives 9 lines for `interval-file.stdout` (the file's 0.5 s) and 2 lines for `interval-flag.stdout` (the flag's 2 s).
- **Merge and dedupe.** Run `maekctl cli merge --lines 4 --secs 8 -- --headless --demo -c target/verify/current/scratch/lenient.toml rtp://127.0.0.1:$P rtsp://demo.invalid/extra`. Lines alternate `studio …` and `rtsp://demo.invalid/extra …`, two streams only. The duplicate `rtp://127.0.0.1:<P>` has no line of its own. Then `maekctl fixture stop cfg`.
- **Unknown key.** Run `printf 'intervall = 1\n' | maekctl config typo`, then `maekctl cli typo --secs 5 -- --headless -c target/verify/current/scratch/typo.toml`. Exit `1`. stderr is ``Error: invalid config file target/verify/current/scratch/typo.toml: line 1, column 1: unknown field `intervall`, expected one of `interval`, `thresholds`, `streams`, `api_listen`, `api_token` ``.
- **Syntax error next to a password.** Run `printf '[[streams]]\nurl = "rtsp://admin:secret@cam/live" junk\n' | maekctl config bad`, then `maekctl cli cfgleak --secs 3 -- --headless -c target/verify/current/scratch/bad.toml`. Exit `1`. stderr is ``Error: invalid config file target/verify/current/scratch/bad.toml: line 2, column 38: unexpected key or value, expected newline, `#` ``. It never quotes the line, so `grep secret evidence/cfgleak.stderr` finds nothing.
- **Missing -c file.** Run `maekctl cli missing --secs 5 -- --headless -c /nonexistent/maek.toml`. Exit `1`. stderr has `cannot read config file /nonexistent/maek.toml` and `No such file or directory`.
- **Bad interval.** Run `maekctl cli interval-zero --secs 5 -- --demo --headless -i 0`. Exit `1`. stderr is `Error: the interval must be a positive number of seconds`.
- **Bad URL.** Run `maekctl cli bad-url --secs 5 -- --headless 'not a url'`. Exit `1`. stderr names the URL and has `URL contains whitespace or a control character`.

## Gotchas

- `maekctl config default` writes into the run's isolated `XDG_CONFIG_HOME`. Never write to or read `~/.config/maek/config.toml`, which is the user's real file with camera passwords.
- `maekctl config NAME` prints an absolute path, and `cli` runs maek from the repo root, so `target/verify/current/scratch/NAME.toml` works as a relative `-c` path.
- `--demo` with a config simulates the config's streams. Use it to test merging and naming without the network, but never to prove collection.
- The config must not contain unknown keys anywhere, including under `[[streams]]` (`nmae = …` is an error). That is deliberate: a typo should fail loudly.
- The `rtp://` host name and `rtsps://` errors are covered in `rtp-listen.md` and `rtsp-session.md`.
