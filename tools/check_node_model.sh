#!/usr/bin/env bash
# Runs TLC on the node record model (docs/tla/NodeRecord.tla, NodeLanes.tla, NodeSets.tla and NodeSearch.tla) and on
# that of who serves from two machines (ServingLease.tla): the model must pass, each weakened
# variant must fail with a counterexample, and each reachability check must be violated (the
# model is not vacuous). Needs Java 21 and the TLA+ tools jar; set JAVA and TLA2TOOLS to override.
# One TLC run at a time, in the foreground. Prints one line for each run and exits non-zero if any
# run does not end as expected. Seven more searches of ServingLease take far longer than the rest: `full` runs them
# too, and the name of one of them runs it alone. The two with two faults are run in parts, one for each pair of
# kinds of fault: the name and a pair, as `ServingLease_TwoFaults link+end`, runs one part, as the workflow does
# when asked by hand, and `parts` shows at small bounds that the parts together are the whole. TLC_WORKERS and
# TLC_HEAP give a large search more than one thread and 2 GB; TLC_LIMIT ends each run after so long and says how
# far it was.
set -uo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
java=${JAVA:-$HOME/.local/opt/jdk-21.0.13.1+2-jre/bin/java}
jar=${TLA2TOOLS:-$HOME/.local/opt/tlaplus-1.8.0/tla2tools.jar}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# TLC reads a configuration beside its model and writes traces there, so it works on a copy.
spec=$work/tla
cp -r "$here/docs/tla" "$spec"
fail=0

