#!/usr/bin/env bash
# **The counter gate's controls**: `bash tools/scripts/perf-gate-controls.sh
# [aa] [rise] [layout] [harness] [missing] [crash] [spread] [jobs] [fresh] [cgroup] [old <rev>]`,
# all but `old` when none is
# named. Each shows one thing the gate (`tools/scripts/perf-gate.sh`) must do,
# against a baseline it sets itself:
#
#   * `aa`: the same binary measured twice gives identical D1mw bands on
#     every ingest entry, and the gate passes.
#   * `rise`: a bench that stores one extra 64-byte line per input byte,
#     into a static buffer the size of L1, inside the read the gate counts
#     (`ingest2::one_read`), lifts every plant: each ingest entry's
#     band clears the baseline's by more than 2%, and the gate fails with
#     "the band rose".
#   * `layout`: more static data in the bench, `PERF_GATE_CONTROLS_PAD`
#     bytes (256 when unset), moves where the binary's data falls in the
#     sets and nothing else: no band rises, at least one reads "no result
#     (bands overlap)", and the gate passes.
#   * `harness`: a change to `ingest2`'s harness alone, a value its timed
#     loop updates each chunk outside the read it hands the core and keeps
#     live across the loop, builds another binary and moves no ingest
#     entry's `Ir`: each equals the baseline's.
#   * `missing`: a plant run whose counts lack D1mw (`PERF_GATE_DROP`) fails
#     every ingest entry with "MISSING D1mw at plant 00200".
#   * `crash`: a bench that aborts at plant 00200 fails every ingest entry
#     with "vacuous at p00200-64", naming the signal it died of, and keeps
#     that run's log where the gate says, holding valgrind's report of it.
#   * `spread`: sniff.cat's d1-128.d1mw, pinned with `spread = 2`, and a
#     planted figure (`PERF_GATE_PLANT`): two more misses with `Ir`
#     unchanged pass, the same two with `Ir` one higher fail, and three
#     more fail.
#   * `jobs`: ingest.cat's runs, its nine plants at both line sizes, its
#     A/A and the control, through a stand-in for valgrind that sleeps a
#     second, loads nothing, and counts how many run at once: under
#     `PERF_GATE_JOBS=4`, never more than four, and more than one.
#   * `fresh`: turn.cat read with a line planted in a baud-wayland source,
#     then with the source back as it was, at its own older time: the
#     second run's build of `baud` compiles baud-wayland again, by the
#     gate's own log.
#   * `cgroup`: cells.yes-1-1-incremental-cells read from two leaves of the
#     control's own cgroup, one named with 1 byte and one with 200, reads
#     the same figures. Every renderer the bench makes asks for the
#     machine's parallelism, which reads the bench's cgroup and copies its
#     path to the heap, so a path of another length moves where the bench's
#     buffers fall. The leaves are made in the control's own cgroup, so it
#     runs under `team run`, whose scope is the run's.
#   * `old <rev>`: the gate as it is at <rev>, baseline set and then run on
#     the `layout` bench, to show what that gate reads of a layout move.
#
# The tree (its tracked files and the new ones git does not ignore, as the
# gate copies them) is copied to `target/perf-gate-controls/run/tree`, and
# the bench changes are made there, never here. The gate runs in that copy
# and builds where every tree's gate builds, the main checkout's
# `target/perf-gate`, so the baseline and every control build at one path. The copy is the run's own: one run holds the place at
# a time, a copy a killed run left is removed before the next one copies,
# and the copy is removed when this script exits, after its logs are kept
# in `target/perf-gate-controls/logs/<time>`, whose path is printed. Exits
# non-zero when any control did not do what it shows.
set -eu
cd "$(dirname "$0")/../.." || exit 1
pad=${PERF_GATE_CONTROLS_PAD:-256}
case "$pad" in
'' | *[!0-9]*)
  echo "controls: PERF_GATE_CONTROLS_PAD=$pad is not a byte count" >&2
  exit 2
  ;;
esac
root=$(pwd -P)

