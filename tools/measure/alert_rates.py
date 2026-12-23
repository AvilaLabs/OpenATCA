#!/usr/bin/env python3
"""Why a vertical rate is unknown to the conflict alert, and what narrower ranges would cost (rows w4-21,
w2-54), from the tables `regional-scale-load --clip FILE --alert-dump DIR --alert-rates` writes. Only
counts are printed: no address, no code of an aircraft and no time of an event.

    python3 -I alert_rates.py DIR [--vmin FT]

The rule of the engine is worked out again here from what it was given of each pair, second by second.
When that is not the engine's own answer on at least 99 % of the rows, those it raised and those it did
not each on their own, nothing is said of the alternatives. An alternative changes the vertical range
only, and never widens it, so it can only drop conflict seconds the engine had. The alternatives are
measurements, not proposals.
"""
from __future__ import annotations

import argparse
import csv
import math
import random
import sys
from collections import Counter, defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import alert_count as ac  # noqa: E402

LOOK_AHEAD_S = 120.0
DEFAULT_FPM = 10000.0
FLOOR_FPM, FRACTION, STEP_FPM = 1000.0, 0.25, 4.0
PULL_FPM_S = 386.0  # 0.2 g
KNOWN_DRIFT_FPM = 500.0
NO_REPORT, NO_TRACKER = -32768, 0
LEVEL_FPS = 5.0e-5
AGREEMENT = 0.99
HOLD_S = 120
AGES = ("up to 1 s", "1 to 5", "5 to 10", "10 to 20", "over 20", "not told")
USED = ("own report", "tracker's", "raised bound", "default")
VOLUMES = (("1,300 m / 300 ft", 1300.0, 300.0), ("3 NM / 1,000 ft", 3 * ac.NM_M, 1000.0),
           ("5 NM / 1,000 ft", 5 * ac.NM_M, 1000.0))
NOT_APART = ac.GROUPS[:3]
OUTCOMES = ("given", "no altitude evidence", "no rate in the report, or too old", "altitudes disagree",
            "fast rate, not trusted", "bound widened on a fast rate")


def number(text: str) -> float | None:
    return float(text) if text else None


def age_class(age: float | None) -> str:
    if age is None:
        return AGES[5]
    return AGES[sum(age > edge for edge in (1.0, 5.0, 10.0, 20.0))]


class Side:
    """What the engine was given of one aircraft of a pair."""

    __slots__ = ("alt", "rate", "bound", "report", "centre", "half", "age_s")

    def __init__(self, row: dict, prefix: str) -> None:
        self.alt = number(row[prefix + "_alt_ft"])
        self.rate = number(row[prefix + "_rate_fpm"])
        self.bound = float(row[prefix + "_bound_fpm"])
        report = int(row[prefix + "_report_q4"])
        self.report = None if report == NO_REPORT else report * STEP_FPM
        half = int(row[prefix + "_tracker_half_q4"])
        self.centre = int(row[prefix + "_tracker_q4"]) * STEP_FPM
        self.half = None if half == NO_TRACKER else half * STEP_FPM
        self.age_s = int(row[prefix + "_alt_age_ds"]) / 10.0


class Rule:
    """The present rule, or one alternative to it."""

    def __init__(self, name: str, growth_cap_s: float | None = None, sigmas: float = 6.0, reported_known: bool = False,
                 ramp: str | None = None, sampled: bool = False) -> None:
        self.name, self.sigmas, self.reported_known, self.ramp = name, sigmas, reported_known, ramp
        self.growth_cap = None if growth_cap_s is None else growth_cap_s * PULL_FPM_S
        self.sampled = sampled or ramp is not None


