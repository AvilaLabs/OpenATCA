#!/usr/bin/env bash
# The four networks of the pair drill (row w5-04), made with the rights of root: machine 1, machine 2,
# the witness and the displays, with a cable of its own (veth) between each two that talk. In network
# A the cable to B is the interface `to-B`, and its address is 10.90.XY.1 for the lower of the two
# numbers and 10.90.XY.2 for the higher (machine 1 is 1, machine 2 is 2, the witness 3, the displays 4).
set -euo pipefail
names=([1]=m1 [2]=m2 [3]=w [4]=d)
for n in 1 2 3 4; do
  ip netns del "oa-${names[$n]}" 2>/dev/null || true
  ip netns add "oa-${names[$n]}"
  ip -n "oa-${names[$n]}" link set lo up
done
for cable in 12 13 23 14 24; do
  a=${names[${cable:0:1}]} b=${names[${cable:1:1}]}
  ip link add "to-$b" netns "oa-$a" type veth peer name "to-$a" netns "oa-$b"
  ip -n "oa-$a" addr add "10.90.$cable.1/30" dev "to-$b"
  ip -n "oa-$b" addr add "10.90.$cable.2/30" dev "to-$a"
  ip -n "oa-$a" link set "to-$b" up
  ip -n "oa-$b" link set "to-$a" up
done
