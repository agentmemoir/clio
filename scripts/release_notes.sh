#!/usr/bin/env bash
# Write release-notes.md for the tag in GITHUB_REF_NAME, from CHANGELOG.md.
# release.yml runs this from the root of the tagged tree. MACOS_LOCAL=true adds
# the line that says where the macOS binary was built.
#
# The release page repeats the changelog section for this version instead of
# generating its own notes. Two accounts of one release drift apart, and the
# generated one is a list of pull request titles that nobody curates for a
# reader deciding whether to upgrade. GitHub still links the tag's commits and
# contributors on the release page.
set -euo pipefail

version="${GITHUB_REF_NAME#v}"
# Reads the section for this version and stops at the next version heading, so a
# neighbouring release cannot leak in. A heading may be written
# `## [1.2.3] - 2026-01-01` or `## 1.2.3 - 2026-01-01`; both are accepted, and
# the comparison is on the version alone. The link definitions that close the
# file also end the section, or they would be published as release notes.
notes="$(awk -v want="$version" '
  /^## / {
    # Take the version as the first token, dropping the brackets that may wrap
    # it. The brackets close before the date, so they are removed from the token
    # rather than from the end of the line.
    h = $0
    sub(/^##[[:space:]]+/, "", h)
    split(h, f, /[[:space:]]+/)
    v = f[1]
    gsub(/[][]/, "", v)
    if (grab) grab = 0
    if (v == want) grab = 1
    next
  }
  /^\[/ { grab = 0 }
  grab { print }
' CHANGELOG.md)"
# A section that is nothing but headings is not notes. Prose counts, so a release
# described in a paragraph alone still passes; a heading with nothing under it
# does not.
body="$(printf '%s\n' "$notes" | sed '/^[[:space:]]*#/d; /^[[:space:]]*$/d')"
if [ -z "$(printf '%s' "$body" | tr -d '[:space:]')" ]; then
  echo "::error::CHANGELOG.md has no changelog entries under [${version}]. Add them before tagging, or the release would ship with no notes."
  exit 1
fi
{
  printf '%s\n\n' "$notes"
  echo "Full changelog: https://github.com/agentmemoir/clio/blob/v${version}/CHANGELOG.md"
  echo
  echo "Install:"
  echo
  echo '```sh'
  echo "curl -fsSL https://agentmemoir.com/s/clio/install.sh | sh"
  echo '```'
} > release-notes.md

# GitHub rejects a release body over 125000 characters. A notes file over 100000
# bytes is replaced by a summary: a link to the full section and one entry count
# per ### heading. A file at or under the threshold is left as it is.
if [ "$(wc -c < release-notes.md)" -gt 100000 ]; then
  {
    echo "The full release notes for ${version} are in [CHANGELOG.md](https://github.com/${GITHUB_REPOSITORY}/blob/v${version}/CHANGELOG.md)."
    awk '
      function show(h, n) { printf "- %s: %d %s\n", h, n, (n == 1 ? "entry" : "entries") }
      /^### / { if (h != "") show(h, n); h = substr($0, 5); n = 0; next }
      /^- / { n++ }
      END { if (h != "") show(h, n) }
    ' release-notes.md
  } > release-notes-summary.md
  mv release-notes-summary.md release-notes.md
fi

if [ "${MACOS_LOCAL:-}" = true ]; then
  printf '\nThe macOS binary in this release was built on a Mac with scripts/release_macos.py, not on a GitHub runner.\n' >> release-notes.md
fi
cat release-notes.md