def rate_range(side: Side, rule: Rule) -> tuple[str, float, float, float | None, float]:
    """Which range an unknown rate has, its ends, its centre (none when no rate is behind it) and the
    margin round the centre, feet per minute."""
    if side.report is not None:
        growth = side.bound if rule.growth_cap is None else min(side.bound, rule.growth_cap)
        margin = max(FLOOR_FPM, FRACTION * abs(side.report)) + growth
        used, centre = USED[0], side.report
    elif side.bound:
        return USED[2], -side.bound, side.bound, None, side.bound
    else:
        if side.half is not None:
            margin = STEP_FPM * math.ceil(side.half * rule.sigmas / 6.0 / STEP_FPM)
            lo, hi = min(side.centre - margin, 0.0), max(side.centre + margin, 0.0)
            if hi - lo < 2.0 * DEFAULT_FPM:
                return USED[1], lo, hi, side.centre, margin
        return USED[3], -DEFAULT_FPM, DEFAULT_FPM, None, DEFAULT_FPM
    return used, min(centre - margin, 0.0), max(centre + margin, 0.0), centre, margin


def motion(side: Side, rule: Rule):
    """The lowest and highest rate of one aircraft, the rates it starts from under a ramp, and how far
    its altitude may have moved unseen, feet."""
    if side.rate is not None:
        return side.rate, side.rate, side.rate, side.rate, side.bound / 60.0 * side.age_s
    if rule.reported_known and side.report is not None:
        return side.report, side.report, side.report, side.report, KNOWN_DRIFT_FPM / 60.0 * side.age_s
    _, lo, hi, centre, _ = rate_range(side, rule)
    moved = max(-lo, hi) / 60.0 * side.age_s
    if rule.ramp is None or centre is None:
        return lo, hi, lo, hi, moved
    slack = PULL_FPM_S * side.age_s if rule.ramp == "aged" and side.report is not None else 0.0
    return lo, hi, max(lo, centre - slack), min(hi, centre + slack), moved


def travelled(start: float, end: float, t: float) -> float:
    """Feet moved in t seconds by a rate that goes from start to end at 0.2 g and stays there."""
    reach = abs(end - start) / PULL_FPM_S
    if t >= reach:
        return (end * t - (end - start) * reach / 2.0) / 60.0
    return (start * t + math.copysign(PULL_FPM_S, end - start) * t * t / 2.0) / 60.0


def vertical_span(dz: float, dvz: float, v: float) -> tuple[float, float, bool] | None:
    """`oa_ca::solve::vertical_span` over the look-ahead."""
    now = -v < dz < v
    if abs(dvz) < LEVEL_FPS:
        return (0.0, LOOK_AHEAD_S, True) if now else None
    first, last = sorted(((-v - dz) / dvz, (v - dz) / dvz))
    lo = 0.0 if now or first < 0.0 else first
    hi = LOOK_AHEAD_S if last > LOOK_AHEAD_S else 0.0 if now and last < 0.0 else last
    return None if lo > hi else (lo, hi, now)


def ranged_span(dz: float, lo: float, hi: float, moved: float, v: float) -> tuple[float, float, bool] | None:
    """`oa_ca::solve::aged_vertical_span`: any rate of the range, from the separation nearest level."""
    dz = math.copysign(max(abs(dz) - moved, 0.0), dz)
    best, slow = (lo, hi) if dz >= 0.0 else (hi, lo)
    first = vertical_span(dz, best, v)
    if first is None:
        return None
    if moved > 0.0:
        return first[0], LOOK_AHEAD_S, first[2]
    if first[2]:
        slow = min(max(0.0, lo), hi)
    other = vertical_span(dz, slow, v)
    return first[0], max(LOOK_AHEAD_S if other is None else other[1], first[1]), first[2]


def meets(horizontal: tuple[float, float, bool], vertical: tuple[float, float, bool] | None) -> bool:
    if vertical is None:
        return False
    return (horizontal[2] and vertical[2]) or max(horizontal[0], vertical[0]) < min(horizontal[1], vertical[1])


