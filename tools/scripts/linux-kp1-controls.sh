#!/usr/bin/env bash
# The positive controls of `linux-kp1-read.sh`, with no compositor: builds a
# run folder from a template whose every file is valid (baud, baud-aa,
# baud-slow and foot, four rounds of twenty keys, baud-slow 21 ms behind
# baud on a 240 Hz output), plants one fault in a copy per control, and
# runs the reader on each. A plant trips when the reader exits non-zero
# and prints the plant's `INVALID <gate>` line and no other gate; a pass
# (ctl-clean) exits 0 with no INVALID line.
#
#   tools/scripts/linux-kp1-controls.sh [<work-dir>]
#
# Prints `<plant> → <gate> → tripped yes|no` and exits 1 unless every plant
# tripped and every pass passed.
set -u
here=$(cd "$(dirname "$0")" && pwd)
work=${1:-$here/../target/kp1-controls}
rm -rf "$work" && mkdir -p "$work" || exit 1
arms=(baud baud-aa baud-slow foot kitty ghostty)
template() { # dir
  local d=$1 r arm k base
  mkdir -p "$d" || return 1
  {
    echo "baud 0000000000000000; key-pixel 0000000000000000"
    echo '{"name":"DP-1","width":3840,"height":2160,"refreshRate":239.99100,"scale":1}'
    echo "keys 20"
    echo "faces: DejaVu Sans Mono 13 on every arm"
    echo "frames: every arm through its own wl-count; r<N>-<arm>.frames the frames submitted while the keys ran"
  } >"$d/meta.txt"
  for r in 0 1 2 3; do
    for arm in "${arms[@]}"; do
      case "$arm" in baud | baud-aa) base=900 ;; baud-slow) base=21900 ;; foot | kitty | ghostty) base=1900 ;; esac
      {
        for k in $(seq 20); do
          echo "settle $k busy 1"
          echo "key $k a latency_us $((base + (k * 37 + r * 11) % 300)).0 frames 1 post $((1000 + k))"
        done
        echo "settle 21 busy 0"
      } >"$d/r$r-$arm.txt"
      echo "1 3 10 20" >"$d/r$r-$arm.rect"
      {
        echo "open 1"
        echo "mark t0 commits 3 frames 3 attaches 3 frame_cb 3 surfaces 1"
        echo "mark t1 commits 43 frames 43 attaches 43 frame_cb 43 surfaces 1"
        echo "close 1 commits 50 frames 50 attaches 50 frame_cb 50 surfaces 1 unparsed 0"
      } >"$d/r$r-$arm.frames"
      case "$arm" in
      baud*)
        printf 'face: /nix/store/x-dejavu-fonts-2.37/share/fonts/truetype/DejaVuSansMono.ttf\n' >"$d/r$r-$arm.term.log"
        {
          echo 'gpu: frames drawn on the device the compositor names: "AMD Radeon RX 9070 XT (RADV GFX1201)", pci 1002:7550, type discrete-gpu, driver "radv", info "Mesa 25.2"'
          echo 'gpu sync: explicit sync; frames fly'
          echo 'gpu exit: 64 frames shown on the device, 3 drawn on the CPU (waiting 0, off 0, slide 0, sizeless 0, building 2, images 0, trail 0, unimported 1, refused 0), 0 owed'
        } >>"$d/r$r-$arm.term.log"
        ;;
      *) : >"$d/r$r-$arm.term.log" ;;
      esac
    done
  done
}
# plant | gate | the INVALID line the reader must print (an ERE), or `pass`
# [| a line it must also print: how a planted miss reads -- as missing,
# never as 0 or a number, and never pulling the arm's median down]
plants=(
  'ctl-notshown|G12|^INVALID G12 foot: 50 of 60 keys shown|^foot +2\.[0-9]{2} '
  "ctl-zerokeys|G12|^INVALID G12 foot: 0 of 60 keys shown|^foot +- +- +- +- +60, 0$"
  "ctl-noslow|G12|^INVALID G12 baud-slow: no baud-slow arm"
  "ctl-slowdelta|G12|^INVALID G12 baud-slow: [0-9.]+ ms behind baud, outside"
  "ctl-nodevice|G6|^INVALID G6 baud r2: no device line"
  "ctl-kp1unimported4|G6|^INVALID G6 baud r1: 4 frames drawn on the CPU before the device imported its targets, over 3"
  "ctl-kp1unimported3|none|pass"
  "ctl-kp1splitstart4|G6|^INVALID G6 baud r1: 4 frames drawn on the CPU before the device imported its targets, over 3"
  "ctl-kp1splitstart3|none|pass"
  "ctl-kp1splitafter1|G6|^INVALID G6 baud r1: 1 frames drawn on the CPU after the first frame shown on the device"
  "ctl-norect|G12|^INVALID G12 kitty r2: no rect from a calibration"
  "ctl-offrect|G12|^INVALID G12 foot r3: rect 3900 0 10 20 is not on the 3840x2160 output"
  "ctl-nogpupath|none|pass|^baud drew on the CPU in every launch"
  "ctl-kp1cell|G10|^INVALID G10 kitty r2: cell 10x23 px, baud's 10x20"
  "ctl-kp1face|G10|^INVALID G10 baud-aa r1: the first face is .*JetBrainsMono.*, not DejaVu Sans Mono"
  "ctl-kp1noframes|G13|^INVALID G13 foot r2: no frame count"
  "ctl-kp1zeroframes|G13|^INVALID G13 ghostty r3: no frame submitted while the keys ran"
  "ctl-kp1unparsed|G13|^INVALID G13 kitty r1: the counter could not read the requests"
  "ctl-kp1cpuframes|G6|^INVALID G6 baud r3: 3 frames drawn on the CPU other than while the pipelines build"
  "ctl-kp1noexit|G6|^INVALID G6 baud r2: no gpu exit: line"
  "ctl-kp1noshown|G6|^INVALID G6 baud-aa r1: no frame shown on the device"
  "ctl-kp1exitbuild|none|pass|^G6 checked only for the device line on baud baud-aa baud-slow"
  "ctl-clean|none|pass"
)
plant() { # name dir
  local f
  case "$1" in
  # Half of foot's round-2 keys never shown.
  ctl-notshown) sed -i -E '/^key ([1-9]|10) /s/latency_us [0-9.]+ frames 1/not-shown frames 0/' "$2/r2-foot.txt" ;;
  # Not one of foot's keys shown, in any round.
  ctl-zerokeys) for f in "$2"/r*-foot.txt; do sed -i -E 's/latency_us [0-9.]+ frames 1/not-shown frames 0/' "$f"; done ;;
  # The probe's check left out.
  ctl-noslow) rm -f "$2"/r*-baud-slow.* ;;
  # baud-slow only 5 ms behind baud: the probe misses most of the 20 ms.
  ctl-slowdelta)
    for f in "$2"/r*-baud-slow.txt; do
      awk '$4 == "latency_us" { $5 = sprintf("%.1f", $5 - 16000) } { print }' "$f" >"$f.new" && mv "$f.new" "$f"
    done
    ;;
  # baud drew round 2 without naming its device.
  # Round 3's baud launch drew three trail frames on the CPU.
  ctl-kp1cpuframes) sed -i 's/^gpu exit: .*/gpu exit: 64 frames shown on the device, 6 drawn on the CPU (waiting 0, off 0, slide 0, sizeless 0, building 2, images 0, trail 3, unimported 1, refused 0), 0 owed/' "$2/r3-baud.term.log" ;;
  # Round 2's baud launch ended without its exit line, as a launch killed
  # by a signal does.
  # Round 1's baud launch drew 4, then 3, frames before the compositor answered its import.
  ctl-kp1unimported4) sed -i 's/unimported 1,/unimported 4,/; s/3 drawn on the CPU/6 drawn on the CPU/' "$2/r1-baud.term.log" ;;
  ctl-kp1unimported3) sed -i 's/unimported 1,/unimported 3,/; s/3 drawn on the CPU/5 drawn on the CPU/' "$2/r1-baud.term.log" ;;
  # The same, on an exit line that splits the unimported frames at the first
  # frame shown on the device; then one frame drawn on the CPU after it.
  ctl-kp1splitstart4) sed -i 's/unimported 1,/unimported 4 at start, 0 after,/; s/3 drawn on the CPU/6 drawn on the CPU/' "$2/r1-baud.term.log" ;;
  ctl-kp1splitstart3) sed -i 's/unimported 1,/unimported 3 at start, 0 after,/; s/3 drawn on the CPU/5 drawn on the CPU/' "$2/r1-baud.term.log" ;;
  ctl-kp1splitafter1) sed -i 's/unimported 1,/unimported 1 at start, 1 after,/; s/3 drawn on the CPU/4 drawn on the CPU/' "$2/r1-baud.term.log" ;;
  ctl-kp1noexit) sed -i '/^gpu exit:/d' "$2/r2-baud.term.log" ;;
  # Round 1's baud-aa launch showed nothing on the device.
  ctl-kp1noshown) sed -i 's/^gpu exit: 64 frames shown/gpu exit: 0 frames shown/' "$2/r1-baud-aa.term.log" ;;
  # A build from before the exit line: no baud launch logs one.
  ctl-kp1exitbuild) sed -i '/^gpu exit:/d' "$2"/r*-baud*.term.log ;;
  ctl-nodevice) sed -i '/^gpu:/d' "$2/r2-baud.term.log" ;;
  # kitty's round-2 calibration found no grid: no rect, so no keys.
  ctl-norect) rm -f "$2/r2-kitty.rect" ;;
  # foot's round-3 rect off the right edge of the output.
  ctl-offrect) echo "3900 0 10 20" >"$2/r3-foot.rect" ;;
  # A build with no GPU path: no baud launch logs a gpu: line at all, so
  # every baud number is a CPU-drawn one, and the reader says so.
  ctl-nogpupath) sed -i '/^gpu:/d' "$2"/r*-baud*.term.log ;;
  # kitty's round-2 cell three pixels taller than baud's.
  ctl-kp1cell) echo "1 3 10 23" >"$2/r2-kitty.rect" ;;
  # baud-aa's round-1 launch drew its shipped face.
  ctl-kp1face) sed -i 's|^face: .*|face: /nix/store/x-baud/JetBrainsMono-Regular.ttf, JetBrains Mono (embedded)|' "$2/r1-baud-aa.term.log" ;;
  # foot's round-2 count never written.
  ctl-kp1noframes) rm -f "$2/r2-foot.frames" ;;
  # ghostty round 3: no frame between the marks, as a terminal round the
  # counter shows.
  ctl-kp1zeroframes) sed -i 's/^mark t1 commits 43 frames 43/mark t1 commits 3 frames 3/' "$2/r3-ghostty.frames" ;;
  # kitty round 1: a stream the counter stopped reading.
  ctl-kp1unparsed) sed -i 's/ unparsed 0$/ unparsed 1/' "$2/r1-kitty.frames" ;;
  ctl-clean) ;;
  esac
}
fail=0
for entry in "${plants[@]}"; do
  IFS='|' read -r name gate want must <<<"$entry"
  d=$work/$name
  template "$d" || exit 1
  plant "$name" "$d"
  bash "$here/linux-kp1-read.sh" "$d" >"$d/read.out" 2>"$d/read.err"
  status=$?
  fired=$(grep -oE '^INVALID [^ ]+' "$d/read.out" | cut -d' ' -f2 | sort -u | tr '\n' ' ')
  if [ "$want" = pass ]; then
    ok=no
    [ "$status" = 0 ] && [ -z "$fired" ] && ok=yes
    if [ -n "$must" ] && ! grep -qE "$must" "$d/read.out"; then ok=no; fi
    verdict="exit $status, $([ "$ok" = yes ] && echo passes || echo fails)"
    other=$fired
  else
    other=$(for g in $fired; do [ "$g" != "$gate" ] && printf '%s ' "$g"; done)
    ok=no
    [ "$status" != 0 ] && grep -qE "$want" "$d/read.out" && [ -z "$other" ] && ok=yes
    verdict="tripped $ok"
    if [ -n "$must" ] && ! grep -qE "$must" "$d/read.out"; then
      ok=no
      verdict="$verdict, but the line it must print is missing"
    fi
  fi
  if [ -s "$d/read.err" ]; then
    ok=no
    verdict="$verdict, but it wrote to stderr: $(head -1 "$d/read.err")"
  fi
  printf '%-14s → %-4s → %s%s\n' "$name" "$gate" "$verdict" "${other:+ (also: ${other% })}"
  [ "$ok" = yes ] || fail=1
done
exit "$fail"
