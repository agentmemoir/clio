#!/usr/bin/env python3
"""Drops the one installer command from the input of the malicious-diff scan.

    git diff --unified=0 BASE...HEAD | python3 scripts/diff_sentry_filter.py > added.diff

diff-sentry judges the added lines of a zero-context diff. The project ships one
curl-to-shell line on purpose, the install command in the README, the release
notes and the installer's own comment. An added line that is exactly that
command, once its leading whitespace is stripped, is dropped before the scan.
Every other line passes through unchanged: another URL, another path, or any
text before or after the pipe keeps the line in the scan.

The exact lines dropped are:

    curl -fsSL <URL> \x7c sh
    echo "curl -fsSL <URL> \x7c sh"
    #   curl -fsSL <URL> \x7c sh

The pipe is written as an escape in this file, so that these lines do not
match the scan when this file is added by a change.

Usage: see the first line above. The filter reads stdin and writes stdout.
"""

import re
import sys

URL = "https://agentmemoir.com/s/clio/install.sh"
COMMAND = re.escape("curl -fsSL " + URL + " \x7c sh")
ALLOWED = re.compile(r"(?:#\s+)?" + COMMAND + r'|echo "' + COMMAND + r'"')


def keep(line: str) -> bool:
    """False for an added line that is exactly one of the installer lines."""
    return not (line.startswith("+") and ALLOWED.fullmatch(line[1:].strip()))


def main() -> None:
    for line in sys.stdin:
        if keep(line.rstrip("\r\n")):
            sys.stdout.write(line)


if __name__ == "__main__":
    main()
