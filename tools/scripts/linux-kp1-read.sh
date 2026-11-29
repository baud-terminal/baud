#!/usr/bin/env bash
# Reads a `linux-kp1.sh` run: per arm, over every round but the first, the
# median, quartiles and 95th percentile of the shown keys' latency in ms,
# each round's median, and the keys not shown or whose rect moved before
# the key. Then the gates, each failure an `INVALID <gate> <arm>[ r<round>]:
# <why>` line, and the reader exits 1 on any:
#
#   G12  every arm shows at least 90% of its keys (a key not shown has no
#        latency, and an arm that shows none has no number at all);
#        baud-slow, baud with a child that echoes 20 ms late, is in the run
#        and reads behind baud by 20 ms to 20 ms + one refresh + 10 ms, its
#        round medians all above baud's: a probe that cannot see a known
#        20 ms cannot be trusted with a difference.
#        Every launch watched the first cell's rect its calibration shot
#        found (r<N>-<arm>.rect), inside the output, not a fixed rect a
#        padded terminal's key would miss.
#   G10  where meta.txt says every arm draws one face and size, each
#        launch's cell (its rect) is as wide as baud's and within a pixel
#        of its height, and every baud launch's first face is DejaVu Sans
#        Mono: a latency drawn at another size is other work.
#   G13  where meta.txt says the frames were counted, every launch has a
#        count with frames between the marks round its keys and every
#        request read; the reader prints each arm's frames a key.
#   G6   every baud launch's log names the device it drew on (its last
#        `gpu:` line), so no baud number is a CPU-drawn one by accident. A
#        build that logs no gpu: line in any launch has no GPU path: its
#        numbers are CPU-drawn, and the reader says so.
#
#   tools/scripts/linux-kp1-read.sh <outdir>
#
# A quantile is the exclusive one, Python's `statistics.quantiles` default:
# rank (n + 1) p, linear between the two ranks about it. A p95 between two
# refreshes' worth of keys lands between them, and other definitions read it
# far apart.
set -uo pipefail
out=${1:?usage: tools/scripts/linux-kp1-read.sh <outdir>}
# q(sorted values, count, fraction), ranks clamped to the ends.
quant='function q(v, n, p,  h, lo) { h = (n + 1) * p; if (h < 1) h = 1; if (h > n) h = n; lo = int(h); return lo >= n ? v[n] : v[lo] + (h - lo) * (v[lo + 1] - v[lo]) }'
# A shown key's latency in ms; a key not shown or not idle has none.
# shellcheck disable=SC2016 # an awk program
shown='$1 == "key" && $4 == "latency_us" { print $5 / 1000 }'
invalid=$(mktemp) || exit 1
trap 'rm -f "$invalid"' EXIT
mapfile -t arms < <(find "$out" -name 'r*-*.txt' | sed 's|.*/r[0-9]*-||; s|\.txt$||' | sort -u)
median() { sort -g | awk "$quant"' { v[NR] = $1 } END { if (NR) printf "%.2f", q(v, NR, 0.5) }'; }
# The median of each round's file of <arm> after round 0, one a line.
round_medians() { # arm
  local f
  while read -r f; do
    awk "$shown" "$f" | median
    echo
  done < <(find "$out" -name "r*-$1.txt" ! -name 'r0-*' | sort -V)
}
printf '%-10s %6s %13s %6s  %-20s %s\n' arm median IQR p95 'round medians' 'not shown, not idle'
for arm in "${arms[@]}"; do
  mapfile -t files < <(find "$out" -name "r*-$arm.txt" ! -name 'r0-*' | sort -V)
  [ ${#files[@]} -gt 0 ] || continue
  rounds=$(round_medians "$arm" | paste -sd, - | sed 's/,/, /g')
  n_shown=$(cat "${files[@]}" | awk "$shown" | wc -l)
  n_miss=$(cat "${files[@]}" | awk '$1 == "key" && $4 == "not-shown"' | wc -l)
  n_idle=$(cat "${files[@]}" | awk '$1 == "key" && $4 == "not-idle"' | wc -l)
  total=$((n_shown + n_miss + n_idle))
  if [ "$n_shown" -eq 0 ]; then
    printf '%-10s %6s %13s %6s  %-20s %s\n' "$arm" - - - - "$n_miss, $n_idle"
  else
    cat "${files[@]}" | awk "$shown" | sort -g |
      awk -v arm="$arm" -v rounds="$rounds" -v miss="$n_miss, $n_idle" "$quant"' { v[NR] = $1 } END {
        printf "%-10s %6.2f %6.2f-%-6.2f %6.2f  %-20s %s\n", arm, q(v, NR, 0.5), q(v, NR, 0.25), q(v, NR, 0.75), q(v, NR, 0.95), rounds, miss }'
  fi
  if [ "$total" -eq 0 ] || [ $((n_shown * 10)) -lt $((total * 9)) ]; then
    echo "INVALID G12 $arm: $n_shown of $total keys shown, under 90%" >>"$invalid"
  fi
done
# G12: the probe's own check, baud-slow against baud.
if ! printf '%s\n' "${arms[@]}" | grep -qx baud-slow; then
  echo "INVALID G12 baud-slow: no baud-slow arm, so the probe is unchecked" >>"$invalid"
elif printf '%s\n' "${arms[@]}" | grep -qx baud; then
  rate=$(grep -o '"refreshRate":[0-9.]*' "$out/meta.txt" | head -1 | cut -d: -f2)
  slow=$(find "$out" -name 'r*-baud-slow.txt' ! -name 'r0-*' -exec cat {} + | awk "$shown" | median)
  fast=$(find "$out" -name 'r*-baud.txt' ! -name 'r0-*' -exec cat {} + | awk "$shown" | median)
  slow_lo=$(round_medians baud-slow | grep . | sort -g | head -1)
  fast_hi=$(round_medians baud | grep . | sort -g | tail -1)
  awk -v rate="${rate:-0}" -v s="${slow:-0}" -v f="${fast:-0}" -v sl="${slow_lo:-0}" -v fh="${fast_hi:-0}" 'BEGIN {
    d = s - f; p = rate > 0 ? 1000 / rate : 0; hi = 20 + p + 10
    if (p == 0) printf "INVALID G12 baud-slow: meta.txt gives no refresh rate, so the window is unknown\n"
    else if (d < 20 || d > hi) printf "INVALID G12 baud-slow: %.2f ms behind baud, outside 20 to %.2f ms\n", d, hi
    else if (sl <= fh) printf "INVALID G12 baud-slow: its round medians reach down to %.2f ms, not above baud'"'"'s %.2f\n", sl, fh }' >>"$invalid"
fi
# G12: every launch watched the rect its calibration found (r<N>-<arm>.rect,
# "x y w h", the first cell's), inside the output.
ow=$(grep -o '"width":[0-9]*' "$out/meta.txt" | head -1 | cut -d: -f2)
oh=$(grep -o '"height":[0-9]*' "$out/meta.txt" | head -1 | cut -d: -f2)
for f in "$out"/r*-*.txt; do
  [ -e "$f" ] || continue
  base=${f%.txt}
  name=$(basename "$base")
  arm=${name#r*-}
  r=${name%%-*}
  if ! read -r x y w h 2>/dev/null <"$base.rect" || ! [[ "$x $y $w $h" =~ ^[0-9]+\ [0-9]+\ [0-9]+\ [0-9]+$ ]]; then
    echo "INVALID G12 $arm $r: no rect from a calibration" >>"$invalid"
  elif [ "$w" -eq 0 ] || [ "$h" -eq 0 ] || [ $((x + w)) -gt "${ow:-0}" ] || [ $((y + h)) -gt "${oh:-0}" ]; then
    echo "INVALID G12 $arm $r: rect $x $y $w $h is not on the ${ow:-?}x${oh:-?} output" >>"$invalid"
  fi
done
# G10: in a run that gives every arm one face and size (meta.txt's
# `faces:` line), each launch's cell, from its rect, as wide as baud's in
# that round and within a pixel of its height, and every baud launch's
# first face DejaVu Sans Mono.
if grep -q '^faces: DejaVu Sans Mono 13 on every arm' "$out/meta.txt" 2>/dev/null; then
  for f in "$out"/r*-*.rect; do
    [ -e "$f" ] || continue
    name=$(basename "$f" .rect)
    r=${name%%-*}
    arm=${name#r*-}
    ref=$out/$r-baud.rect
    [ -f "$ref" ] || continue
    read -r _ _ w h <"$f"
    read -r _ _ bw bh <"$ref"
    if [ "$w" != "$bw" ] || [ $((h - bh)) -gt 1 ] || [ $((bh - h)) -gt 1 ]; then
      echo "INVALID G10 $arm $r: cell ${w}x$h px, baud's ${bw}x$bh" >>"$invalid"
    fi
  done
  for f in "$out"/r*-baud*.term.log; do
    [ -e "$f" ] || continue
    name=$(basename "$f" .term.log)
    first=$(grep -m1 '^face: ' "$f" | sed 's/^face: //')
    if [ -z "$first" ]; then
      echo "INVALID G10 ${name#r*-} ${name%%-*}: no face line" >>"$invalid"
    elif ! [[ $first =~ DejaVu\ ?Sans\ ?Mono ]]; then
      echo "INVALID G10 ${name#r*-} ${name%%-*}: the first face is $first, not DejaVu Sans Mono" >>"$invalid"
    fi
  done
fi
# G13: in a run that counts frames (meta.txt's `frames:` line), every
# launch has its count (r<N>-<arm>.frames, wl-count's out file), with frames
# between the marks round the keys and every request read; the frames a
# key, per arm, are printed.
if grep -q '^frames: ' "$out/meta.txt" 2>/dev/null; then
  framesline=""
  for f in "$out"/r*-*.txt; do
    [ -e "$f" ] || continue
    base=${f%.txt}
    name=$(basename "$base")
    arm=${name#r*-}
    r=${name%%-*}
    if [ ! -f "$base.frames" ]; then
      echo "INVALID G13 $arm $r: no frame count" >>"$invalid"
      continue
    fi
    n=$(awk '$1 == "mark" && $2 == "t0" { a = $6 } $1 == "mark" && $2 == "t1" { b = $6 } END { if (a != "" && b != "") print b - a }' "$base.frames")
    if [ -z "$n" ]; then
      echo "INVALID G13 $arm $r: no frame count" >>"$invalid"
    elif [ "$n" -le 0 ]; then
      echo "INVALID G13 $arm $r: no frame submitted while the keys ran" >>"$invalid"
    elif grep -q ' unparsed 1$' "$base.frames"; then
      echo "INVALID G13 $arm $r: the counter could not read the requests" >>"$invalid"
    elif [ "$r" != r0 ]; then
      k=$(awk '$1 == "key"' "$f" | wc -l)
      framesline="$framesline$arm $n $k"$'\n'
    fi
  done
  frames_report=$(printf '%s' "$framesline" | awk 'NF == 3 { f[$1] += $2; k[$1] += $3 }
    END { for (a in f) printf "- %s: %.2f frames a key (%d over %d keys)\n", a, k[a] ? f[a] / k[a] : 0, f[a], k[a] }' | LC_ALL=C sort)
fi
# G6: each baud launch named its device. A build with no GPU path logs no
# gpu: line in any launch: then every baud number is CPU-drawn, which the
# reader says, rather than a GPU number lost by accident, which a launch
# without the line among launches with it would be. An arm whose build logs
# the `gpu exit:` line has it in every launch, shows frames on the device,
# and draws on the CPU only while the pipelines build (at most G6_BUILDING
# after the first round) and while the compositor imports a set of targets
# (at most G6_UNIMPORTED, default 1); an arm with no exit line in any launch
# is a build before it, checked for its device line alone, which the reader
# says.
if ! cat "$out"/r*-baud*.term.log 2>/dev/null | grep -q '^gpu:'; then
  nogpu=yes
else
  nogpu=""
fi
noexit=""
first=$(for f in "$out"/r*-*.term.log; do basename "$f" | sed 's/^r\([0-9]*\)-.*/\1/'; done | sort -n | head -1)
for arm in "${arms[@]}"; do
  [ -n "$nogpu" ] && break
  case "$arm" in baud | baud-*) ;; *) continue ;; esac
  hasexit=""
  cat "$out"/r*-"$arm".term.log 2>/dev/null | grep -q '^gpu exit:' && hasexit=yes
  [ -n "$hasexit" ] || noexit="$noexit $arm"
  for f in "$out"/r*-"$arm".term.log; do
    [ -e "$f" ] || continue
    r=$(basename "$f" | sed 's/^r\([0-9]*\)-.*/\1/')
    last=$(grep '^gpu:' "$f" | tail -1)
    case "$last" in
    "gpu: frames drawn on the device"*) ;;
    "") echo "INVALID G6 $arm r$r: no device line in its log" >>"$invalid" ;;
    *) echo "INVALID G6 $arm r$r: its last gpu: line is not the device line: $last" >>"$invalid" ;;
    esac
    [ -n "$hasexit" ] || continue
    ex=$(grep '^gpu exit:' "$f" | tail -1)
    if [ -z "$ex" ]; then
      echo "INVALID G6 $arm r$r: no gpu exit: line (a launch killed by a signal writes none)" >>"$invalid"
      continue
    fi
    # G6_UNIMPORTED, 3: baud asks for each dmabuf with create and draws on the CPU until the compositor
    # answers both targets (gpu_arm.rs:696), one startup round trip (ae912977); 1 predates that.
    # 3 was read on Hyprland 0.57.2, DP-1 at 240 Hz: frames per round trip scale with refresh, so a new rig re-reads it.
    # The exit line splits the unimported frames at the first frame shown on the device. Frames after it wait on
    # targets imported again, as after a resize; a KP1 run never resizes, so G6 holds them at 0. A line without the
    # split counts every unimported frame at the start.
    printf '%s\n' "$ex" | awk -v id="$arm r$r" -v r="$r" -v first="$first" -v cap="${G6_BUILDING:-8}" -v ucap="${G6_UNIMPORTED:-3}" '
      !match($0, /^gpu exit: ([0-9]+) frames shown on the device, ([0-9]+) drawn on the CPU \(waiting [0-9]+, off [0-9]+, slide [0-9]+, sizeless [0-9]+, building ([0-9]+),/, m) {
        printf "INVALID G6 %s: the gpu exit: line does not parse: %s\n", id, $0; next }
      { shown = m[1] + 0; cpu = m[2] + 0; building = m[3] + 0
        if (match($0, /unimported ([0-9]+) at start, ([0-9]+) after,/, u)) { start = u[1] + 0; after = u[2] + 0 }
        else { start = match($0, /unimported ([0-9]+),/, u) ? u[1] + 0 : 0; after = 0 }
        unimp = start + after
        if (shown == 0) printf "INVALID G6 %s: no frame shown on the device\n", id
        if (start > ucap) printf "INVALID G6 %s: %d frames drawn on the CPU before the device imported its targets, over %d\n", id, start, ucap
        if (after > 0) printf "INVALID G6 %s: %d frames drawn on the CPU after the first frame shown on the device, waiting on targets imported again\n", id, after
        if (cpu - building - unimp > 0) printf "INVALID G6 %s: %d frames drawn on the CPU other than while the pipelines build\n", id, cpu - building - unimp
        if (building > cap && r != first) printf "INVALID G6 %s: %d frames drawn on the CPU while the pipelines build, over %d\n", id, building, cap }' >>"$invalid"
  done
done
echo
if [ -n "${frames_report:-}" ]; then
  echo "Frames submitted while the keys ran, after round 0 (wl-count):"
  echo "$frames_report"
  echo
fi
[ -z "$nogpu" ] && [ -n "$noexit" ] && echo "G6 checked only for the device line on${noexit}: their build logs no gpu exit: line, so where those arms drew each frame is unknown"
[ -n "$nogpu" ] && echo "baud drew on the CPU in every launch: this build logs no gpu: line, so it has no GPU path, and every baud number here is CPU-drawn"
if [ -s "$invalid" ]; then
  sort -u "$invalid"
  exit 1
fi
echo "every gate passes: G6, G12$(grep -q '^frames: ' "$out/meta.txt" 2>/dev/null && echo ', G13')$(grep -q '^faces: DejaVu Sans Mono 13 on every arm' "$out/meta.txt" 2>/dev/null && echo ', G10')"
