"""The sums of a run of the drill in guests (row w5-04), from the output of each of its jobs."""
import re
import sys

SWITCH = re.compile(r"^pair-drill\tFIGURE\t([^\t]+)\tof (\d+)\tleast (\d+)\tmiddle \d+\tworst (\d+) ms")
ENDS = re.compile(r"entries lost (\d+) of (\d+)\ttimes two served (\d+)\tframes with other alerts (\d+) of (\d+)")
SOUNDS = re.compile(r"sounds never given (\d+)\tof them the alert still listed (\d+)\tgiven twice (\d+)")

kinds, totals, sounds, unfinished = {}, [0] * 5, [0] * 3, []
for path in sys.argv[1:]:
    ended = False
    with open(path, encoding="utf-8", errors="replace") as output:
        for line in output:
            if found := SWITCH.match(line):
                of, worst = kinds.get(found[1], (0, 0))
                kinds[found[1]] = (of + int(found[2]), max(worst, int(found[4])))
            elif found := ENDS.search(line):
                totals = [a + int(b) for a, b in zip(totals, found.groups())]
                ended = True
            elif found := SOUNDS.search(line):
                sounds = [a + int(b) for a, b in zip(sounds, found.groups())]
            elif line.startswith("pair-drill\tFINDING"):
                print(line.rstrip())
    if not ended:
        unfinished.append(path)

# A cable to the other or the witness, cut alone, is no switch.
switches = 0
for kind, (of, worst) in sorted(kinds.items()):
    still = kind.startswith(("cable", "witness"))
    switches += 0 if still else of
    print(f"{kind}: {of} {'cuts with no switch due' if still else 'switches'}, longest gap {worst} ms")
print(f"switches in all: {switches}")
print(f"entries lost: {totals[0]} of {totals[1]} accepted")
print(f"times two served: {totals[2]}")
print(f"frames with other alerts than the reference: {totals[3]} of {totals[4]}")
print(f"sounds never given: {sounds[0]}, of them with the alert still listed: {sounds[1]}; given twice: {sounds[2]}")
if unfinished:
    print(f"jobs that did not reach their end: {unfinished}")
    sys.exit(1)
