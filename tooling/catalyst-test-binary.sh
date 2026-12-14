#!/usr/bin/env sh
# Run one test binary of tooling/catalyst-test.sh and report what it leaves behind.
# CATALYST_TEST_BINARY_TIMEOUT caps a binary's wall clock (default 900 s, 0 removes the cap): past it
# the binary is killed and the run fails naming the tests libtest reported still running, instead of
# holding the job open until the job's own timeout with nothing in the log.
set -eu
spec="$1"
logs="$2"
tab=$(printf '\t')
slice=
case "$spec" in
  *"${tab}slice="*)
    binary="${spec%"${tab}slice="*}"
    slice="${spec##*"${tab}slice="}"
    ;;
  *)
    binary="$spec"
    ;;
esac
name=$(basename "$binary")
label="$name"
log="$logs/$name.log"
overdue="$logs/$name.overdue"
if [ -n "$slice" ]; then
  slice_part="${slice%/*}"
  slice_total="${slice#*/}"
  case "$slice" in
    [1-9]*/[1-9]*)
      case "$slice_part$slice_total" in
        *[!0-9]*) echo "catalyst-test: invalid slice '$slice' for $name" >&2; exit 1 ;;
      esac
      if [ "$slice_part" -gt "$slice_total" ]; then
        echo "catalyst-test: invalid slice '$slice' for $name" >&2
        exit 1
      fi
      ;;
    *)
      echo "catalyst-test: invalid slice '$slice' for $name" >&2
      exit 1
      ;;
  esac
  label="${name}[${slice}]"
  log="$logs/${name}.slice-${slice_part}-${slice_total}.log"
  overdue="$logs/${name}.slice-${slice_part}-${slice_total}.overdue"
fi
case "$name" in
  node_*) RUST_TEST_THREADS="$3"; export RUST_TEST_THREADS ;;
  sockets_*) RUST_TEST_THREADS="$4"; export RUST_TEST_THREADS ;;
esac
deadline="${CATALYST_TEST_BINARY_TIMEOUT:-900}"
case $deadline in
  *[!0-9]*) echo "catalyst-test: CATALYST_TEST_BINARY_TIMEOUT must be whole seconds, not '$deadline'" >&2; exit 1 ;;
esac
rm -f "$overdue"
if [ -z "$slice" ]; then
  "$binary" > "$log" 2>&1 &
else
  python3 -c '
import os, re, subprocess, sys
binary, part, total = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
listed = subprocess.run([binary, "--list", "--format", "terse"], capture_output=True, text=True)
if listed.returncode != 0:
    sys.stderr.write(listed.stdout + listed.stderr)
    sys.exit(listed.returncode)
names = []
for line in listed.stdout.splitlines():
    if not line.strip():
        continue
    match = re.fullmatch(r"([^\s]+): (test|benchmark)", line)
    if match is None:
        sys.exit(f"catalyst-test: malformed --list output from {binary}: {line!r}")
    if match[2] == "test":
        names.append(match[1])
if not names or len(names) != len(set(names)):
    sys.exit(f"catalyst-test: invalid test inventory from {binary} ({len(names)} entries)")
selected = sorted(names)[part - 1 :: total]
if not selected:
    print("test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s")
    sys.exit(0)
argv = [binary, "--exact", *selected]
arg_bytes = sum(len(a.encode("utf-8")) + 1 + 8 for a in argv) + 8
env_bytes = sum(len(k.encode("utf-8")) + len(v.encode("utf-8")) + 2 + 8 for k, v in os.environ.items()) + 8
try:
    sys_arg_max = os.sysconf("SC_ARG_MAX")
except (AttributeError, OSError, ValueError):
    sys_arg_max = 262144
budget = min(196608, max(32768, sys_arg_max - env_bytes - 16384))
if arg_bytes > budget:
    sys.exit(f"catalyst-test: slice {part}/{total} of {binary} exceeds arg budget ({arg_bytes} > {budget}); increase slices in tooling/catalyst-test-durations.tsv")
os.execv(binary, [binary, "--exact", *selected])
' "$binary" "$slice_part" "$slice_total" > "$log" 2>&1 &
fi
running=$!
watchdog=
if [ "$deadline" -gt 0 ]; then
  (nap=; trap 'kill "$nap" 2>/dev/null; exit 0' TERM; sleep "$deadline" & nap=$!; wait "$nap"; : > "$overdue"; kill -9 "$running" 2>/dev/null) >/dev/null 2>&1 &
  watchdog=$!
fi
trap '[ -z "$watchdog" ] || kill "$watchdog" 2>/dev/null; kill -9 "$running" 2>/dev/null; exit 130' INT TERM
status=0
wait "$running" || status=$?
trap - INT TERM
[ -z "$watchdog" ] || kill "$watchdog" 2>/dev/null || true
if [ "$status" -eq 0 ]; then
  sed -n "s|^test result|$label|p" "$log"
  exit 0
fi
cat "$log"
[ -z "$(tail -c1 "$log")" ] || echo
if [ -e "$overdue" ]; then
  unfinished=$(awk '
    / has been running for over / { t = $0; sub(/^test /, "", t); sub(/ has been running for over .*/, "", t); warned[t] = 1; slow++; next }
    /^test .* \.\.\. (ok|FAILED|ignored)/ { t = $0; sub(/^test /, "", t); sub(/ \.\.\. .*/, "", t); sub(/ - should panic$/, "", t); done[t] = 1; next }
    /^test .* \.\.\. *$/ { last = $0; sub(/^test /, "", last); sub(/ \.\.\. *$/, "", last); sub(/ - should panic$/, "", last) }
    END {
      for (t in warned) if (!(t in done)) print t
      if (!slow && last != "" && !(last in done)) print last
    }' "$log" | sort -u | tr '\n' ' ' | sed 's/ $//')
  line="catalyst-test: $label ran past the ${deadline}s deadline; unfinished tests: ${unfinished:-none reported, see the end of its log above}"
else
  if [ "$status" -gt 128 ]; then why="was killed by signal $((status - 128))"; else why="exited with status $status"; fi
  failed=$(sed -n 's/^test \(.*\) \.\.\. FAILED$/\1/p' "$log" | tr '\n' ' ' | sed 's/ $//')
  line="catalyst-test: $label $why; failed tests: ${failed:-none reported, see the end of its log above}"
fi
echo "$line"
echo "$line" >> "$logs/failures"
exit 1