controls=()
old=""
while [ $# -gt 0 ]; do
  case "$1" in
  aa | rise | layout | harness | missing | crash | spread | jobs | fresh | cgroup) controls+=("$1") ;;
  old)
    [ $# -ge 2 ] || {
      echo 'usage: tools/scripts/perf-gate-controls.sh [aa] [rise] [layout] [harness] [missing] [crash] [spread] [jobs] [fresh] [cgroup] [old <rev>]' >&2
      exit 2
    }
    old=$2
    shift
    ;;
  *)
    echo 'usage: tools/scripts/perf-gate-controls.sh [aa] [rise] [layout] [harness] [missing] [crash] [spread] [jobs] [fresh] [cgroup] [old <rev>]' >&2
    exit 2
    ;;
  esac
  shift
done
[ "${#controls[@]}" -gt 0 ] || [ -n "$old" ] || controls=(aa rise layout harness missing crash spread jobs fresh cgroup)
want() {
  local c
  for c in "${controls[@]}"; do [ "$c" = "$1" ] && return 0; done
  return 1
}

place=$root/target/perf-gate-controls
mkdir -p "$place/logs"
exec 8>"$place/lock"
if ! flock -n 8; then
  echo "controls: another run holds $place; waiting for it to finish"
  flock 8
fi
scratch=$place/run
logs=$place/logs/$(date -u +%Y%m%dT%H%M%SZ)
rm -rf "$scratch"
mkdir -p "$scratch" "$logs"
trap 'cp "$scratch"/*.log "$logs"/ 2>/dev/null; rm -rf "$scratch"' EXIT
echo "controls: working in $scratch, logs kept in $logs"
# copy: the tree, as the gate copies it, into `$into`, made a repository.
copy() {
  mkdir -p "$into"
  git -C "$root" ls-files -z --cached --others --exclude-standard |
    tar --null -C "$root" -T - -cf - | tar -C "$into" -xf -
  git -C "$into" init -q
  git -C "$into" add -A
}
src=$scratch/tree
into=$src
copy
bench=crates/baud-bench/benches/ingest2.rs
cp "$src/$bench" "$scratch/ingest2.rs.base"

# gate <tree> <log> <arg>...: one gate run in <tree>, its output in <log>
# and its exit status echoed.
gate() {
  local tree=$1 log=$2 s=0
  shift 2
  bash "$tree/tools/scripts/perf-gate.sh" "$@" >"$log" 2>&1 || s=$?
  echo "$s"
}
# figures <log> <pattern>: one `<entry> <figure>` line for each figure of
# an ingest entry's verdict that matches <pattern>, an awk pattern.
figures() {
  awk -v p="$2" '/^(ok  |WARN|FAIL) ingest\./ {
    e = $2; sub(/:$/, "", e)
    for (i = 3; i <= NF; i++) if ($i ~ p) print e, $i
  }' "$1"
}
# bands <log>: one `<entry> <counter>=[lo,hi]` line for each band a run
# measured.
bands() { figures "$1" '^d1-[0-9]+\\.d1mw=\\['; }
# irs <log>: one `<entry> ir=<count>` line for each ingest entry a run
# counted.
irs() { figures "$1" '^ir=[0-9]+$'; }
# ingest2_hash <log>: the sha256 of the ingest2 binary a run measured.
ingest2_hash() { sed -n 's/^perf-gate: binary ingest2 sha256 //p' "$1"; }
# edit <file> <anchor> <text>: puts <text> after the one line that is
# exactly <anchor>, or stops when the anchor is not there exactly once.
edit() {
  local n
  n=$(grep -cxF -- "$2" "$1" || true)
  [ "$n" -eq 1 ] || {
    echo "controls: the anchor '$2' is in $1 $n times, not once"
    exit 1
  }
  awk -v a="$2" -v t="$3" '{ print } $0 == a { print t }' "$1" >"$1.edited"
  mv "$1.edited" "$1"
}
plant_rise() {
  edit "$src/$bench" '    t.write_at(BytePos::ZERO, bytes);' \
    '    static L1: [std::sync::atomic::AtomicU8; 49152] =
        [const { std::sync::atomic::AtomicU8::new(0) }; 49152];
    let mut line = 0usize;
    for &byte in bytes {
        L1[line].store(byte, std::sync::atomic::Ordering::Relaxed);
        line += 64;
        if line == 49152 {
            line = 0;
        }
    }
    std::hint::black_box(&L1);'
}
plant_harness() {
  edit "$src/$bench" '    let mut per_rep = Vec::with_capacity(reps);' \
    '    let mut planted = 0usize;'
  edit "$src/$bench" '            at += n;' \
    '            planted = planted.rotate_left(5) ^ n;'
  edit "$src/$bench" '        per_rep.push((t0.elapsed().as_secs_f64(), at));' \
    '        std::hint::black_box(planted);'
}
plant_layout() {
  printf '\n#[used]\nstatic PLANTED_RODATA: [u8; %d] = [0x5a; %d];\n' "$pad" "$pad" >>"$1/$bench"
}
restore() { cp "$scratch/ingest2.rs.base" "$src/$bench"; }
plant_crash() {
  edit "$src/$bench" '            eprintln!("heap plant: {v} B");' \
    '            if v == "00200" {
                std::process::abort();
            }'
}

