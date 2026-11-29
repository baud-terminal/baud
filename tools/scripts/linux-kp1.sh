#!/usr/bin/env bash
# Keystroke to pixel, six terminals, read from outside each: baud-bench's
# `key-pixel` posts a key through the compositor's virtual keyboard and times
# the first frame whose pixels changed (its module says how). Runs on the
# desktop it is started from, which must be Hyprland: each terminal opens
# there, is made full screen, takes the keys, and is closed.
#
#   tools/scripts/linux-kp1.sh <outdir> <rounds> <keys> [arm...]
#
# Arms: `launch`'s cases below, all by default; baud-aa is baud again, the
# A/A floor, and baud-slow is baud with a child that echoes each byte 20 ms
# late, the probe's check, which `linux-kp1-read.sh` requires (G12). baud
# logs at info level, so each launch's log names the device it drew on
# (G6), and its binary finds nixpkgs' Vulkan loader through its RUNPATH.
#
# env: KP1_BUILD_CPUS -- a CPU list the builds run on (taskset), so none
#      runs on the CPUs the timing uses; KP1_BUILD_NICE -- their niceness;
#      KP1_BAUD -- a baud binary to run in place of this tree's build
#      (meta.txt then names it).
# Each terminal runs `clear; exec cat` with its cursor's blink off, in
# DejaVu Sans Mono 13 under a scratch HOME; the first cell's pixels are
# watched, its rect found by a calibration shot per launch (below), and
# BackSpace resets each key. The arms' order turns each
# round. The other terminals are nixpkgs's (`linux-terminals.sh`); baud and
# key-pixel are this tree's, built here. Timed: nothing else running.
set -u
root=$(cd "$(dirname "$0")/../.." && pwd)
out=${1:?usage: tools/scripts/linux-kp1.sh <outdir> <rounds> <keys> [arm...]}
rounds=${2:?rounds}
keys=${3:?keys}
shift 3
arms=("$@")
[ ${#arms[@]} -gt 0 ] || arms=(baud baud-aa baud-notrail baud-slow foot alacritty kitty ghostty wezterm)
[ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ] || {
  echo "run it from a Hyprland session" >&2
  exit 1
}
eval "$("$root/tools/scripts/linux-terminals.sh")" || exit 1
pin=()
[ -n "${KP1_BUILD_CPUS:-}" ] && pin=(taskset -c "$KP1_BUILD_CPUS")
[ -n "${KP1_BUILD_NICE:-}" ] && pin=(nice -n "$KP1_BUILD_NICE" "${pin[@]}")
[ -n "${KP1_BAUD:-}" ] || "${pin[@]}" cargo build -q --release --manifest-path "$root/Cargo.toml" -p baud --bin baud || exit 1
"${pin[@]}" cargo build -q --release --manifest-path "$root/Cargo.toml" -p baud-bench --example key-pixel --example ppm-cells --example wl-count || exit 1
target=${CARGO_TARGET_DIR:-$root/target}
mkdir -p "$out"
# baud copied out with the loader on its RUNPATH: the desktop's environment
# is not passed in, so nothing else would find it.
vulkan=$(nix build --print-out-paths --out-link "$out/nix-vulkan-loader" "github:NixOS/nixpkgs/$NIXPKGS_REV#vulkan-loader" | head -1)
patchelf=$(nix build --no-link --print-out-paths "github:NixOS/nixpkgs/$NIXPKGS_REV#patchelf" | head -1)/bin/patchelf
cp "${KP1_BAUD:-$target/release/baud}" "$out/baud" && "$patchelf" --add-rpath "$vulkan/lib" "$out/baud" || exit 1
BAUD=$out/baud
KP=$target/release/examples/key-pixel
PPM_CELLS=$target/release/examples/ppm-cells
WL_COUNT=$target/release/examples/wl-count
KEYMAP=$root/crates/baud-xkb/tests/fixtures/keymap-us.xkb
out=$(cd "$out" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/kp1.XXXXXX") || exit 1
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/scratch/.config"
cat >"$work/fonts.conf" <<EOF
<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "fonts.dtd">
<fontconfig>
  <dir>$FONT_DIR</dir>
  <cachedir>$work/fc-cache</cachedir>
</fontconfig>
EOF
# Every arm draws one face and size, DejaVu Sans Mono 13: baud is given it
# with no embedded face behind it, and foot's and alacritty's lines are
# set to baud's 20 px (G10 in the reader holds each cell to baud's).
printf 'font_size = 13\nfonts = ["DejaVu Sans Mono"]\nfont_fallback = false\n\n[cursor]\nblink = false\n' >"$work/baud.toml"
# baud-notrail: baud with its cursor trail off, the equal-work arm (the other terminals draw no trail).
sed "s/^blink = false$/blink = false\ntrail = \"off\"/" "$work/baud.toml" >"$work/baud-notrail.toml"
# The slow arm's child: no echo from the tty; each byte written back 20 ms
# later, BackSpace as the erase a cooked tty would echo.
cat >"$work/slow.sh" <<'EOF'
clear
stty raw -echo
while IFS= read -r -s -n1 -d '' c; do
  sleep 0.02
  if [ "$c" = $'\x7f' ]; then printf '\b \b'; else printf '%s' "$c"; fi
done
EOF
# Before its child, each terminal waits for $work/paint, which the run
# makes once the window is full screen (a terminal that keeps its lines
# bottom-anchored would move cells painted before the resize), then paints
# its first cell and the one diagonally after it in the calibration
# colour, cursor hidden, and waits for $work/go. The run saves the output's
# top-left quarter, where those cells are and baud's activity lights
# (green, top right) are not, `ppm-cells cal` finds the two cells as a 2x2
# grid, and the first cell's rect is the one key-pixel watches, whatever
# the terminal's padding.
cat >"$work/cal.sh" <<'CAL'
while [ ! -e "$1" ]; do sleep 0.05; done
printf '\033[?25l\033[H\033[2J\033[48;2;1;254;3m \033[0m\033[2;2H\033[48;2;1;254;3m \033[0m'
while [ ! -e "$2" ]; do sleep 0.05; done
shift 2
printf '\033[?25h'
exec "$@"
CAL
font="DejaVu Sans Mono"
size=13
child=(sh "$work/cal.sh" "$work/paint" "$work/go" sh -c 'clear; exec cat')
# The desktop's own session, with a scratch home and the one font.
tenv() {
  env -i PATH="$PATH" HOME="$work/scratch" XDG_CONFIG_HOME="$work/scratch/.config" \
    XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" WAYLAND_DISPLAY="${wl:-$WAYLAND_DISPLAY}" \
    HYPRLAND_INSTANCE_SIGNATURE="$HYPRLAND_INSTANCE_SIGNATURE" \
    FONTCONFIG_FILE="$work/fonts.conf" LANG=C.UTF-8 TERM=xterm-256color "$@"
}
# The active window full screen. A Hyprland with the Lua config engine reads
# what follows `dispatch` as the argument of `hl.dispatch(...)`, a
# dispatcher expression; one without it takes the legacy string.
full_screen() {
  case "$(hyprctl dispatch 'hl.dsp.window.fullscreen({ mode = "fullscreen" })' 2>&1)" in
  ok*) ;;
  *) hyprctl dispatch fullscreen 0 >/dev/null ;;
  esac
}
launch() {
  case "$1" in
  baud | baud-aa)
    tenv BAUD_CONFIG="$work/baud.toml" BAUD_LOG=info "$BAUD" -e "${child[@]}"
    ;;
  baud-notrail)
    tenv BAUD_CONFIG="$work/baud-notrail.toml" BAUD_LOG=info "$BAUD" -e "${child[@]}"
    ;;
  baud-slow)
    tenv BAUD_CONFIG="$work/baud.toml" BAUD_LOG=info "$BAUD" -e sh "$work/cal.sh" "$work/paint" "$work/go" bash "$work/slow.sh"
    ;;
  foot)
    tenv "$FOOT" --font="$font:size=$size" -o line-height=20px -o cursor.blink=no "${child[@]}"
    ;;
  alacritty)
    tenv "$ALACRITTY" -o "font.normal.family=\"$font\"" -o font.size=$size -o font.offset.y=-2 \
      -o cursor.blinking=\"Never\" -e "${child[@]}"
    ;;
  kitty)
    tenv "$KITTY" -o "font_family=$font" -o font_size=$size -o cursor_blink_interval=0 \
      -o linux_display_server=wayland "${child[@]}"
    ;;
  ghostty)
    tenv "$GHOSTTY" --font-family="$font" --font-size=$size --cursor-style-blink=false \
      --confirm-close-surface=false --quit-after-last-window-closed=true \
      --initial-command="sh $work/cal.sh $work/paint $work/go sh -c 'clear; exec cat'"
    ;;
  wezterm)
    tenv "$WEZTERM" --config "font=wezterm.font(\"$font\")" --config font_size=$size \
      --config cursor_blink_rate=0 start --always-new-process -- "${child[@]}"
    ;;
  esac
}
{
  if [ -n "${KP1_BAUD:-}" ]; then
    echo "baud from KP1_BAUD, not this tree: $KP1_BAUD"
  else
    echo "baud $(git -C "$root" rev-parse HEAD)$(git -C "$root" diff --quiet HEAD || echo ' (dirty)')"
  fi
  echo "baud binary $(sha256sum "$BAUD" | cut -c1-16); key-pixel $(sha256sum "$KP" | cut -c1-16)"
  echo "nixpkgs $NIXPKGS_REV: the other five are its builds"
  hyprctl version | head -1
  hyprctl monitors -j | jq -c '.[] | {name,width,height,refreshRate,scale}'
  echo "keys $keys rounds $rounds arms ${arms[*]}"
  echo "frames: every arm through its own wl-count; r<N>-<arm>.frames the frames submitted while the keys ran"
  echo "faces: DejaVu Sans Mono 13 on every arm (baud by its config, no fallback face; foot's and alacritty's line 20 px)"
  echo "baud RUNPATH + $vulkan/lib; BAUD_LOG=info"
  echo "start $(date +%T) load1 $(cut -d' ' -f1 /proc/loadavg)"
} >"$out/meta.txt"
n=${#arms[@]}
r=0
while [ "$r" -lt "$rounds" ]; do
  i=0
  while [ "$i" -lt "$n" ]; do
    arm=${arms[$(((i + r) % n))]}
    before=$(hyprctl activewindow -j | jq -r '.address // ""')
    rm -f "$work/paint" "$work/go"
    # The launch's own counter between the terminal and the compositor,
    # with a fifo for the marks round the keys.
    wl=kp1-wl-$$
    rm -f "$XDG_RUNTIME_DIR/$wl" "$work/wl-mark"
    mkfifo "$work/wl-mark"
    "$WL_COUNT" "$XDG_RUNTIME_DIR/$wl" "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" "$out/r$r-$arm.frames" "$work/wl-mark" \
      2>>"$out/wl-count.err" &
    wlpid=$!
    for _ in $(seq 100); do
      [ -S "$XDG_RUNTIME_DIR/$wl" ] && break
      sleep 0.05
    done
    launch "$arm" >"$out/r$r-$arm.term.log" 2>&1 &
    lpid=$!
    addr=""
    for _ in $(seq 100); do
      a=$(hyprctl activewindow -j | jq -r '.address // ""')
      [ -n "$a" ] && [ "$a" != "$before" ] && {
        addr=$a
        break
      }
      sleep 0.1
    done
    if [ -z "$addr" ]; then
      echo "round $r $arm: no window" >>"$out/rounds.log"
      kill "$lpid" "$wlpid" 2>/dev/null
      i=$((i + 1))
      continue
    fi
    full_screen
    sleep 1.5
    shape=$(hyprctl activewindow -j | jq -c '{class,fullscreen,size}')
    wpid=$(hyprctl activewindow -j | jq -r '.pid')
    echo "round $r $arm $(date +%T) load1 $(cut -d' ' -f1 /proc/loadavg) $shape" >>"$out/rounds.log"
    # Every arm is read full screen, or the run is not the comparison.
    if [ "$(hyprctl activewindow -j | jq -r '.fullscreen')" != 2 ]; then
      echo "round $r $arm: not full screen; the run stops" | tee -a "$out/rounds.log" >&2
      kill "$lpid" "$wpid" "$wlpid" 2>/dev/null
      exit 1
    fi
    # The first cell's rect, from the calibration on the screen now.
    quarter=$(hyprctl monitors -j | jq -r '.[] | select(.focused) | "\(.x),\(.y) \(.width / 2 | floor)x\(.height / 2 | floor)"')
    touch "$work/paint"
    rect=""
    for _ in 1 2 3; do
      sleep 0.5
      "$GRIM" -t ppm -g "$quarter" "$work/cal.ppm" 2>>"$out/r$r-$arm.err"
      rect=$("$PPM_CELLS" cal "$work/cal.ppm" 2 2 2>>"$out/r$r-$arm.err")
      [[ $rect =~ ^[0-9]+\ [0-9]+\ [0-9]+\ [0-9]+$ ]] && break
    done
    if [[ $rect =~ ^[0-9]+\ [0-9]+\ [0-9]+\ [0-9]+$ ]]; then
      echo "$rect" >"$out/r$r-$arm.rect"
    else
      echo "round $r $arm: the calibration found no first cell: ${rect:-nothing}" >>"$out/rounds.log"
    fi
    touch "$work/go"
    sleep 0.5
    read -r rx ry rw rh <<<"${rect:-0 0 0 0}"
    # shellcheck disable=SC2016 # $1 is the inner shell's, the fifo
    timeout 2 bash -c 'echo t0 >"$1"' _ "$work/wl-mark"
    timeout 120 "$KP" "$KEYMAP" "$rx" "$ry" "$rw" "$rh" "$keys" 150 $((1000 + r * 10 + i)) 300 \
      >"$out/r$r-$arm.txt" 2>"$out/r$r-$arm.err"
    echo "  exit $?" >>"$out/rounds.log"
    # shellcheck disable=SC2016 # $1 is the inner shell's, the fifo
    timeout 2 bash -c 'echo t1 >"$1"' _ "$work/wl-mark"
    # Closed by the terminal's own process, which env execs, so its counter
    # writes its close lines; the window's pid, which the compositor gives
    # as the counter's, only if the window outlives it.
    kill "$lpid" 2>/dev/null
    for _ in $(seq 20); do
      hyprctl clients -j | jq -e --arg a "$addr" 'any(.[]; .address == $a)' >/dev/null || break
      sleep 0.1
    done
    hyprctl clients -j | jq -e --arg a "$addr" 'any(.[]; .address == $a)' >/dev/null && kill "$wpid" 2>/dev/null
    for _ in $(seq 30); do
      hyprctl clients -j | jq -e --arg a "$addr" 'any(.[]; .address == $a)' >/dev/null || break
      sleep 0.1
    done
    wait "$lpid" 2>/dev/null
    kill "$wlpid" 2>/dev/null
    wait "$wlpid" 2>/dev/null
    sleep 0.5
    i=$((i + 1))
  done
  r=$((r + 1))
done
echo "end $(date +%T) load1 $(cut -d' ' -f1 /proc/loadavg)" >>"$out/meta.txt"
echo "$out"