def in_conflict(horizontal: tuple | None, v_eff: float | None, a: Side, b: Side, rule: Rule) -> bool:
    """Whether the rule has the pair in conflict at this second."""
    if horizontal is None or v_eff is None:
        return False
    if a.alt is None or b.alt is None:
        return meets(horizontal, (0.0, LOOK_AHEAD_S, True))
    dz = b.alt - a.alt
    alo, ahi, alo0, ahi0, moved_a = motion(a, rule)
    blo, bhi, blo0, bhi0, moved_b = motion(b, rule)
    moved = moved_a + moved_b
    if a.rate is not None and b.rate is not None and moved == 0.0:
        return meets(horizontal, vertical_span(dz, (b.rate - a.rate) / 60.0, v_eff))
    if not rule.sampled:
        return meets(horizontal, ranged_span(dz, (blo - ahi) / 60.0, (bhi - alo) / 60.0, moved, v_eff))
    first, last, _ = horizontal
    steps = max(1, math.ceil((last - first) * 2.0))
    for i in range(steps + 1):
        t = first + (last - first) * i / steps
        low = dz - moved + travelled(blo0, blo, t) - travelled(ahi0, ahi, t)
        high = dz + moved + travelled(bhi0, bhi, t) - travelled(alo0, alo, t)
        if low < v_eff and high > -v_eff:
            return True
    return False


PRESENT = Rule("the present rule")
CONTROL = Rule("control: the present rule, sampled each half second", sampled=True)
ALTERNATIVES = (Rule("a. range reached at 0.2 g from the reported rate", ramp="now"),
                Rule("a2. range reached at 0.2 g from what the age allows", ramp="aged"),
                Rule("b. growth for age stopped at 10 s", growth_cap_s=10.0),
                Rule("b2. growth for age stopped at 5 s", growth_cap_s=5.0),
                Rule("c. three deviations in place of six", sigmas=3.0),
                Rule("d. rates known at the reported value", reported_known=True))
RULES = (CONTROL,) + ALTERNATIVES


def reproduce(path: Path):
    """The agreement with the engine by its own answer, the seconds in conflict of every alert, and of
    each under each alternative. The pair table is read a row at a time."""
    agreed = {True: [0, 0], False: [0, 0], "declined": [0, 0]}
    present: dict[tuple, list[int]] = defaultdict(list)
    kept: list[dict[tuple, list[int]]] = [defaultdict(list) for _ in RULES]
    with path.open(newline="") as handle:
        for row in csv.DictReader(handle):
            a, b = Side(row, "a"), Side(row, "b")
            horizontal = (float(row["h_lo"]), float(row["h_hi"]), row["h_now"] == "1") if row["h_lo"] else None
            v_eff = number(row["v_eff_ft"])
            engine = row["conflict"] == "1"
            here = row["untracked"] == "0" and in_conflict(horizontal, v_eff, a, b, PRESENT)
            count = agreed[engine if row["start_s"] else "declined"]
            count[0] += here == engine
            count[1] += 1
            if engine and row["start_s"]:
                key, second = (row["a"], row["b"], int(row["start_s"])), int(row["second"])
                present[key].append(second)
                for rule, seconds in zip(RULES, kept):
                    if in_conflict(horizontal, v_eff, a, b, rule):
                        seconds[key].append(second)
    return agreed, present, kept


def enough(agreed: dict) -> bool:
    """At least 99 % of all rows, and of the rows it raised and of those it did not each."""
    raised = agreed[True]
    not_raised = [agreed[False][i] + agreed["declined"][i] for i in (0, 1)]
    both = [raised[i] + not_raised[i] for i in (0, 1)]
    return all(n > 0 and same >= AGREEMENT * n for same, n in (raised, not_raised, both))


class Entry:
    """When the reports of one pair put it inside a volume during and after an alert."""

    __slots__ = ("inside_first", "at")

    def __init__(self, inside_first: bool, at: int | None) -> None:
        self.inside_first, self.at = inside_first, at