failed=0
verdict() {
  if [ "$2" = ok ]; then
    echo "control $1: ok: $3"
  else
    echo "control $1: FAILED: $3"
    failed=$((failed + 1))
  fi
}

# The base every control but `fresh` and `cgroup` reads against.
based=0
for c in "${controls[@]}"; do
  [ "$c" = fresh ] || [ "$c" = cgroup ] || based=1
done
if [ "$based" -eq 1 ]; then
  s=$(gate "$src" "$scratch/base.log" --update --reason "controls: the base")
  [ "$s" -eq 0 ] || {
    cat "$scratch/base.log"
    echo "controls: the baseline run exited $s"
    exit 1
  }
  echo "controls: baseline set; bands:"
  bands "$scratch/base.log" | sed 's/^/  /'
fi

if want aa; then
  s=$(gate "$src" "$scratch/aa.log")
  grep -E '^(ok  |WARN|FAIL) ingest\.|^perf-gate:' "$scratch/aa.log" | sed 's/^/  /'
  if [ -z "$(bands "$scratch/aa.log")" ]; then
    verdict aa no "the run measured no band"
  elif [ "$s" -eq 0 ] && diff <(bands "$scratch/base.log") <(bands "$scratch/aa.log") >/dev/null; then
    verdict aa ok "every band identical to the baseline's, and the gate passed"
  else
    verdict aa no "exit $s; bands: $(diff <(bands "$scratch/base.log") <(bands "$scratch/aa.log") | tr '\n' ' ')"
  fi
fi

if want rise; then
  plant_rise
  s=$(gate "$src" "$scratch/rise.log")
  restore
  grep -E '^(ok  |WARN|FAIL) ingest\.|^perf-gate:' "$scratch/rise.log" | sed 's/^/  /'
  n=$(grep -c '^FAIL ingest\..*the band rose' "$scratch/rise.log" || true)
  all=$(grep -c '^\(ok  \|WARN\|FAIL\) ingest\.' "$scratch/rise.log" || true)
  if [ "$s" -ne 0 ] && [ "$n" -gt 0 ] && [ "$n" -eq "$all" ]; then
    verdict rise ok "the gate failed, the band rose on $n of $all ingest entries"
  else
    verdict rise no "exit $s, the band rose on $n of $all ingest entries"
  fi
fi

if want layout; then
  plant_layout "$src"
  s=$(gate "$src" "$scratch/layout.log")
  restore
  grep -E '^(ok  |WARN|FAIL) ingest\.|^perf-gate:' "$scratch/layout.log" | sed 's/^/  /'
  rose=$(grep -c 'the band rose' "$scratch/layout.log" || true)
  overlap=$(grep -o 'no result (bands overlap)' "$scratch/layout.log" | wc -l)
  moved=$(diff <(bands "$scratch/base.log") <(bands "$scratch/layout.log") | grep -c '^>' || true)
  if [ "$s" -eq 0 ] && [ "$rose" -eq 0 ] && [ "$overlap" -gt 0 ]; then
    verdict layout ok "the gate passed; $moved bands moved, none rose, $overlap read no result (bands overlap)"
  else
    verdict layout no "exit $s; $rose bands rose, $overlap overlapped, $moved moved"
  fi
