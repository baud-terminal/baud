#!/usr/bin/env bash
# Writes a perf-gate run's figures into the budgets file: the writer behind
# `perf-gate.sh --update`.
#
#   perf-gate-write.sh --budgets <file> --measured <tsv> --isa <isa>
#     --rustc <version> --set-in <date, isa> --out <file> [--hard <n>]
#     [--reason "<why>"] [--only <name>]... [--resolve]
#
# `--measured` holds one `<entry>\t<counter>\t<value>` a line, a band's value
# `<lo> <hi>`. `--hard` is how many checks of the run no figure can answer
# (a vacuous control, runs of one entry that disagreed); any refuses the
# update. A figure equal to its baseline keeps its line, one below it is a
# ratchet, and one above it or new needs `--reason`.
#
# Without `--only`, every entry of this ISA is written from the run and the
# rustc line is the run's. With `--only`, each name a gate (`cells`, all its
# entries) or an entry without its ISA (`cells.cat-1-full-cells`), only those
# entries' tables are written, every count each measured, and every other
# line is copied as it stands, the rustc line too, so `--only` refuses a run
# built by another rustc. `--resolve` prints the entries the names select,
# one a line, and writes nothing.
#
# Exit 0 written (or resolved), 1 refused by the run's figures, 2 a usage
# error, a name that selects nothing, or another rustc under `--only`.
set -euo pipefail

usage() {
  echo 'usage: perf-gate-write.sh --budgets <file> --measured <tsv> --isa <isa> --rustc <version> --set-in <stamp> --out <file> [--hard <n>] [--reason "<why>"] [--only <name>]... [--resolve]' >&2
  exit 2
}

budgets="" measured="" isa="" rustc="" set_in="" out="" reason="" hard=0 resolve=0
only=()
while [ $# -gt 0 ]; do
  case "$1" in
  --resolve) resolve=1 ;;
  --budgets | --measured | --isa | --rustc | --set-in | --out | --hard | --reason | --only)
    [ $# -ge 2 ] || usage
    case "$1" in
    --budgets) budgets=$2 ;;
    --measured) measured=$2 ;;
    --isa) isa=$2 ;;
    --rustc) rustc=$2 ;;
    --set-in) set_in=$2 ;;
    --out) out=$2 ;;
    --hard) hard=$2 ;;
    --reason) reason=$2 ;;
    --only) only+=("$2") ;;
    esac
    shift
    ;;
  *) usage ;;
  esac
  shift
done
[ -f "$budgets" ] && [ -n "$isa" ] || usage

