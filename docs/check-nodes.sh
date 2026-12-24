#!/usr/bin/env bash
# Checks that every node the repository ships has an entry in the table of nodes (N111).
#
# A node is a type with an `impl Node<..> for` it in a source file under `crates/` (a `tests.rs`
# file aside). An entry is a `node:` line of the table, which names the type, with or without its
# path. The script lists every type with no entry, and fails; it fails too on what would hide a
# node from it: two node types of one name, an impl a macro writes, and `Node` under another name.
#
# Optional arguments name another directory to search in place of `crates/`, and another table.
set -u

root=$(cd "$(dirname "$0")/.." && pwd)
searched=${1:-"$root/crates"}
table=${2:-"$root/testing/tutti-nodes-contract/tests/table/table.rs"}

# The code of every source file, without its comments, one file to a line, after the file's name.
sources() {
  find "$searched" -path '*/src/*' -name '*.rs' ! -name tests.rs | sort | while read -r file; do
    printf '%s: %s\n' "${file#"$root"/}" "$(sed 's|//.*||' "$file" | tr '\n' ' ')"
  done
}

# `file type` for every `impl Node<..> for type`.
nodes() {
  sources | while IFS= read -r line; do
    file=${line%%: *}
    printf '%s\n' "$line" |
      grep -o -E '\bNode(<[^<>]*>)?[[:space:]]+for[[:space:]]+[$A-Za-z0-9_:]+' |
      sed -E "s|.*[[:space:]]|$file |; s| .*::| |"
  done
}

found=$(nodes)
# A search that finds nothing has checked nothing.
if [ -z "$found" ]; then
  echo "no node found under $searched"
  exit 1
fi
entries=$(grep -o -E '^[[:space:]]*node:[[:space:]]*[A-Za-z0-9_:]+' "$table" | sed -E 's/.*[[:space:]]//; s/.*:://' | sort -u)
failed=0

hidden=$(sources | grep -E '\bNode[[:space:]]+as[[:space:]]+[A-Z]' | cut -d: -f1)
for file in $hidden; do
  echo "$file imports Node under another name"
  failed=1
done

for name in $(printf '%s\n' "$found" | awk '{print $2}' | sort | uniq -d); do
  echo "two node types are named $name: the table cannot tell them apart"
  failed=1
done

checked=0
while read -r file name; do
  checked=$((checked + 1))
  case $name in
    \$*)
      echo "a macro writes a Node impl ($file)"
      failed=1
      ;;
    *)
      if ! printf '%s\n' "$entries" | grep -q -x "$name"; then
        echo "not in the table: $name ($file)"
        failed=1
      fi
      ;;
  esac
done <<<"$found"

echo "checked $checked nodes against $table"
[ "$failed" -eq 0 ]
