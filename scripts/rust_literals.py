"""Find the comments and literals in Rust source.

One scanner for every script that must not read prose or data as code. The token
forms follow https://doc.rust-lang.org/reference/tokens.html.
"""

from __future__ import annotations

import re
from typing import Iterator, NamedTuple

#: Where a comment or a literal can start. A string is matched whole here. A char
#: or byte literal holds one character or one escape, so a lifetime or a loop
#: label, which has no closing quote, matches nothing. A raw string opens with r,
#: br or cr, any number of hashes and a quote; the lookbehind keeps the end of a
#: name from opening one. The `b` or `c` in front of the other forms is left as
#: code.
_START = re.compile(
    r"(?P<line>//[^\n]*)"
    r"|(?P<block>/\*)"
    r'|(?P<raw>(?<!\w)[bc]?r(?P<hashes>#*)")'
    r'|(?P<string>"[^"\\]*(?:\\.[^"\\]*)*"?)'
    r"|(?P<char>'(?:[^'\\\n]|\\(?:u\{[0-9A-Fa-f_]*\}|x[0-9A-Fa-f]{2}|[^\n]))')",
    re.DOTALL,
)
_BLOCK_MARK = re.compile(r"/\*|\*/")


class Span(NamedTuple):
    """One comment or literal, as offsets into the scanned text."""

    start: int
    end: int
    comment: bool


def _block_end(text: str, start: int) -> int:
    """The offset past the block comment at `start`. Block comments nest."""
    depth = 0
    for mark in _BLOCK_MARK.finditer(text, start):
        depth += 1 if mark.group() == "/*" else -1
        if depth == 0:
            return mark.end()
    return len(text)


def spans(text: str) -> Iterator[Span]:
    """Every comment and literal in `text`, in order. An open one runs to the end."""
    position = 0
    while found := _START.search(text, position):
        kind = found.lastgroup
        position = found.end()
        if kind == "block":
            position = _block_end(text, found.start())
        elif kind == "raw":
            # A raw string has no escapes. It ends at the first quote that is
            # followed by as many hashes as its opener.
            close = '"' + found["hashes"]
            end = text.find(close, position)
            position = len(text) if end < 0 else end + len(close)
        yield Span(found.start(), position, kind in ("line", "block"))