def entries(ta, tb, first: int, last: int) -> list[Entry]:
    found: list[Entry | None] = [None] * len(VOLUMES)
    for t in range(first, last + 1):
        a, b = ac.state(ta, None, t), ac.state(tb, None, t)
        if a is None or b is None or a["alt"] is None or b["alt"] is None:
            continue
        h, v = ac.separation(a, b)
        for i, (_, h_m, v_ft) in enumerate(VOLUMES):
            if found[i] is None and h < h_m and v < v_ft:
                found[i] = Entry(t == first, t)
        if all(found):
            break
    return [e or Entry(False, None) for e in found]


def lost_warning(first: int, new_first: int | None, entry: int) -> int:
    """Seconds of warning lost before the pair came inside at `entry`: all of it when the alternative
    has no conflict until then."""
    return min(entry, entry if new_first is None else new_first) - first


def losses(alerts: list[dict], kept: dict, others: dict) -> list[dict]:
    """The alerts an alternative removes or raises later, with what each lost before each volume. An
    alert it drops may be followed by another of the pair that it keeps, and that one then warns."""
    by_pair: dict[tuple, list[int]] = defaultdict(list)
    for (a, b, _), seconds in kept.items():
        by_pair[(a, b)].extend(seconds)
    for pair, seconds in others.items():
        by_pair[pair].extend(seconds)
    out = []
    for alert in alerts:
        own = kept.get(alert["key"])
        if own and own[0] <= alert["first"]:
            continue
        later = [t for t in by_pair.get(alert["key"][:2], ()) if t >= alert["first"]]
        new_first = min(later, default=None)
        lost = [None if e.at is None or e.inside_first else lost_warning(alert["first"], new_first, e.at)
                for e in alert["entries"]]
        # A pair already inside at the first second is lost when no alert of it is left at all.
        unwarned = [e.at is not None and (new_first is None or (not e.inside_first and new_first >= e.at))
                    for e in alert["entries"]]
        out.append({"alert": alert, "removed": not own, "delay": own[0] - alert["first"] if own else None,
                    "lost": lost, "unwarned": unwarned})
    return out


def range_table(firsts: list[dict]) -> str:
    cells: dict[tuple, list] = defaultdict(list)
    for item in firsts:
        cells[(item["used"], item["age_class"])].append(item)
        cells[(item["used"], "all")].append(item)
    rows = []
    for used in USED:
        for age in AGES + ("all",):
            got = cells.get((used, age))
            if got:
                rows.append([used, age, f"{len(got):,}", ac.share(len(got), len(firsts)),
                             ac.med([g["margin"] for g in got]), ac.med([g["reach"] for g in got]),
                             ac.med([g["std"] for g in got], 1), ac.med([g["altitude_age"] for g in got], 1),
                             ac.share(sum(g["reported"] is not None and abs(g["reported"]) < 500.0 for g in got),
                                      sum(g["reported"] is not None for g in got))])
    return ac.table(["range used", "age of the newest report", "aircraft", "share", "half-width ft/min (median)",
                     "furthest end ft/min (median)", "tracker's deviation ft/s (median)",
                     "age of the newest altitude s (median)", "of those with a reported rate, under 500 ft/min"], rows)


def first_sides(rows: list[dict]) -> list[dict]:
    """Both aircraft of every alert whose rate was unknown at its first second."""
    out = []
    for row in rows:
        for prefix in ("a", "b"):
            side = Side(row, prefix)
            if side.rate is not None:
                continue
            used, lo, hi, _, margin = rate_range(side, PRESENT)
            age = number(row[prefix + "_report_age_s"])
            out.append({"used": used, "margin": margin, "reach": max(-lo, hi), "age_class": age_class(age), "age": age,
                        "altitude_age": number(row[prefix + "_altitude_age_s"]), "std": number(row[prefix + "_std_fps"]),
                        "outcome": row[prefix + "_outcome"], "reported": number(row[prefix + "_reported_fpm"]),
                        "gap": number(row[prefix + "_gap_s"]), "steps": row[prefix + "_steps"],
                        "address": row[prefix]})
    return out


