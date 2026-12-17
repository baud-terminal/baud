#!/usr/bin/env bash
# **The release test build, kept warm while you work.** `devenv up` runs
# `warm.sh watch BUILD`, and `warm-run` runs the same in the foreground,
# where BUILD is `test:unit`'s own builds with `--no-run` (`warmBuild` in
# devenv.nix, made of the strings it runs), so the fingerprints match and
# the gate finds nothing left to compile:
#
#   warm.sh watch BUILD   watch the tree; on each save, after 2 s quiet, build
#   warm.sh build BUILD   one build at nice 19: on Linux a run admitted by
#                         memory, in the idle IO class; elsewhere under
#                         tools/scripts/bounded
#   warm.sh pause         start nothing, and stop the build in flight
#   warm.sh resume        start again on the next save
#   warm.sh status        one line: the watcher, the pause, the build
#
# **A pause is a file**, `.devenv/state/warm.pause`, so it outlives the shell
# that wrote it. `warm-pause`, `warm-resume` and `warm-status` in devenv.nix
# run the last three. `watch` writes its pid to `.devenv/state/warm.watch.pid`
# and `build` the pid of the build's first process to `.devenv/state/warm.pid`.
#
# **On Linux each build is a run, admitted by memory.** Where team is
# installed, `build` starts, as its child,
#
#   team run --name warm-<pid>-<second> --needs 14G -- bash warm.sh build BUILD
#
# which waits until runs.slice has room for its need; there `build` reads the
# pause and the test runs again, and then starts
#
#   timeout ... bounded --run -- bash -c BUILD
#
# The first `build` stays the process that traps a signal and stops the tree,
# and the waiting `team run` carries the variable below, so a pause or a
# signal stops a build still waiting for room as it stops one in flight. A
# machine without team starts the run at once. As a run
# (`tools/scripts/bounded --run`), each test binary nextest starts inside it,
# which it does to list the binary's tests even with `--no-run`, gets a leaf
# at the bound, where outside a run the runner refuses the start. Each build
# has a name of its own: the run moves the build into a scope of its own, so
# the scope `team run` admitted holds `build` and the waiting `bounded` alone,
# and a name's learned need would be that scope's peak and not the build's.
# For the same reason team counts the need on top of what the build holds
# while it runs. On macOS the build runs under `bounded --timeout`, whose
# watcher bounds its tree.
#
# **A measurement refuses to start beside an unpaused watcher**, idle or not,
# since an idle one starts a build at the next save: every bench and timing
# example calls `baud_bench::warm::refuse_while_warm` first, and multibench
# carries the same file. It finds a watcher and its builds by the words
# `<root>/scripts/warm.sh build` in their command lines, so `watch` and
# `build` run this file by its absolute path. A root with a space in it reads
# as no root, and the measurement refuses even when paused. On Linux it also
# refuses beside any process of a build, paused or not (below).
#
# **Not while a test run is live.** A build in the middle of a gate's test run
# would relink the binaries nextest is starting and the rlibs the doctests
# link, so a build waits for every `cargo test` and `nextest run` started in
# this checkout to end, `--no-run` aside, and reads them again after an
# admission's wait. One started in another checkout,
# a worktree under `.claude/` included, builds in that checkout's target
# directory and is not waited for.
#
# **A pause stops the whole tree, or says it did not.** Every process of a
# build carries `BAUD_WARM_BUILD=<root>` in its environment. A signal to
# bounded's watcher on the `--timeout` path kills the tree it has seen
# (`End::Signalled`, tools/scripts/bounded.rs); that is the macOS watcher. On Linux
# the build's first process is `team run`, or `timeout`, which passes a signal
# to its own process group alone, so there every process
# whose `/proc` environment carries the variable is signalled as well, by pid.
# A pause exits 1, naming them, while any is left, and `build` does not end
# before they have. macOS shows no other process's environment, so there the
# tree is what bounded saw: a process whose parent exits within one of its
# polls is not.
#
# **So does a signal.** watchexec stops a build, and quits, by signalling the
# build's process group: `build`, bounded on macOS, and on Linux what `build`
# started outside `timeout`, which leads a group of its own. `build` traps HUP, INT and TERM,
# stops the whole tree as a pause does, and only then ends, with 128 and the
# signal's number, or 1 while any process is left.
#
# **The watcher ends with its parent.** `warm-run` is a devenv script, whose
# shell runs `watch` as its child and passes no signal on, so a TERM to that
# shell ends the shell alone. On Linux the kernel sends watchexec TERM when
# its parent ends (`setpriv --pdeathsig`), and watchexec stops the build in
# flight and quits. macOS has no such signal: there the watcher outlives a
# parent ended by a signal.
set -u

