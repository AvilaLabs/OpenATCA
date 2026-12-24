#!/usr/bin/env bash
# Runs TLC on the node record model (docs/tla/NodeRecord.tla, NodeLanes.tla, NodeSets.tla and NodeSearch.tla) and on
# that of who serves from two machines (ServingLease.tla): the model must pass, each weakened
# variant must fail with a counterexample, and each reachability check must be violated (the
# model is not vacuous). Needs Java 21 and the TLA+ tools jar; set JAVA and TLA2TOOLS to override.
# One TLC run at a time, in the foreground. Prints one line for each run and exits non-zero if any
# run does not end as expected. With `full` three more searches of ServingLease are run, of 6, 10 and 9 minutes; they
# came to their end without an error on 24 Dec, so the workflow leaves them out.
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

run() { # name cfg expectation (pass, or the invariant that must be violated) [module]
  local name=$1 cfg=$2 expect=$3 module=${4:-NodeRecord}
  local log=$work/$name.log
  (cd "$work" && "$java" -XX:+UseParallelGC -Xmx2g -cp "$jar" tlc2.TLC -workers 1 \
    -metadir "$work/states-$name" -config "$cfg" "$spec/$module.tla" > "$log" 2>&1)
  local states
  states=$(grep -E "states generated" "$log" | tail -1 | sed 's/^ *//')
  if [ "$expect" = pass ]; then
    if grep -q "Model checking completed. No error has been found." "$log"; then
      echo "ok   $name: passes ($states)"
    else
      echo "FAIL $name: expected no error"; tail -5 "$log"; fail=1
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
if [ "${1:-}" = full ]; then
  run ServingLease_TwoFaults "$spec/ServingLease_TwoFaults.cfg" pass ServingLease
  run ServingLease_TwoFaultsEntry "$spec/ServingLease_TwoFaultsEntry.cfg" pass ServingLease
  run ServingLease_AnyDelay "$spec/ServingLease_AnyDelay.cfg" pass ServingLease
fi
run ServingLease_WeakMargin "$spec/ServingLease_WeakMargin.cfg" OneServes ServingLease
run ServingLease_WeakAlone "$spec/ServingLease_WeakAlone.cfg" OneServes ServingLease
run ServingLease_WeakStart "$spec/ServingLease_WeakStart.cfg" OneServes ServingLease
run ServingLease_WeakRun "$spec/ServingLease_WeakRun.cfg" OneServes ServingLease
run ServingLease_WeakBlank "$spec/ServingLease_WeakBlank.cfg" OneServes ServingLease
run ServingLease_WeakEntry "$spec/ServingLease_WeakEntry.cfg" NoConfirmedLost ServingLease
for reach in NeverTakesOver NeverAlone; do
  sed "s/^INVARIANTS.*/INVARIANTS $reach/" "$spec/ServingLease.cfg" > "$spec/lease-$reach.cfg"
  run "lease-reach-$reach" "$spec/lease-$reach.cfg" "$reach" ServingLease
done
[ $fail = 0 ] && echo "NODE-MODEL-OK"
exit $fail
