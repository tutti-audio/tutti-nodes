#!/usr/bin/env bash
# Checks that every test the reference names exists, and that no two rules have one number.
#
# A test is named as a backticked snake_case name in a `*Test` paragraph of a chapter of the
# reference. Each name must be the name of a `fn` under `crates/` or `testing/`, or in the sources
# of the `tutti-midi-effects` repository, `tutti-graph-contract`, `-controls`, `-transport` or `-idle` at the revision this
# repository takes; the script lists every name that is not, and fails.
#
# A rule's number is its anchor, `<a id="m12"></a>`: each may stand once in the reference.
#
# An optional argument names another directory to search in place of those, for a tree that
# has tests this one lacks.
set -u

root=$(cd "$(dirname "$0")/.." && pwd)
searched=${1:-}
if [ -z "$searched" ]; then
  metadata=$(cd "$root" && cargo metadata --format-version 1 --locked)
  searched="$root/crates $root/testing"
  # The manifest of each, in a checkout of its repository: the folder of the crate is what is searched.
  # The folder of the tutti-midi-effects checkout holds its other crates, tutti-voice-allocation among them.
  for crate in 'tutti-midi-effects-[^"/]*/[^"/]*' tutti-graph-contract tutti-graph-controls tutti-graph-transport tutti-graph-idle; do
    manifest=$(printf '%s' "$metadata" | grep -o "\"manifest_path\":\"[^\"]*/$crate/Cargo.toml\"" | cut -d'"' -f4)
    [ -n "$manifest" ] || { echo "the sources of ${crate%-\[*} are not found"; exit 1; }
    searched="$searched ${manifest%/Cargo.toml}"
  done
fi
book="$root/docs/reference/src"
missing=0
checked=0

# The text of every `*Test` paragraph, one line each.
paragraphs() {
  find "$book" -name '*.md' | sort | while read -r file; do
    sed -z 's/\n\n/\x01/g; s/\n/ /g; s/\x01/\n/g' "$file" | grep -E '^\*Test' | sed "s|^|${file#"$root"/}: |"
  done
}

# Prints each snake_case name in backticks, one per line.
names() {
  grep -o -E '`[a-z][a-z0-9]*(_[a-z0-9]+)+`' | tr -d '`'
}

while IFS= read -r line; do
  where=${line%%: *}
  for name in $(printf '%s\n' "$line" | names | sort -u); do
    checked=$((checked + 1))
    # shellcheck disable=SC2086
    if ! grep -r -q -E "fn ${name}\b" $searched --include='*.rs'; then
      echo "missing: $name ($where)"
      missing=$((missing + 1))
    fi
  done
done < <(paragraphs)

doubled=$(grep -r -h -o -E '<a id="[^"]+">' "$book" --include='*.md' | sort | uniq -d)
[ -z "$doubled" ] || printf 'used twice: %s\n' "$doubled"

echo "checked $checked test names, $missing missing"
[ "$missing" -eq 0 ] && [ -z "$doubled" ]