here=$(cd "${BASH_SOURCE[0]%/*}" && pwd -P) || exit 1
root=${here%/tools/scripts}
state=$root/.devenv/state
flag=$state/warm.pause
pidfile=$state/warm.pid
watchfile=$state/warm.watch.pid
token="BAUD_WARM_BUILD=$root"

# The gate's time bound, nextest's 20 periods of 60 s (.config/nextest.toml);
# a cold build took 923 s at 16 jobs (MEASUREMENTS.md, "The warm build's
# memory"). On macOS the memory bound is tools/budgets.toml's, which bounded
# reads when nothing replaces it. On Linux each test binary nextest starts in
# the run has that bound, and cargo and the compiler have runs.slice's line,
# which `team run` admits the build to.
timeout=1200

# What a build tells `team run` it needs: a cold build peaked at 11.04 GiB,
# page cache in, and this is that and a quarter (MEASUREMENTS.md, "The warm
# build's memory").
need=14G

usage() {
  echo "usage: warm.sh watch BUILD | build BUILD | pause | resume | status" >&2
  exit 2
}

# A process's working directory: `/proc` on Linux, lsof elsewhere.
cwd_of() {
  if [[ -d /proc/self ]]; then
    readlink "/proc/$1/cwd" 2>/dev/null
  else
    lsof -a -p "$1" -d cwd -Fn 2>/dev/null | sed -n 's/^n//p'
  fi
}