fi

if want harness; then
  plant_harness
  s=$(gate "$src" "$scratch/harness.log" --only ingest)
  restore
  grep -E '^(ok  |WARN|FAIL) ingest\.|^perf-gate:' "$scratch/harness.log" | sed 's/^/  /'
  a=$(ingest2_hash "$scratch/base.log")
  b=$(ingest2_hash "$scratch/harness.log")
  join <(irs "$scratch/base.log" | sort) <(irs "$scratch/harness.log" | sort) >"$scratch/harness-irs.log"
  all=$(irs "$scratch/base.log" | awk 'END { print NR }')
  same=$(awk 'NF == 3 && $2 == $3' "$scratch/harness-irs.log" | awk 'END { print NR }')
  moved=$(awk 'NF == 3 && $2 != $3 {
    a = $2; b = $3; sub(/^ir=/, "", a); sub(/^ir=/, "", b)
    printf " %s %d -> %d (%+d);", $1, a, b, b - a
  }' "$scratch/harness-irs.log")
  if [ -z "$a" ] || [ -z "$b" ] || [ "$a" = "$b" ]; then
    verdict harness no "the planted harness built no other ingest2 (base ${a:-none}, planted ${b:-none})"
  elif [ "$all" -gt 0 ] && [ "$same" -eq "$all" ]; then
    verdict harness ok "exit $s; the planted harness built another ingest2, and Ir equals the base's on $same of $all ingest entries"
  else
    verdict harness no "exit $s; Ir equals the base's on $same of $all ingest entries;$moved"
  fi
fi

if want missing; then
  export PERF_GATE_DROP=00200,64,D1mw
  s=$(gate "$src" "$scratch/missing.log")
  unset PERF_GATE_DROP
  grep -E '^(ok  |WARN|FAIL) ingest\.|^perf-gate:' "$scratch/missing.log" | sed 's/^/  /'
  n=$(grep -c '^FAIL ingest\..*MISSING D1mw at plant 00200' "$scratch/missing.log" || true)
  all=$(grep -c '^\(ok  \|WARN\|FAIL\) ingest\.' "$scratch/missing.log" || true)
  if [ "$s" -ne 0 ] && [ "$n" -gt 0 ] && [ "$n" -eq "$all" ]; then
    verdict missing ok "the gate failed, MISSING D1mw at plant 00200 on $n of $all ingest entries"
  else
    verdict missing no "exit $s, MISSING on $n of $all ingest entries"
  fi
fi