def gaps(tracks: dict, wanted: set[str] | None = None) -> tuple[list[float], int]:
    """The gaps of up to 60 s between the reports of each aircraft in the air, and how many were longer."""
    out, longer = [], 0
    for address, track in tracks.items():
        if wanted is not None and address not in wanted:
            continue
        for before, after in zip(track.t, track.t[1:]):
            if after - before > 60.0:
                longer += 1
            elif after > before:
                out.append(after - before)
    return out, longer


def gap_row(name: str, got: tuple[list[float], int]) -> list[str]:
    values, longer = got
    total = sum(values)
    # The share of time an aircraft spends in gaps, weighed by their length.
    return [name, f"{len(values):,}", ac.med(values, 1), ac.fmt(ac.quantile(values, 0.95), 1),
            ac.share(sum(v for v in values if v <= 2.0), total) if total else "-",
            ac.share(sum(v for v in values if v > 10.0), total) if total else "-", f"{longer:,}"]


def spacing_class(a: float | None, b: float | None) -> str:
    if a is None or b is None:
        return "not told"
    return "both within 2 s" if max(a, b) <= 2.0 else "both within 10 s" if max(a, b) <= 10.0 else "one over 10 s"


def spacing_table(rows: list[dict], candidates: list[dict], sampled_every: int) -> str:
    out = []
    for by, column in (("age", "_report_age_s"), ("gap", "_gap_s")):
        alerts = Counter(spacing_class(number(r["a" + column]), number(r["b" + column])) for r in rows)
        for cell in candidates:
            if cell["by"] != by or not cell["rate_unknown"]:
                continue
            seconds = int(cell["pair_seconds_sampled"]) * sampled_every
            unknown = int(cell["rate_unknown"]) * sampled_every
            n = alerts[cell["class"]]
            out.append([{"age": "age of the newest report", "gap": "last gap between reports"}[by], cell["class"],
                        f"{seconds:,}", ac.share(unknown, seconds), f"{n:,}",
                        f"{1000.0 * n / seconds:.2f}" if seconds else "-",
                        f"{1000.0 * n / unknown:.2f}" if unknown else "-"])
    return ac.table(["by", "pair", "candidate pair-seconds", "with a rate unknown", "alerts of this cause",
                     "per 1,000", "per 1,000 with a rate unknown"], out)


def deviation_tables(rows: list[dict]) -> str:
    """The tracker's deviation by each split on its own, and by age, rate and steps together."""
    text = []
    splits = (("age",), ("steps",), ("rate",), ("first_minute",), ("rate", "age"), ("rate", "steps", "age"))
    words = {"rate": {"0": "no rate", "1": "with a rate"}, "first_minute": {"0": "later", "1": "first minute"}}
    for split in splits:
        cells: dict[tuple, Counter] = defaultdict(Counter)
        for row in rows:
            key = tuple(words.get(k, {}).get(row[k], row[k]) for k in split)
            cells[key][row["deviation"]] += int(row["aircraft_seconds"])
        order = sorted(cells, key=lambda k: tuple(AGES.index(p) if name == "age" else p for name, p in zip(split, k)))
        body = [[" / ".join(key), f"{sum(cells[key].values()):,}"]
                + [ac.share(cells[key][d], sum(cells[key].values())) for d in ("5 to 20 ft/s", "over 20 ft/s")]
                + [ac.share(sum(cells[key].values()) - cells[key]["up to 5 ft/s"], sum(cells[key].values()))]
                for key in order]
        text.append(ac.table([", ".join(split).replace("_", " "), "aircraft-seconds sampled", "5 to 20 ft/s",
                              "over 20 ft/s", "over 5 ft/s"], body))
    return "\n\n".join(text)


