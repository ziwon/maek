#!/usr/bin/env python3
"""Check that a release tag names the workspace version in Cargo.toml.

usage: tools/check_tag.py TAG

Run it from the repo root. It exits 0 when TAG is `v` followed by the
`version` in `[workspace.package]`, such as `v0.1.0`, and exits 1 when
it is anything else.
"""

import sys
import tomllib
from pathlib import Path


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__.strip().split("\n\n")[1], file=sys.stderr)
        return 2
    tag = sys.argv[1]
    manifest = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))
    version = manifest["workspace"]["package"]["version"]
    if tag != "v" + version:
        print("tag %s does not match version %s in Cargo.toml: expected v%s" % (tag, version, version),
              file=sys.stderr)
        return 1
    print("tag %s matches version %s in Cargo.toml" % (tag, version))
    return 0


if __name__ == "__main__":
    sys.exit(main())