if want spread; then
  cp "$src/tools/perf-budgets.toml" "$scratch/spread-budgets.toml"
  s=$(gate "$src" "$scratch/spread-base.log" --update --only sniff.cat --reason "controls: the base")
  sed -i '/^\[sniff\.cat\.x86_64\]/,/^\[/ s/^\(d1-128\.d1mw = { value = [0-9]*\),/\1, spread = 2,/' "$src/tools/perf-budgets.toml"
  n=$(awk '/^\[/ { t = $0 } t == "[sniff.cat.x86_64]" && /^d1-128\.d1mw = \{ value = [0-9]+, spread = 2,/ { n++ } END { print n + 0 }' "$src/tools/perf-budgets.toml")
  read_=""
  bad=$([ "$s" -eq 0 ] && [ "$n" -eq 1 ] && echo 0 || echo 1)
  for p in "pass|sniff.cat.x86_64,d1-128.d1mw,2" "fail|sniff.cat.x86_64,d1-128.d1mw,2;sniff.cat.x86_64,ir,1" "fail|sniff.cat.x86_64,d1-128.d1mw,3"; do
    export PERF_GATE_PLANT=${p#*|}
    gate "$src" "$scratch/spread.log" --only sniff.cat >/dev/null
    unset PERF_GATE_PLANT
    grep -E '^(ok  |WARN|FAIL) sniff\.cat\.x86_64:|^perf-gate: planted' "$scratch/spread.log" | sed 's/^/  /'
    planted=$(grep -c '^perf-gate: planted ' "$scratch/spread.log" || true)
    if grep -q '^FAIL sniff\.cat\.x86_64:' "$scratch/spread.log"; then got=fail; else got=pass; fi
    want_=$(tr ';' '\n' <<<"${p#*|}" | grep -c .)
    read_="$read_ ${p#*|}: $got ($planted of $want_ planted);"
    [ "$got" = "${p%%|*}" ] && [ "$planted" -eq "$want_" ] || bad=1
  done
  cp "$scratch/spread-budgets.toml" "$src/tools/perf-budgets.toml"
  if [ "$bad" -eq 0 ]; then
    verdict spread ok "base exit $s, spread pinned;$read_"
  else
    verdict spread no "base exit $s, $n spread lines;$read_"
  fi
fi

if want jobs; then
  d=$scratch/jobs
  mkdir -p "$d"
  echo 0 >"$d/now"
  echo 0 >"$d/max"
  echo 0 >"$d/total"
  flk=$(command -v flock)
  # The gate's run line clears the environment, so every path is written in.
  cat >"$d/valgrind" <<WRAP
#!/bin/sh
(
  $flk 9
  read n <"$d/now"; read m <"$d/max"; read t <"$d/total"
  n=\$((n + 1)); echo \$n >"$d/now"; echo \$((t + 1)) >"$d/total"
  [ "\$m" -ge "\$n" ] || echo \$n >"$d/max"
) 9>"$d/lock"
sleep 1
s=\$?
( $flk 9; read n <"$d/now"; echo \$((n - 1)) >"$d/now" ) 9>"$d/lock"
exit \$s
WRAP
  chmod +x "$d/valgrind"
  # ingest.cat alone starts at most 13 runs at once, so the cap is set
  # below that: a gate that ignores it goes over.
  cap=4
  s=$(PATH="$d:$PATH" PERF_GATE_JOBS=$cap gate "$src" "$scratch/jobs.log" --only ingest.cat)
  read -r max <"$d/max"
  read -r total <"$d/total"
  if [ "$total" -gt "$cap" ] && [ "$max" -gt 1 ] && [ "$max" -le "$cap" ]; then
    verdict jobs ok "exit $s; $total runs, at most $max at once (cap $cap)"
  else
    verdict jobs no "exit $s; $total runs, at most $max at once (cap $cap)"
  fi
fi

if want crash; then
  plant_crash
  s=$(gate "$src" "$scratch/crash.log")
  restore
  grep -E '^(ok  |WARN|FAIL) ingest\.|^perf-gate:' "$scratch/crash.log" | sed 's/^/  /'
  all=$(grep -c '^\(ok  \|WARN\|FAIL\) ingest\.' "$scratch/crash.log" || true)
  named=$(grep -c '^FAIL ingest\..*vacuous at p00200-64: .*signal 6 (SIGABRT)' "$scratch/crash.log" || true)
  # Each named failure's kept log holds valgrind's report of the signal.
  held=0
  while read -r kept; do
    grep -q 'Process terminating with default action of signal 6 (SIGABRT)' "$kept" && held=$((held + 1))
  done < <(sed -n 's/^FAIL ingest\..*vacuous at p00200-64: .*log kept at \([^ ;]*\).*/\1/p' "$scratch/crash.log")
  if [ "$s" -ne 0 ] && [ "$named" -gt 0 ] && [ "$named" -eq "$all" ] && [ "$held" -eq "$all" ]; then
    verdict crash ok "the gate failed, the abort named on $named of $all ingest entries, each log kept with valgrind's report"
  else
    verdict crash no "exit $s, the abort named on $named of $all ingest entries, $held kept logs hold valgrind's report"
  fi
fi

if want fresh; then
  unit=crates/baud-wayland/src/lib.rs
  cp -p "$src/$unit" "$scratch/unit.base"
  printf '\n// planted\n' >>"$src/$unit"
  gate "$src" "$scratch/fresh-plant.log" --only turn.cat >/dev/null
  # The base back, with its own time, older than the planted unit's compile.
  cp -p "$scratch/unit.base" "$src/$unit"
  gate "$src" "$scratch/fresh.log" --only turn.cat >/dev/null
  # What each run's build of `baud` compiled, from the gate's own log.
  planted=$(grep -h '^perf-gate: baud+turn-bench compiled ' "$scratch/fresh-plant.log" || true)
  based=$(grep -h '^perf-gate: baud+turn-bench compiled ' "$scratch/fresh.log" || true)
  if [ -z "$planted" ] || [ -z "$based" ]; then
    verdict fresh no "a run's log names no build of baud+turn-bench"
  elif ! grep -qw baud_wayland <<<"$planted"; then
    verdict fresh no "the planted run did not compile baud-wayland: $planted"
  elif grep -qw baud_wayland <<<"$based"; then
    verdict fresh ok "the run after the planted one compiled baud-wayland again from the base, whose time is older"
  else
    verdict fresh no "the run after the planted one did not compile baud-wayland, so it measured the planted unit"
  fi
fi

if want cgroup; then
  # The control's own cgroup, and a leaf of it for each run, which the run
  # moves itself into before the gate starts.
  cg=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)
  short=$cg/c
  long=$cg/$(printf 'c%.0s' $(seq 200))
  if ! mkdir "$short" "$long"; then
    verdict cgroup no "the control's cgroup $cg takes no leaf of its own: run the controls under team run"
  else
    for leaf in "$short" "$long"; do
      tag=short
      [ "$leaf" = "$short" ] || tag=long
      (
        echo "$BASHPID" >"$leaf/cgroup.procs"
        gate "$src" "$scratch/cgroup-$tag.log" --only cells.yes-1-1-incremental-cells >/dev/null
      )
    done
    rmdir "$short" "$long" || echo "controls: a leaf of $cg could not be removed"
    a=$(grep -E '^(ok  |WARN|FAIL) cells\.yes-1-1-incremental-cells\.' "$scratch/cgroup-short.log" || true)
    b=$(grep -E '^(ok  |WARN|FAIL) cells\.yes-1-1-incremental-cells\.' "$scratch/cgroup-long.log" || true)
    printf '  from 1 byte:    %s\n  from 200 bytes: %s\n' "$a" "$b"
    if [ -z "$a" ] || [ -z "$b" ]; then
      verdict cgroup no "a run read no figures for the entry"
    elif [ "$a" = "$b" ]; then
      verdict cgroup ok "the entry read the same from a leaf named with 1 byte and one with 200"
    else
      verdict cgroup no "the entry read apart from a leaf named with 1 byte and one with 200"
    fi
  fi