# This ISA's entries in file order, and the gates.
tables=$(awk -v i="$isa" '
  /^\[/ {
    s = $0; sub(/^\[/, "", s); sub(/\].*$/, "", s)
    if (s ~ /^gate\./) { sub(/^gate\./, "", s); print "gate\t" s; next }
    n = split(s, a, "."); if (a[n] == i) print "entry\t" s
  }' "$budgets")

declare -A selected=()
order=()
for name in "${only[@]}"; do
  hit=0
  if printf '%s\n' "$tables" | grep -qxF "gate	$name"; then
    hit=1
    while IFS= read -r e; do
      [ -n "$e" ] || continue
      [ -n "${selected[$e]:-}" ] || order+=("$e")
      selected[$e]=1
    done < <(printf '%s\n' "$tables" | awk -F'\t' -v p="$name." '$1 == "entry" && index($2, p) == 1 { print $2 }')
  fi
  if printf '%s\n' "$tables" | grep -qxF "entry	$name.$isa"; then
    hit=1
    key=$name.$isa
    [ -n "${selected[$key]:-}" ] || order+=("$key")
    selected[$key]=1
  fi
  if [ "$hit" -eq 0 ]; then
    echo "perf-gate: --only $name names no gate and no $isa entry in $(basename "$budgets")" >&2
    exit 2
  fi
done
if [ "$resolve" -eq 1 ]; then
  [ ${#order[@]} -eq 0 ] || printf '%s\n' "${order[@]}"
  exit 0
fi
[ -f "$measured" ] && [ -n "$rustc" ] && [ -n "$set_in" ] && [ -n "$out" ] || usage

rustc_set=$(awk -F'"' '/^rustc *=/ { print $2 }' "$budgets")
if [ ${#only[@]} -gt 0 ] && [ "$rustc_set" != "$rustc" ]; then
  echo "perf-gate: no update: --only keeps the file's rustc ($rustc_set), and this run is $rustc" >&2
  exit 2
fi
if [ "$hard" -gt 0 ]; then
  echo "perf-gate: no update: an entry above failed a check no figure can answer" >&2
  exit 1
fi

# The baselines: one `<entry>\t<counter>\t<value>` a line, a band's `<lo> <hi>`.
baselines=$(awk '
  /^\[/ { s = $0; sub(/^\[/, "", s); sub(/\].*$/, "", s); next }
  s !~ /^gate\./ && /^[a-z0-9.-]+ *= *\{ *value *= *[0-9]+/ {
    k = $0; sub(/ *=.*/, "", k)
    v = $0; sub(/^[^{]*\{ *value *= */, "", v); sub(/[^0-9].*$/, "", v)
    print s "\t" k "\t" v
  }
  s !~ /^gate\./ && /^[a-z0-9.-]+ *= *\{ *lo *= *[0-9]+ *, *hi *= *[0-9]+/ {
    k = $0; sub(/ *=.*/, "", k)
    lo = $0; sub(/^[^{]*\{ *lo *= */, "", lo); sub(/[^0-9].*$/, "", lo)
    hi = $0; sub(/^[^{]*\{ *lo *= *[0-9]+ *, *hi *= */, "", hi); sub(/[^0-9].*$/, "", hi)
    print s "\t" k "\t" lo " " hi
  }' "$budgets")
base_get() { printf '%s\n' "$baselines" | awk -F'\t' -v s="$1" -v k="$2" '$1 == s && $2 == k { print $3 }'; }

mkdir -p "$(dirname "$out")"
part="$out.part"
: >"$part"
raised=0
ratchets=0

# One count's line into the part file: its baseline's line when the figure
# equals it, a ratchet when it fell, the run's reason otherwise.
count_line() {
  local e=$1 k=$2 v=$3 b why fields lo hi blo bhi
  b=$(base_get "$e" "$k")
  if [ "$b" = "$v" ]; then
    awk -v s="$e" -v k="$k" '
      /^\[/ { c = $0; sub(/^\[/, "", c); sub(/\].*$/, "", c); next }
      c == s { x = $0; sub(/ *=.*/, "", x); if (x == k) { print; exit } }' "$budgets" >>"$part"
    return
  fi
  case "$v" in
  *" "*)
    read -r lo hi <<<"$v"
    read -r blo bhi <<<"$b"
    if [ -n "$bhi" ] && [ "$lo" -le "$blo" ] && [ "$hi" -le "$bhi" ]; then
      why="ratchet: lowered from [$blo,$bhi]"
      ratchets=$((ratchets + 1))
    else
      raised=$((raised + 1))
      why=$reason
    fi
    fields="lo = $lo, hi = $hi"
    ;;
  *)
    if [ -n "$b" ] && [ "$v" -lt "$b" ]; then
      why="ratchet: lowered from $b"
      ratchets=$((ratchets + 1))
    else
      raised=$((raised + 1))
      why=$reason
    fi
    fields="value = $v"
    ;;
  esac
  why=${why//\\/\\\\}
  why=${why//\"/\\\"}
  echo "$k = { $fields, set_in = \"$set_in\", reason = \"$why\" }" >>"$part"
}

# One entry's counts, in the run's order.
entry_lines() {
  local e k v
  while IFS='	' read -r e k v; do
    [ "$e" = "$1" ] || continue
    count_line "$e" "$k" "$v"
  done <"$measured"
}

if [ ${#only[@]} -eq 0 ]; then
  # Everything above the first entry stays as written, and other ISAs'
  # entries are kept as they are; the rustc line is the one this run built
  # with. Blank lines are held until a line follows them, so each entry
  # below is set off by exactly one.
  awk -v r="$rustc" -v i="$isa" '
    /^\[/ && $0 !~ /^\[gate\./ {
      s = $0; sub(/^\[/, "", s); sub(/\].*$/, "", s)
      n = split(s, a, "."); keep = (a[n] != i); started = 1
    }
    started && !keep { next }
    /^$/ { blank++; next }
    /^rustc *=/ { $0 = "rustc = \"" r "\"" }
    { for (; blank > 0; blank--) print ""; print }' "$budgets" >"$part"
  last=""
  while IFS='	' read -r e k v; do
    if [ "$e" != "$last" ]; then
      echo >>"$part"
      echo "[$e]" >>"$part"
      last=$e
    fi
    count_line "$e" "$k" "$v"
  done <"$measured"
else
  # Each selected entry's table, header and counts, is replaced in place by
  # the run's; every other line is copied as it stands.
  table=""
  while IFS= read -r line || [ -n "$line" ]; do
    if [ "${line:0:1}" = "[" ]; then
      table=${line#[}
      table=${table%%]*}
      if [ -n "${selected[$table]:-}" ]; then
        echo "$line" >>"$part"
        entry_lines "$table"
        selected[$table]=written
        continue
      fi
    elif [ -n "$line" ] && [ "${selected[${table:-.}]:-}" = written ]; then
      continue
    fi
    printf '%s\n' "$line" >>"$part"
  done <"$budgets"
fi

if [ "$raised" -gt 0 ] && [ -z "$reason" ]; then
  rm -f "$part"
  echo "perf-gate: no update: $raised figures rose or are new, and a raise needs --reason \"<why>\"" >&2
  exit 1
fi
mv "$part" "$out"
echo "perf-gate: wrote $(basename "$budgets") ($raised raised or new, $ratchets ratchets)"
