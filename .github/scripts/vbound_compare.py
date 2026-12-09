#!/usr/bin/env python3
"""Compares runs of regional-nuisance made with different default bounds on an unknown vertical
rate (row w2-62, OA-CA-064): alerts, nuisance, alerts with the recorded altitudes 6,000 ft or more
apart, loss events with an alert open at onset that the reference run had and this run has not, and
the lead on one pair. Standard library only.

usage: vbound_compare.py DIR REFERENCE PAIR_A PAIR_B RUN...
reads DIR/sweep-RUN-report.txt and DIR/sweep-RUN-events.tsv for the reference and each run; the
reference is printed as the first row.
"""
import re
import sys
from pathlib import Path


def parse_report(text):
    alerts = re.search(r"conflict alerts raised (\d+)", text)
    nuisance = re.search(r"^nuisance\t(\d+)\t", text, re.M)
    far = 0
    section = text.split("by recorded altitude difference at the first second", 1)
    if len(section) == 2:
        for line in section[1].splitlines()[1:]:
            cells = line.split("\t")
            if len(cells) < 7:
                break
            if cells[0] in ("6,000 to under 12,000", "12,000 and over"):
                far += int(cells[1])
    coasting = re.search(r"coasting \d+ \(([\d.]+)%\)", text)
    return {
        "coasting": coasting.group(1) if coasting else "n/a",
        "alerts": int(alerts.group(1)) if alerts else None,
        "nuisance": int(nuisance.group(1)) if nuisance else None,
        "far_apart": far,
    }


def parse_events(text):
    """Map (a, b, onset_s) to (open_at_onset, lead_s) for each loss event."""
    events = {}
    for line in text.splitlines()[1:]:
        cells = line.split("\t")
        if len(cells) < 14:
            continue
        events[(cells[0], cells[1], cells[2])] = (cells[12] == "1", cells[13])
    return events


def compare(reference, runs, pair):
    """Rows of the table: one per bound, with the events open at onset in the reference and not in it."""
    ref_events = reference["events"]
    wanted = {key for key, (open_at, _) in ref_events.items() if open_at}
    rows = []
    for bound, run in runs:
        events = run["events"]
        lost = sorted(key for key in wanted if not events.get(key, (False, ""))[0])
        lead = [
            events[key][1]
            for key in events
            if key[0] == pair[0] and key[1] == pair[1] and events[key][0]
        ]
        rows.append((bound, run["report"], len(wanted), len(lost), lost, lead))
    return rows


def main(argv):
    if len(argv) < 6:
        print(__doc__)
        return 2
    directory, ref_bound, pair_a, pair_b = Path(argv[1]), argv[2], argv[3], argv[4]
    bounds = argv[5:]

    def load(bound):
        report = (directory / f"sweep-{bound}-report.txt").read_text()
        events = (directory / f"sweep-{bound}-events.tsv").read_text()
        return {"report": parse_report(report), "events": parse_events(events)}

    reference = load(ref_bound)
    # The reference is the first row: its own lead on the pair is what the others are read against.
    runs = [(ref_bound, reference)] + [(bound, load(bound)) for bound in bounds]
    print(
        f"reference bound {ref_bound} ft/min; events with an alert open at onset in it: "
        f"{sum(1 for v in reference['events'].values() if v[0])}"
    )
    print("run\talerts\tnuisance\tfar apart\tcoasting %\tonset alerts of the reference\tlost\tlead on " + pair_a + "/" + pair_b)
    for bound, report, wanted, lost, keys, lead in compare(reference, runs, (pair_a, pair_b)):
        print(
            f"{bound}\t{report['alerts']}\t{report['nuisance']}\t{report['far_apart']}\t"
            f"{report['coasting']}\t{wanted}\t{lost}\t{','.join(lead) or 'none'}"
        )
        for key in keys[:20]:
            print(f"  lost: {key[0]} {key[1]} onset {key[2]}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