run() { # name cfg expectation (pass, or the invariant that must be violated) [module] [more TLC arguments]
  local name=$1 cfg=$2 expect=$3 module=${4:-NodeRecord}
  shift $(($# > 4 ? 4 : $#))
  local log=$work/$name.log
  (cd "$work" && timeout "${TLC_LIMIT:-0}" "$java" -XX:+UseParallelGC "-Xmx${TLC_HEAP:-2g}" -cp "$jar" tlc2.TLC -workers "${TLC_WORKERS:-1}" -difftrace \
    -metadir "$work/states-$name" "$@" -config "$cfg" "$spec/$module.tla" > "$log" 2>&1)
  rm -rf "$work/states-$name"
  local states
  states=$(grep -E "states generated" "$log" | tail -1 | sed 's/^ *//')
  if [ "$expect" = pass ]; then
    if grep -q "Model checking completed. No error has been found." "$log"; then
      echo "ok   $name: passes ($states, $(grep -o "depth of the complete state graph search is [0-9]*" "$log" | awk '{print "depth " $NF}'))"
    else
      # The trace, which is what says why, and the end.
      echo "FAIL $name: expected no error"; grep "^Progress" "$log" | tail -3; sed -n '/^Error:/,$p' "$log" | head -3000; tail -5 "$log"; fail=1
    fi
  elif [ "$expect" = deadlock ]; then
    if grep -q "Deadlock reached." "$log"; then
      echo "ok   $name: deadlock, as required ($states)"
    else
      echo "FAIL $name: expected a deadlock"; tail -5 "$log"; fail=1
    fi
  else
    if grep -q "Invariant $expect is violated." "$log"; then
      echo "ok   $name: $expect violated, as required ($states)"
    else
      echo "FAIL $name: expected $expect to be violated"; tail -5 "$log"; fail=1
    fi
  fi
}

large="ServingLease_TwoFaults ServingLease_TwoFaultsEntry ServingLease_AnyDelay ServingLease_Past ServingLease_PastLate ServingLease_MistakeEntry ServingLease_DiskTwo"
kinds="link cut stop lose end"
pairs=$(set -- $kinds; while [ $# -gt 0 ]; do for k in "$@"; do echo "$1+$k"; done; shift; done)

# The configuration of one part: that of the search with Only naming the pair.
part() { # cfg pair to
  local a=${2%+*} b=${2#*+}
  local only="\"$a\""
  [ "$a" = "$b" ] || only="$only, \"$b\""
  sed "s/^    Only = .*/    Only = {$only}/" "$1" > "$3"
}

# Runs a search that writes down its states, and keeps a digest of each in $work/<name>.states: the text of them all
# is more than the disk of a runner. TLC writes into a pipe that this script holds open for as long as the run, so
# the reader ends with the run, also when TLC never wrote.
states_of() { # name cfg
  mkfifo "$work/$1.dump"
  exec 9<> "$work/$1.dump" 8< "$work/$1.dump"
  python3 -I - "$work/$1.states" 9>&- <<'PY' &
import hashlib, re, sys

def digest(lines):
    body = re.sub(r"of \|-> \{[^}]*\}", "of |-> {}", "".join(lines[1:]).strip())
    return hashlib.sha256(body.encode()).digest()[:16] if body else b""

with open(8) as dump, open(sys.argv[1], "wb") as out:
    lines = []
    for line in dump:
        if line != "\n":
            lines.append(line)
        elif lines:
            out.write(digest(lines))
            lines = []
    if lines:
        out.write(digest(lines))
PY
  local reader=$!
  exec 8<&-
  run "$1" "$2" pass ServingLease -dump "$work/$1"
  exec 9>&-
  wait "$reader" || { echo "FAIL $1: its states could not be read"; fail=1; }
  rm "$work/$1.dump"
}

# The parts are the whole, at bounds small enough to write every state down: the states of the fifteen parts, with
# what they remember of which kinds happened left out, are those of the search with any two faults. And each part
# reaches its first and its second fault; one that cannot is said, and is not a pass.
parts() {
  local small=$spec/small.cfg
  sed -e 's/^    La = .*/    La = 1/' -e 's/^    Lv = .*/    Lv = 1/' -e 's/^    MaxT = .*/    MaxT = 2/' \
    -e 's/^    MaxE = .*/    MaxE = 1/' -e 's/^    Slow = .*/    Slow = FALSE/' "$spec/ServingLease_TwoFaults.cfg" > "$small"
  states_of small-whole "$small"
  for pair in $pairs; do
    part "$small" "$pair" "$spec/small-$pair.cfg"
    states_of "small-$pair" "$spec/small-$pair.cfg"
    for reach in NeverOne NeverBoth; do
      sed "s/^INVARIANTS.*/INVARIANTS $reach/" "$spec/small-$pair.cfg" > "$spec/$reach-$pair.cfg"
      run "reach-$pair-$reach" "$spec/$reach-$pair.cfg" "$reach" ServingLease
    done
  done
  python3 -I - "$work" $pairs <<'PY' || fail=1
import sys

def states(name):
    with open(f"{work}/{name}.states", "rb") as f:
        return set(iter(lambda: f.read(16), b""))

work, pairs = sys.argv[1], sys.argv[2:]
whole = states("small-whole")
together = set()
for pair in pairs:
    together |= states("small-" + pair)
same = len(pairs) == 15 and len(whole) > 0 and whole == together
print(("ok   " if same else "FAIL ") + f"parts: {len(pairs)} parts, {len(together)} states together, {len(whole)} in the whole,"
      f" {len(whole - together)} only in the whole, {len(together - whole)} only in the parts")
sys.exit(0 if same else 1)
PY
}

case " $large " in
  *" ${1:-none} "*)
    cfg=$spec/$1.cfg
    if [ -n "${2:-}" ] && [ "$2" != all ]; then
      case " $(echo $pairs) " in *" $2 "*) ;; *) echo "no such pair: $2"; exit 2 ;; esac
      part "$cfg" "$2" "$spec/part.cfg"
      cfg=$spec/part.cfg
    fi
    run "$1${2:+ $2}" "$cfg" pass ServingLease
    [ $fail = 0 ] && echo "NODE-MODEL-OK"
    exit $fail ;;
esac
if [ "${1:-}" = parts ]; then
  parts
  [ $fail = 0 ] && echo "NODE-MODEL-OK"
  exit $fail
fi

run NodeRecord "$spec/NodeRecord.cfg" pass
run NodeRecord_WeakFetch "$spec/NodeRecord_WeakFetch.cfg" NoForgedInRecord
run NodeRecord_WeakShadow "$spec/NodeRecord_WeakShadow.cfg" ServingAfterRecoveryIsCorrect
for reach in NeverClassedData NeverClassedCompute NeverServesAfterRecovery; do
  sed "s/^INVARIANTS.*/INVARIANTS $reach/" "$spec/NodeRecord.cfg" > "$spec/reach-$reach.cfg"
  run "reach-$reach" "$spec/reach-$reach.cfg" "$reach"
done

# The two lanes: no alarm unless the states differ over identical reconciled inputs.
run NodeLanes "$spec/NodeLanes.cfg" pass NodeLanes
run NodeLanes_WeakCompare "$spec/NodeLanes_WeakCompare.cfg" NoFalseAlarm NodeLanes
for reach in NeverFetches NeverAlarms; do
  sed "s/^INVARIANTS.*/INVARIANTS $reach/" "$spec/NodeLanes.cfg" > "$spec/lanes-$reach.cfg"
  run "lanes-reach-$reach" "$spec/lanes-$reach.cfg" "$reach" NodeLanes
done
# The growing set of a window: no false alarm, revisions grow, one body per set, and every
# node ends with the same set once the summaries have arrived (a deadlock otherwise).
run NodeSets "$spec/NodeSets.cfg" pass NodeSets
run NodeSets_WeakCompare "$spec/NodeSets_WeakCompare.cfg" NoFalseAlarm NodeSets
run NodeSets_WeakShrink "$spec/NodeSets_WeakShrink.cfg" RevisionsGrow NodeSets
run NodeSets_WeakRepublish "$spec/NodeSets_WeakRepublish.cfg" OneBodyPerSet NodeSets
run NodeSets_WeakNoRevise "$spec/NodeSets_WeakNoRevise.cfg" deadlock NodeSets
for reach in NeverRevised NeverAlarms; do
  sed "s/^INVARIANTS.*/INVARIANTS $reach/" "$spec/NodeSets.cfg" > "$spec/sets-$reach.cfg"
  run "sets-reach-$reach" "$spec/sets-$reach.cfg" "$reach" NodeSets
done
# A member that signs two different summaries: its value only goes up to VOID, the nodes end with
# the same value for it whatever the order, nothing but the liar is ever VOID; without the VOID
# rule, or without the exchange of what nodes hold, they end with different values for ever.
run NodeSets_Liar "$spec/NodeSets_Liar.cfg" pass NodeSets
run NodeSets_LiarNoVoid "$spec/NodeSets_LiarNoVoid.cfg" deadlock NodeSets
run NodeSets_LiarNoExchange "$spec/NodeSets_LiarNoExchange.cfg" deadlock NodeSets
sed "s/^INVARIANTS.*/INVARIANTS NeverVoid/" "$spec/NodeSets_Liar.cfg" > "$spec/liar-NeverVoid.cfg"
run liar-reach-NeverVoid "$spec/liar-NeverVoid.cfg" NeverVoid NodeSets
# A memory bound (OA-NOD-032): a node forgets a window and holds one of two summaries of a member.
# With the search every state ends with equal records; without it, or with it only inside memory,
# the nodes end with records that differ for good (a deadlock); a window can be forgotten while the
# two records differ, and a member can be void (the model is not vacuous).
run NodeSearch "$spec/NodeSearch.cfg" pass NodeSearch
run NodeSearch_NoSearch "$spec/NodeSearch_NoSearch.cfg" deadlock NodeSearch
run NodeSearch_NoOldSearch "$spec/NodeSearch_NoOldSearch.cfg" deadlock NodeSearch
for reach in NeverApart NeverVoid; do
  sed "s/^INVARIANTS.*/INVARIANTS $reach/" "$spec/NodeSearch.cfg" > "$spec/search-$reach.cfg"
  run "search-reach-$reach" "$spec/search-$reach.cfg" "$reach" NodeSearch
done
# Who serves of two engines, with a witness on a third machine (OA-REG-143): never two, and no confirmed entry lost;
# each rule switched off fails, and a takeover and ALONE are reached.
run ServingLease "$spec/ServingLease.cfg" pass ServingLease
# A disk that stops taking writes between any two steps (OA-REG-157): the same with one fault, and another engine can
# still take the session. With two faults it is large (ServingLease_DiskTwo).
run ServingLease_Disk "$spec/ServingLease_Disk.cfg" pass ServingLease
sed "s/^INVARIANTS.*/INVARIANTS NeverTakenFromStuck/" "$spec/ServingLease_Disk.cfg" > "$spec/lease-stuck.cfg"
run lease-reach-NeverTakenFromStuck "$spec/lease-stuck.cfg" NeverTakenFromStuck ServingLease
# Orders past the rule (OA-REG-144), two at most: never two that serve, and nothing confirmed lost but by an order; a
# machine that starts again waits for the other engine, and a mistaken order ends once the two can talk. The searches
# with two faults of any kind are large (ServingLease_Past, ServingLease_PastLate with everything late, and
# ServingLease_MistakeEntry).
run ServingLease_PastTwice "$spec/ServingLease_PastTwice.cfg" pass ServingLease
run ServingLease_WeakOrder "$spec/ServingLease_WeakOrder.cfg" OneServes ServingLease
run ServingLease_Mistake "$spec/ServingLease_Mistake.cfg" pass ServingLease
run ServingLease_WeakGate "$spec/ServingLease_WeakGate.cfg" OneServes ServingLease
run ServingLease_WeakGateWitness "$spec/ServingLease_WeakGateWitness.cfg" OneServes ServingLease
run ServingLease_WeakGateAlone "$spec/ServingLease_WeakGateAlone.cfg" OneServes ServingLease
run ServingLease_WeakYield "$spec/ServingLease_WeakYield.cfg" BothEnd ServingLease
for reach in NeverOrdered NeverOrderedTwice NeverLostByOrder; do
  sed "s/^INVARIANTS.*/INVARIANTS $reach/" "$spec/ServingLease_Past.cfg" > "$spec/past-$reach.cfg"
  run "past-reach-$reach" "$spec/past-$reach.cfg" "$reach" ServingLease
done
if [ "${1:-}" = full ]; then
  parts
  for name in ServingLease_TwoFaults ServingLease_TwoFaultsEntry; do
    for pair in $pairs; do
      part "$spec/$name.cfg" "$pair" "$spec/$name-$pair.cfg"
      run "$name-$pair" "$spec/$name-$pair.cfg" pass ServingLease
    done
  done
  run ServingLease_AnyDelay "$spec/ServingLease_AnyDelay.cfg" pass ServingLease
  run ServingLease_Past "$spec/ServingLease_Past.cfg" pass ServingLease
  run ServingLease_PastLate "$spec/ServingLease_PastLate.cfg" pass ServingLease
  run ServingLease_MistakeEntry "$spec/ServingLease_MistakeEntry.cfg" pass ServingLease
  run ServingLease_DiskTwo "$spec/ServingLease_DiskTwo.cfg" pass ServingLease
fi
run ServingLease_Begin "$spec/ServingLease_Begin.cfg" pass ServingLease
sed "s/^INVARIANTS.*/INVARIANTS NeverTakesOver/" "$spec/ServingLease_Begin.cfg" > "$spec/lease-begin.cfg"
run lease-reach-begun-NeverTakesOver "$spec/lease-begin.cfg" NeverTakesOver ServingLease
run ServingLease_WeakTicket "$spec/ServingLease_WeakTicket.cfg" OneServes ServingLease
run ServingLease_WeakMargin "$spec/ServingLease_WeakMargin.cfg" OneServes ServingLease
run ServingLease_WeakAlone "$spec/ServingLease_WeakAlone.cfg" OneServes ServingLease
run ServingLease_WeakStart "$spec/ServingLease_WeakStart.cfg" OneServes ServingLease
run ServingLease_WeakRun "$spec/ServingLease_WeakRun.cfg" OneServes ServingLease
run ServingLease_WeakBlank "$spec/ServingLease_WeakBlank.cfg" OneServes ServingLease
run ServingLease_WeakEntry "$spec/ServingLease_WeakEntry.cfg" NoConfirmedLost ServingLease
for reach in NeverTakesOver NeverAlone AloneNeverBehind NeverTakenFromQuit; do
  sed "s/^INVARIANTS.*/INVARIANTS $reach/" "$spec/ServingLease.cfg" > "$spec/lease-$reach.cfg"
  run "lease-reach-$reach" "$spec/lease-$reach.cfg" "$reach" ServingLease
done
[ $fail = 0 ] && echo "NODE-MODEL-OK"
exit $fail