def codes_table(rows: list[dict], both_1200: set[tuple]) -> tuple[str, int]:
    """What the session held for the alerts whose reports put both aircraft on code 1200."""
    held = Counter()
    failures = 0
    for row in rows:
        if (row["a"], row["b"], int(row["start_s"])) not in both_1200:
            continue
        words = []
        for prefix in ("a", "b"):
            code, age = row[prefix + "_code"], number(row[prefix + "_code_age_s"])
            words.append("no code" if not code else "another code" if code != "1200"
                         else "1200, in time" if row[prefix + "_untracked"] == "1" else f"1200, {'too old' if age > 36 else 'not usable'}")
        failures += words == ["1200, in time"] * 2
        held[" and ".join(sorted(words))] += 1
    return ac.table(["the session held at the alert's first second", "alerts"],
                    [[name, f"{n:,}"] for name, n in held.most_common()]), failures


def report_alternatives(alerts: list[dict], total: int, cause: set[tuple], kept: list[dict], others: dict) -> None:
    results = [(rule, losses(alerts, seconds, others)) for rule, seconds in zip(RULES, kept)]
    print("\n## 5. What each alternative loses\n")
    for rule, got in results[1:]:
        said = []
        for i, (name, _, _) in enumerate(VOLUMES):
            hit = [g for g in got if g["unwarned"][i]]
            apart = [g for g in hit if g["alert"]["group"] not in NOT_APART]
            said.append(f"{len(hit):,} inside {name} ({len(apart):,} without one aircraft on two tracks, one on the "
                        "ground and formation)")
        lost = any(any(g["unwarned"]) for g in got)
        print(f"- {rule.name}: " + ("LOSES real losses of separation, no alert before the pair came inside or none at all: "
                                    + "; ".join(said) if lost else
                                    "loses none: every pair that came inside any of the volumes still had an alert") + ".")
    print("\nPairs that came inside on the reports after the alert's first second:\n")
    rows = []
    for rule, got in results:
        for i, (name, _, _) in enumerate(VOLUMES):
            of = sum(a["entries"][i].at is not None and not a["entries"][i].inside_first for a in alerts)
            hit = [g for g in got if g["lost"][i]]
            seconds = [g["lost"][i] for g in hit]
            inside = [g for g in got if g["alert"]["entries"][i].inside_first]
            rows.append([rule.name, name, f"{of:,}", f"{sum(g['removed'] for g in hit):,}",
                         f"{sum(not g['removed'] for g in hit):,}", f"{sum(g['unwarned'][i] for g in hit):,}",
                         ac.med(seconds), ac.fmt(max(seconds, default=None)),
                         f"{sum(g['removed'] for g in inside):,} / {sum(not g['removed'] for g in inside):,}"])
    print(ac.table(["rule", "volume", "alerts whose pair came inside", "of them removed", "of them later",
                    "no warning at all before it", "warning lost s (median)", "worst s",
                    "already inside at the first second: removed / later"], rows))
    print("\nThe removed and later ones that came inside 1,300 m / 300 ft, by group:\n")
    names = [r.name.split(".")[0] for r, _ in results[1:]]
    rows = []
    for group in ac.GROUPS:
        counts = [sum(1 for g in got if g["lost"][0] and g["alert"]["group"] == group) for _, got in results[1:]]
        if any(counts):
            rows.append([group] + [f"{n:,}" for n in counts])
    print(ac.table(["group"] + names, rows))
    print("\n## 5. What each alternative removes\n")
    rows = []
    for rule, got in results:
        removed = [g for g in got if g["removed"]]
        later = [g["delay"] for g in got if not g["removed"]]
        of_cause = sum(g["alert"]["key"] in cause for g in removed)
        rows.append([rule.name, f"{len(removed):,}", ac.share(len(removed), total), f"{of_cause:,}",
                     ac.share(of_cause, len(cause)), f"{len(later):,}", ac.med(later)])
    print(ac.table(["rule", "alerts removed", "of all alerts", "removed of this cause", "of this cause",
                    "alerts later", "later by s (median)"], rows))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dir", type=Path)
    parser.add_argument("--vmin", type=float, default=ac.MIN_V_FT, help="the run's vertical minimum, ft")
    args = parser.parse_args(argv)
    ca = ac.read_table(args.dir / "ca.csv")
    firsts = ac.read_table(args.dir / "rate_first.csv")
    tracks, touches = ac.read_reports(args.dir / "reports.csv", None)
    airports = ac.Airports(touches)
    judged = {(r["a"], r["b"], int(r["start_s"])): ac.judge(r, tracks, airports, args.vmin) for r in ca}
    cause = {key for key, alert in judged.items() if alert["cause"] == ac.CAUSES[1]}
    cause_rows = [r for r in firsts if (r["a"], r["b"], int(r["start_s"])) in cause]
    print(f"alerts: {len(judged):,}; a vertical rate unknown at the first second: "
          f"{sum(r['rate_unknown'] == '1' for r in firsts):,}; of this cause (altitudes apart, a rate unknown): {len(cause):,}")

    unknown_rows = [r for r in firsts if r["rate_unknown"] == "1"]
    for name, rows in (("all alerts with a rate unknown", unknown_rows), ("alerts of this cause", cause_rows)):
        sides = first_sides(rows)
        print(f"\n## 1. Aircraft of unknown rate at the first second, {name}\n")
        print(range_table(sides))
        outcomes = Counter(s["outcome"] for s in sides)
        print("\n" + ac.table(["outcome of the reported rate", "aircraft", "share"],
                              [[f"{i} {OUTCOMES[int(i)]}", f"{n:,}", ac.share(n, len(sides))]
                               for i, n in sorted(outcomes.items()) if i]))

    named = {r[p] for r in cause_rows for p in ("a", "b")}
    unknown = {s["address"] for s in first_sides(cause_rows)}
    print("\n## 2. Gaps between the reports of one aircraft in the air\n")
    print(ac.table(["aircraft", "gaps", "median s", "p95 s", "time in gaps up to 2 s", "time in gaps over 10 s", "gaps over 60 s left out"],
                   [gap_row("every aircraft", gaps(tracks)), gap_row("in an alert of this cause", gaps(tracks, named)),
                    gap_row("the one of unknown rate in it", gaps(tracks, unknown))]))

    print("\n## 3. Alerts of this cause by the spacing of the reports\n")
    print(spacing_table(cause_rows, ac.read_table(args.dir / "rate_candidates.csv"), 10))
    print("\n## 4. The tracker's deviation, aircraft in the air\n")
    print(deviation_tables(ac.read_table(args.dir / "rate_deviation.csv")))

    both = {key for key, alert in judged.items() if alert.get("vfr") == 2}
    text, failures = codes_table(firsts, both)
    print(f"\n## 6. Alerts whose reports put both aircraft on code 1200: {len(both):,}\n")
    print(text)
    print(f"\nBoth held 1200 in time, and an alert all the same: {failures:,}")
    ten = set(random.Random(1200).sample(sorted(both), min(10, len(both))))
    print(f"\nTen of them taken at random:\n\n{codes_table(firsts, ten)[0]}")

    agreed, present, kept = reproduce(args.dir / "rate_pairs.csv")
    print("\n## 5. The engine's own answer, worked out again\n")
    print(ac.table(["rows", "count", "the same"],
                   [[name, f"{agreed[k][1]:,}", ac.share(*agreed[k])] for k, name in
                    ((True, "in conflict"), (False, "shown, not in conflict"), ("declined", "candidates with no alert (sampled)"))]))
    if not enough(agreed):
        print("\nUnder 99 %: nothing is said of the alternatives.")
        return 1
    alerts, others = [], defaultdict(list)
    starts = {(r["a"], r["b"], int(r["start_s"])) for r in unknown_rows}
    for key, alert in judged.items():
        if key in starts and present.get(key):
            ta, tb = tracks.get(key[0]), tracks.get(key[1])
            last = alert["runs"][-1][1] + HOLD_S
            alerts.append({"key": key, "first": present[key][0], "group": alert["group"],
                           "entries": entries(ta, tb, present[key][0], last)})
        else:
            others[key[:2]].append(alert["t0"])
    report_alternatives(alerts, len(judged), cause, kept, others)
    return 0


if __name__ == "__main__":
    sys.exit(main())