# Whether a live `cargo test` or `nextest run`, builds aside, was started in
# this checkout: its working directory is the root or under it, and not
# under `.claude/`, whose worktrees are checkouts of their own. The ones
# this build runs under are left out: a test of this file starts it from one.
test_run_live() {
  local above=" " pid=$$ cwd
  while [[ $pid =~ ^[0-9]+$ ]] && ((pid > 1)); do
    above+="$pid "
    pid=$(ps -o ppid= -p "$pid" 2>/dev/null) || break
    pid=${pid//[[:space:]]/}
  done
  for pid in $(ps -A -o pid= -o args= 2>/dev/null | awk -v above="$above" '
    index(above, " " $1 " ") == 0 && /(^|\/)cargo(-nextest)? (nextest run|test)( |$)/ && !/--no-run/ { print $1 }'); do
    cwd=$(cwd_of "$pid")
    if [[ ($cwd == "$root" || $cwd == "$root"/*) && $cwd != "$root"/.claude/* ]]; then
      return 0
    fi
  done
  return 1
}

# The processes of this root's builds, by the variable in their environment,
# one pid a line: Linux's `/proc` alone shows it, so elsewhere none. One grep
# reads every environment: a grep per process takes seconds on a machine of a
# few thousand processes, and `stop` reads the tree every tenth of a second.
# The `build` that `team run` starts carries the variable itself, and so do
# its own forks, so this leaves out this script, the subshell it runs in, and
# that subshell's children, the grep among them, each by builtins alone.
tree() {
  local environ pid stat
  local -a found
  [[ -d /proc/self ]] || return 0
  mapfile -t found < <(grep -lszxF -- "$token" /proc/[0-9]*/environ)
  for environ in "${found[@]}"; do
    pid=${environ#/proc/}
    pid=${pid%/environ}
    if ((pid == $$ || pid == BASHPID)); then
      continue
    fi
    # `/proc/<pid>/stat` is "pid (command) state ppid ...", and the command
    # may hold spaces and parentheses.
    read -r stat 2>/dev/null <"/proc/$pid/stat" || continue
    stat=${stat##*) }
    stat=${stat#* }
    if ((${stat%% *} != BASHPID)); then
      echo "$pid"
    fi
  done
}

# Whether a pid is alive and its command line holds a word.
alive_as() {
  [[ $1 =~ ^[1-9][0-9]*$ && $(ps -o args= -p "$1" 2>/dev/null) == *"$2"* ]]
}

# Stop a build: its first process when its command line names bounded, then
# whatever of the tree is left, `team run` and the `build` it started among
# them. Fails, naming them, while any process of the tree is still running.
stop() {
  local first=$1 i pid sig
  local -a left
  if alive_as "$first" bounded; then
    kill -TERM "$first" 2>/dev/null
    # bounded's watcher kills the tree and then waits up to 5 s for it, and
    # `timeout` passes the signal to its group and waits for its child.
    for ((i = 0; i < 100; i++)); do
      kill -0 "$first" 2>/dev/null || break
      sleep 0.1
    done
  fi
  for sig in TERM KILL; do
    mapfile -t left < <(tree)
    ((${#left[@]} == 0)) && break
    for pid in "${left[@]}"; do
      kill "-$sig" "$pid" 2>/dev/null
    done
    for ((i = 0; i < 50; i++)); do
      [[ -z $(tree) ]] && break
      sleep 0.1
    done
  done
  mapfile -t left < <(tree)
  if alive_as "$first" bounded; then
    left+=("$first")
  fi
  if ((${#left[@]} > 0)); then
    echo "warm: the build is still running: pid ${left[*]}" >&2
    return 1
  fi
}

# End `build` with a status once its build has ended: its first process, then
# whatever of its tree is left, is stopped, and a process left makes the
# status 1.
# Signals are ignored meanwhile, so a second one does not cut the stop short.
finish() {
  local status=$1
  trap '' HUP INT TERM
  if ! stop "$pid"; then
    status=1
  fi
  if [[ -f $pidfile && $(<"$pidfile") == "$pid" ]]; then
    rm -f "$pidfile"
  fi
  echo "warm: the build ended with status $status after $((SECONDS - started)) s"
  exit "$status"
}

case ${1-} in
watch)
  [[ $# -eq 2 ]] || usage
  cd "$root" || exit 1
  mkdir -p "$state" || exit 1
  # `exec` keeps the pid, so this is watchexec's.
  echo "$$" >"$watchfile"
  # On Linux watchexec is sent TERM when its parent ends (above).
  parent=()
  if [[ ${OSTYPE-} == linux* ]]; then
    parent=(setpriv --pdeathsig TERM)
  fi
  # `.gitignore` already keeps target/, .claude/ and .devenv/ out; these say
  # so here as well, with .git/ and .direnv/. A queued save waits for the
  # build in flight instead of killing it. To quit, watchexec signals the
  # build's group and kills the group `--stop-timeout` later: longer than
  # `stop` gives TERM and then KILL, 5 s each, so a stop is not cut short.
  exec "${parent[@]}" watchexec --shell=none --debounce 2s --on-busy-update queue \
    --stop-timeout 25s --emit-events-to none \
    --ignore 'target/**' --ignore '.git/**' --ignore '.claude/**' \
    --ignore '.devenv/**' --ignore '.direnv/**' \
    -- bash "$root/tools/scripts/warm.sh" build "$2"
  ;;
build)
  [[ $# -eq 2 ]] || usage
  cd "$root" || exit 1
  if [[ -e $flag ]]; then
    echo "warm: paused ($flag), so nothing started"
    exit 0
  fi
  if test_run_live; then
    echo "warm: waiting for the test run to end"
    while test_run_live; do
      if [[ -e $flag ]]; then
        echo "warm: paused while waiting, so nothing started"
        exit 0
      fi
      sleep 5
    done
  fi
  mkdir -p "$state" || exit 1
  started=$SECONDS
  # The lowest priority: nice 19, and on Linux the idle IO class, so the
  # build takes only what the machine's other work leaves.
  low=(nice -n 19)
  if [[ ${OSTYPE-} == linux* ]]; then
    low+=(ionice -c 3)
  fi
  # On Linux a run. Where team is installed, and this build has not been
  # through it, first `team run`, whose command is this verb again, so once
  # admitted the pause and the test runs above are read again. Its name is
  # this build's alone: the pid and the second it began. On macOS under
  # bounded's watcher (above).
  if [[ ${OSTYPE-} == linux* ]]; then
    if [[ ${BAUD_WARM_ADMITTED-} != "$root" ]] && type -P team >/dev/null; then
      start=(team run --name "warm-$$-$EPOCHSECONDS" --needs "$need" -- bash "$root/tools/scripts/warm.sh" build "$2")
    else
      start=(timeout -k 2 "$timeout" "$root/tools/scripts/bounded" --run -- bash -c "$2")
    fi
  else
    start=("$root/tools/scripts/bounded" --timeout "$timeout" -- bash -c "$2")
  fi
  # From here a signal ends this only once the build has (above). Every
  # process of the build carries the variable, its first too, so one that
  # comes before `pid` is set stops the build all the same.
  pid=
  trap 'finish 129' HUP
  trap 'finish 130' INT
  trap 'finish 143' TERM
  BAUD_WARM_BUILD=$root BAUD_WARM_ADMITTED=$root "${low[@]}" "${start[@]}" &
  pid=$!
  echo "$pid" >"$pidfile"
  # `pause` writes the flag and then reads this file, and this wrote the file
  # and then reads the flag, so one of the two sees the other.
  if [[ -e $flag ]]; then
    kill -TERM "$pid" 2>/dev/null
  fi
  wait "$pid"
  # The first process has ended; on Linux what it did not reach may not have.
  finish $?
  ;;
pause)
  [[ $# -eq 1 ]] || usage
  mkdir -p "$state" && : >"$flag" || exit 1
  pid=
  if [[ -f $pidfile ]]; then
    pid=$(<"$pidfile")
  fi
  # A pid file a killed build left behind can name a pid reused since, so
  # the pid is signalled only while its command line still names bounded.
  was=no
  if alive_as "$pid" bounded || [[ -n $(tree) ]]; then
    was=yes
  fi
  if ! stop "$pid"; then
    echo "warm: paused, but measurements may not start yet" >&2
    exit 1
  fi
  if [[ $was == yes ]]; then
    echo "warm: the build in flight was stopped"
  fi
  echo "warm: paused; measurements may start"
  ;;
resume)
  [[ $# -eq 1 ]] || usage
  rm -f "$flag" || exit 1
  echo "warm: resumed; the next save starts a build"
  ;;
status)
  [[ $# -eq 1 ]] || usage
  line="warm:"
  watching=no
  if [[ -f $watchfile ]] && alive_as "$(<"$watchfile")" watchexec; then
    watching=yes
    line+=" watching (pid $(<"$watchfile"))"
  else
    line+=" no watcher"
  fi
  if [[ -e $flag ]]; then line+=", paused"; else line+=", not paused"; fi
  if [[ -f $pidfile ]] && alive_as "$(<"$pidfile")" bounded; then
    line+=", building (pid $(<"$pidfile"))"
  else
    line+=", no build running"
  fi
  echo "$line"
  [[ $watching == yes ]]
  ;;
*) usage ;;
esac