fi

if [ -n "$old" ]; then
  was=$scratch/old
  into=$was
  copy
  git -C "$root" show "$old:tools/scripts/perf-gate.sh" >"$was/tools/scripts/perf-gate.sh"
  git -C "$root" show "$old:tools/perf-budgets.toml" >"$was/tools/perf-budgets.toml"
  # A gate that takes its place from `PERF_GATE_TREE` builds inside this copy too.
  export PERF_GATE_TREE=$was/target/perf-gate
  s=$(gate "$was" "$scratch/old-base.log" --update --reason "controls: the base")
  [ "$s" -eq 0 ] || {
    cat "$scratch/old-base.log"
    echo "controls: the baseline run of the gate at $old exited $s"
    exit 1
  }
  plant_layout "$was"
  s=$(gate "$was" "$scratch/old-layout.log")
  grep -E '^(ok  |WARN|FAIL) ingest\.|^perf-gate:' "$scratch/old-layout.log" | sed 's/^/  /'
  n=$(grep -c 'D1mw: reason required' "$scratch/old-layout.log" || true)
  echo "control old: the gate at $old on the layout bench exited $s, D1mw failed on $n figures"
fi

[ "$failed" -eq 0 ] || {
  echo "controls: $failed did not do what they show"
  exit 1
}
echo "controls: every control did what it shows"
