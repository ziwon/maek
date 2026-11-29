#!/usr/bin/env python3
"""Check README.md and docs/*.md against the files they link to and the maek binary.

usage: tools/check_docs.py MAEK_BINARY

Run it from the repo root after a build, such as
`tools/check_docs.py target/debug/maek`. It reports, as `file:line: problem`:

  - a relative link or image whose file does not exist
  - a `#anchor` that no heading in the target page makes, using GitHub's
    rule: lower case, punctuation dropped, spaces to hyphens, and -1, -2 on
    repeated headings
  - a flag or subcommand that the docs give to maek but that `maek --help`,
    `maek sense --help` and `maek history --help` do not list

A flag is maek's when it is on a command line that runs maek (`maek ...`,
`$ maek ...`, a path ending in `/maek`, or `cargo run ... -- ...`), checked
against that command's help, or when an inline code span starts with a
flag, such as `--capture IFACE`, checked against all three. Flags of
other tools that the docs name go in OTHER_FLAGS, and never count as
maek's. Exits 1 when anything is wrong.
"""

import re
import subprocess
import sys
from pathlib import Path

# Flags of cargo and of verify-maek's scripts that the docs name, such as
# `--features capture` in maek's own error messages.
OTHER_FLAGS = {
    "--features", "--release", "--workspace", "--all-targets", "--check", "--locked",  # cargo
    "--size", "--lines", "--secs", "--measure", "--noise-only",  # maekctl
    "--streams", "--kind", "--json", "--sender-args", "--bin",  # load_test.py
    "--tls", "--duration", "--drop-every",  # fake_camera.py and rtp_send.py
}

FENCE = re.compile(r"^\s*(```|~~~)")
INLINE_CODE = re.compile(r"`([^`\n]+)`")
LINK = re.compile(r"!?\[[^\]]*\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")
HTML_REF = re.compile(r"<(?:img|a|source)\b[^>]*?\b(?:src|href|srcset)=\"([^\"]+)\"", re.I)
FLAG = re.compile(r"^-(?:-[a-z][a-z0-9-]*|[a-zA-Z])$")


def help_flags(binary: str, *args: str):
    """The flags and subcommands that `binary args --help` lists."""
    out = subprocess.run([binary, *args, "--help"], capture_output=True, text=True, check=True).stdout
    flags, commands, section = set(), set(), None
    for line in out.splitlines():
        if line and not line.startswith(" "):
            section = line.rstrip(":")
            continue
        # A flag's names come before the run of spaces that starts its description.
        names = re.split(r"\s{2,}", line.strip())[0]
        if section == "Commands" and names and names != "help":
            commands.add(names)
        elif section == "Options":
            flags.update(re.findall(r"--?[a-zA-Z][a-z0-9-]*", names))
    return flags, commands


def slug(heading: str) -> str:
    text = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading)
    text = re.sub(r"<[^>]+>", "", text).replace("`", "").strip().lower()
    text = re.sub(r"[^\w\- ]", "", text)
    return text.replace(" ", "-")


def anchors(path: Path):
    found, seen = set(), {}
    in_fence = False
    for line in path.read_text(encoding="utf-8").splitlines():
        if FENCE.match(line):
            in_fence = not in_fence
        elif not in_fence and re.match(r"#{1,6} ", line):
            base = slug(line.lstrip("#"))
            count = seen.get(base, 0)
            seen[base] = count + 1
            found.add(base if count == 0 else "%s-%d" % (base, count))
    return found


def maek_args(command: str):
    """The (subcommand, flags) a shell line passes to maek, or None when it does not run maek."""
    command = re.split(r"\s(?:[|;&>#]|2>)", " " + command.strip())[0].strip()
    command = re.sub(r"^\$\s+", "", command)
    words = command.split()
    while words and re.match(r"^[A-Z_]+=", words[0]):
        words.pop(0)
    if not words:
        return None
    if words[0] == "maek" or words[0].endswith("/maek"):
        args = words[1:]
    elif words[:2] == ["cargo", "run"] and "--" in words:
        args = words[words.index("--") + 1:]
    else:
        return None
    subcommand = None
    if args and re.match(r"^[a-z]+$", args[0]):
        subcommand = args[0]
        args = args[1:]
    return subcommand, [word.split("=")[0] for word in args if FLAG.match(word.split("=")[0])]


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__.strip().split("\n\n")[1], file=sys.stderr)
        return 2
    binary = sys.argv[1]
    main_flags, commands = help_flags(binary)
    known = {None: main_flags}
    for command in sorted(commands):
        known[command] = help_flags(binary, command)[0]
    every_flag = set().union(*known.values())

    root = Path.cwd()
    pages = [root / "README.md"] + sorted((root / "docs").glob("*.md"))
    problems, links, flags = [], 0, 0
    anchor_cache = {}

    def check_flags(where, subcommand, named):
        nonlocal flags
        if subcommand is not None and subcommand not in known:
            problems.append("%s: maek has no subcommand %r" % (where, subcommand))
            return
        for flag in named:
            if flag in OTHER_FLAGS:
                continue
            flags += 1
            if flag not in known[subcommand]:
                shown = "maek %s" % subcommand if subcommand else "maek"
                problems.append("%s: %s has no flag %s" % (where, shown, flag))

    for page in pages:
        in_fence = False
        for number, line in enumerate(page.read_text(encoding="utf-8").splitlines(), 1):
            where = "%s:%d" % (page.relative_to(root), number)
            if FENCE.match(line):
                in_fence = not in_fence
                continue
            if in_fence:
                parsed = maek_args(line)
                if parsed:
                    check_flags(where, *parsed)
                continue
            for code in INLINE_CODE.findall(line):
                parsed = maek_args(code)
                if parsed:
                    check_flags(where, *parsed)
                    continue
                # A span that starts with a flag, such as `--demo --interval 0.1`.
                named = [word.split("=")[0] for word in code.split() if FLAG.match(word.split("=")[0])]
                if not named or not code.startswith(named[0]) or named[0] in OTHER_FLAGS:
                    continue
                for flag in (flag for flag in named if flag not in OTHER_FLAGS):
                    flags += 1
                    if flag not in every_flag:
                        problems.append("%s: maek has no flag %s" % (where, flag))
            prose = INLINE_CODE.sub("", line)
            for target in LINK.findall(prose) + HTML_REF.findall(prose):
                if re.match(r"^[a-z][a-z0-9+.-]*:", target, re.I):
                    continue
                links += 1
                path, _, anchor = target.partition("#")
                file = (page.parent / path).resolve() if path else page
                if not file.exists():
                    problems.append("%s: %s does not exist" % (where, target))
                    continue
                if anchor and file.suffix == ".md":
                    if file not in anchor_cache:
                        anchor_cache[file] = anchors(file)
                    if anchor not in anchor_cache[file]:
                        problems.append("%s: no heading in %s makes #%s" % (where, file.relative_to(root), anchor))
    for problem in problems:
        print(problem)
    print("checked %d pages, %d links, %d maek flags: %s"
          % (len(pages), links, flags, "%d problems" % len(problems) if problems else "ok"))
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
