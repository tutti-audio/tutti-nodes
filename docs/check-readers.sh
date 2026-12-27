#!/usr/bin/env bash
# Checks that no source file under `crates/` builds a reader of a published cell itself (N110).
#
# A reader built with `Publisher::reader` names no cell, so the graph frees none of the cell's old
# values: a node builds every reader through `PublishedValueReader::new` or
# `PrepareContext::reader`. The script lists every line that calls `.reader()` or
# `Publisher::reader(`, doc examples among them, and fails. It reads text, not types, so each call
# that is no node's reader of a published cell is listed below.
#
# An optional argument names another directory to search in place of `crates/`.
set -u

root=$(cd "$(dirname "$0")/.." && pwd)
searched=${1:-"$root/crates"}

# `file: line`, one allowed call to each entry: the file as it is named under the searched
# directory, and the line without its indentation.
allowed=(
  # The reader of a meter's own seqlock cell, which is no `arc_lend` publisher.
  'tutti-nodes-meter/src/reading.rs: cell: cell.reader(),'
  # The reader of an inlet's own seqlock cell, which is no `arc_lend` publisher.
  'tutti-nodes-inlet/src/position.rs: cell: cell.reader(),'
  # The reader of a host's transport, a seqlock cell, which is no `arc_lend` publisher.
  'tutti-nodes-control/src/transport_source.rs: snapshots: self.snapshots.reader(),'
  # The writer's side of a host's list of notifiers, which is no node's: a new list frees the old.
  'tutti-nodes-control/src/transport_source.rs: let notifier_reader = notifiers.reader();'
  # The reading side of the feedback pair's count, from its writer, which is no published cell.
  'tutti-nodes-feedback/src/ring.rs: self.lost.reader().clone()'
)
# `PublishedValueReader` is what builds a node's readers: it may name the call.
exempt='tutti-nodes-control/src/published.rs'

files=$(find "$searched" -path '*/src/*' -name '*.rs' | sort)
# A search of no file has checked nothing.
if [ -z "$files" ]; then
  echo "no source file found under $searched"
  exit 1
fi

checked=0
failed=0
while read -r file; do
  checked=$((checked + 1))
  name=${file#"$searched"/}
  [ "$name" = "$exempt" ] && continue
  while IFS= read -r line; do
    [ -z "$line" ] && continue
    text=$(printf '%s\n' "${line#*:}" | sed -E 's/^[[:space:]]+//')
    for entry in "${allowed[@]}"; do
      [ "$entry" = "$name: $text" ] && continue 2
    done
    echo "a reader that names no cell: $name:${line%%:*}: $text"
    failed=1
  done <<<"$(grep -n -E '\.reader\(\)|\bPublisher(::<.*>)?::reader\(' "$file")"
done <<<"$files"

echo "checked $checked source files for a reader that names no cell"
[ "$failed" -eq 0 ]
