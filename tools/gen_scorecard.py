#!/usr/bin/env python3
"""The best-in-class scorecard: docs/scorecard/SCORECARD.md from the bars and the evidence we have.

Reads docs/scorecard/bars.toml (one entry per metric: the floor, the legacy and the best published
bar, each with its source and basis, or `unknown` with why and the next step) and
docs/scorecard/evidence.toml (which existing tool output gives our value for which metric, with its
data window and code version). The evidence files are text summaries the tools and CI already
produce; nothing is measured here. Standard library only.

Verdicts, for a metric with our value:
  unknown  no numeric floor, so there is nothing to compare with (the reason is given)
  below    worse than the numeric floor
  beats    floor, legacy and best published are all numeric and ours is strictly better than all three
  meets    no worse than the numeric floor, and not a beat
A metric with no evidence says so, with the next step. `unknown` bars are listed with their reason.

Usage:
  gen_scorecard.py                     write docs/scorecard/SCORECARD.md
  gen_scorecard.py --check             validate the bars and evidence, and fail if SCORECARD.md is stale
  gen_scorecard.py --evidence ID=PATH  read the evidence of metric ID from PATH instead (a CI artifact)
"""
import argparse
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BARS = Path("docs/scorecard/bars.toml")
EVIDENCE = Path("docs/scorecard/evidence.toml")
OUT = Path("docs/scorecard/SCORECARD.md")
BENCHMARKS = Path("docs/BENCHMARKS.md")
BAR_NAMES = (("floor", "Floor"), ("legacy", "Legacy"), ("best", "Best published"))
BASIS_KINDS = ("common-time", "per-report", "standard-limit", "published-study", "design-target")
GRADES = ("P", "S", "U")
SOURCE_KEYS = ("document", "section", "page", "grade", "read_in")


class ScorecardError(ValueError):
    pass


# ---- evidence extractors: text of one tool output -> (value, unit) ----------------------------


def nth(pattern, text, occurrence, what, flags=0):
    found = list(re.finditer(pattern, text, flags))
    if not found:
        raise ScorecardError(f"no {what} in the evidence")
    if occurrence > len(found):
        raise ScorecardError(f"{what}: occurrence {occurrence} asked, {len(found)} in the evidence")
    return found[occurrence - 1]


class NotMeasured(ScorecardError):
    """The evidence is a card that says the metric was not measured."""


def card_section(text, section):
    """The text of the scorecard titled `scorecard <section>` up to the next card, or all of `text`."""
    if not section:
        return text
    start = re.search(r"^scorecard " + re.escape(section) + r"$", text, re.M)
    if not start:
        raise ScorecardError(f"no card titled {section!r} in the evidence")
    end = re.search(r"^(scorecard |120 sites )", text[start.end():], re.M)
    return text[start.start(): start.end() + end.start()] if end else text[start.start():]


def esassp_line(text, label, occurrence):
    """The ESASSP line (and the line after it) that starts with `label`; not measured is its own error."""
    lines = text.splitlines()
    found = [i for i, line in enumerate(lines) if line.strip().startswith(label)]
    if not found:
        raise ScorecardError(f"no line {label!r} in the evidence")
    if occurrence > len(found):
        raise ScorecardError(f"{label}: occurrence {occurrence} asked, {len(found)} in the evidence")
    i = found[occurrence - 1]
    line = lines[i]
    if "not measured" in line or "none observed" in line:
        raise NotMeasured(line.strip())
    return line + "\n" + (lines[i + 1] if i + 1 < len(lines) else "")


# name -> (label of the card line, regex over that line and the next, unit). Each reads one number
# of the ESASSP block that crates/oa-track-score/src/core/esassp.rs and esassp_data.rs render.
CARD_PATTERNS = {
    "esassp_rms_max": ("position RMS per flight (R4)", r"max ([\d.]+) m", "m"),
    "esassp_long_gaps": ("long gaps (R3)", r"= ([\d.]+)% \(limit", "%"),
    "esassp_false_near_9nm": ("falsely confirmed tracks (R20)", r"within 9 NM \(([\d.]+)/h", "per hour"),
    "esassp_pu_lowest_3nm": ("probability of update per flight (R2) at 3 NM", r"lowest ([\d.]+)%", "%"),
    "esassp_id_wrong": ("incorrect identity", r"= ([\d.]+)% \(limit", "%"),
    "esassp_id_delay_max": ("identity change delay (R13)", r" max ([\d.]+) s", "s"),
    "esassp_corr_3nm": ("correlated errors (R5) at 555 m", r"= ([\d.]+)% \(limit", "% (over 555 m)"),
    "esassp_prox_rms_3nm": ("relative time of applicability (R6) at 3 NM", r"RMS ([\d.]+) s", "s RMS"),
    "esassp_alt_puc_3nm": ("probability of update of pressure altitude with correct value (R7) at 3 NM", r"global ([\d.]+)%", "%"),
    "esassp_id_puc_lowest_3nm": ("probability of update of aircraft identity with correct value (R14) at 3 NM", r"lowest flight ([\d.]+)%", "%"),
    "esassp_alt_wrong": ("incorrect pressure altitude (R10)", r"= ([\d.]+)% \(limit", "%"),
    "esassp_alt_stable": ("pressure altitude error (R11), stable", r"within 200 ft ([\d.]+)%", "%"),
    "esassp_alt_climb": ("pressure altitude error (R11), climbing or descending", r"within 300 ft ([\d.]+)%", "%"),
    "esassp_rate_stable": ("rate of climb/descent error (R16), stable", r"RMS ([\d.]+) ft/min", "ft/min"),
    "esassp_rate_climb": ("rate of climb/descent error (R16), climbing or descending", r"RMS ([\d.]+) ft/min", "ft/min"),
    "esassp_speed_straight": ("track speed error (R17), straight", r"RMS ([\d.]+) m/s", "m/s"),
    "esassp_speed_turn": ("track speed error (R17), turn", r"RMS ([\d.]+) m/s", "m/s"),
    "esassp_angle_straight": ("track angle error (R18), straight", r"RMS ([\d.]+) degrees", "degrees"),
    "esassp_angle_turn": ("track angle error (R18), turn", r"RMS ([\d.]+) degrees", "degrees"),
}


def card_extractor(name):
    label, pattern, unit = CARD_PATTERNS[name]

    def extract(text, occurrence):
        found = esassp_line(text, label, occurrence)
        m = re.search(pattern, found)
        if not m:
            raise ScorecardError(f"{name}: the line does not read as expected: {found.splitlines()[0].strip()}")
        return float(m.group(1)), unit

    extract.__doc__ = f"The number after `{label}` ({unit})."
    return extract


def esassp_pu_global_3nm(text, occurrence):
    """Share of portions updated over all flights (global R2, data age not applied), per cent, 3 NM."""
    found = esassp_line(text, "probability of update per flight (R2) at 3 NM", occurrence)
    m = re.search(r"portions updated (\d+) of (\d+)", found)
    if not m or int(m.group(2)) == 0:
        raise ScorecardError("R2 at 3 NM: no portions line in the evidence")
    return int(m.group(1)) / int(m.group(2)) * 100.0, "%"


def response_p95_worst(text, occurrence):
    """Worst 95th percentile of the screen time over the kinds of command, at the largest aircraft count."""
    reports = {}
    current = None
    for line in text.splitlines():
        head = re.fullmatch(r"response-(\d+)-\d+\.txt", line.strip())
        if head:
            current = int(head.group(1))
            reports[current] = []
            continue
        row = re.match(r"\s+([a-z-]+): screen p50 [\d.]+ p95 ([\d.]+) max [\d.]+ ms, copy p50 [\d.]+ ms, not seen (\d+)$", line)
        if row and current is not None:
            if int(row.group(3)) != 0:
                raise ScorecardError(f"response evidence: {row.group(1)} has commands not seen in the pixels")
            reports[current].append(float(row.group(2)))
    if not reports or not any(reports.values()):
        raise ScorecardError("no response report in the evidence")
    return max(reports[max(reports)]), "ms"


def real_hour_peak(text, occurrence):
    """Peak resident set of the real recorded hour, KiB."""
    m = nth(r"^real hour: peak resident (\d+) KiB, wall", text, occurrence, "peak resident line", re.M)
    return float(m.group(1)), "KiB"


def nuisance_share(text, occurrence):
    """Share of conflict alerts in the nuisance class (row w2-01, OA-REG-084), per cent."""
    m = nth(r"^nuisance\t\d+\t([\d.]+)%\t", text, occurrence, "nuisance class row", re.M)
    return float(m.group(1)), "%"


EXTRACTORS = {
    **{name: card_extractor(name) for name in CARD_PATTERNS},
    "esassp_pu_global_3nm": esassp_pu_global_3nm,
    "response_p95_worst": response_p95_worst,
    "real_hour_peak": real_hour_peak,
    "nuisance_share": nuisance_share,
}


# ---- loading and checking ---------------------------------------------------------------------


def load_toml(path):
    try:
        with open(path, "rb") as handle:
            return tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise ScorecardError(f"{path}: {error}") from error


def is_number(value):
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def known(bar):
    return "unknown" not in bar


def check_bar(mid, name, bar, errors):
    where = f"{mid}.{name}"
    if not isinstance(bar, dict):
        errors.append(f"{where}: not a table")
        return
    if "unknown" in bar:
        extra = set(bar) - {"unknown"}
        if extra:
            errors.append(f"{where}: unknown cannot sit beside {sorted(extra)}")
        unknown = bar["unknown"]
        for key in ("why", "next_step"):
            if not isinstance(unknown.get(key), str) or not unknown[key].strip():
                errors.append(f"{where}: unknown has no {key}")
        return
    value = bar.get("value")
    text = bar.get("text")
    if value is None and not (isinstance(text, str) and text.strip()):
        errors.append(f"{where}: neither value nor text")
    if value is not None and not is_number(value):
        errors.append(f"{where}: value is not a number")
    source = bar.get("source")
    if not isinstance(source, dict):
        errors.append(f"{where}: number without a source")
    else:
        for key in SOURCE_KEYS:
            if not isinstance(source.get(key), str) or not source[key].strip():
                errors.append(f"{where}: source has no {key}")
        if source.get("grade") not in GRADES:
            errors.append(f"{where}: source grade is not one of {GRADES}")
    basis = bar.get("basis")
    if not isinstance(basis, dict):
        errors.append(f"{where}: no basis")
    else:
        if basis.get("kind") not in BASIS_KINDS:
            errors.append(f"{where}: basis kind is not one of {BASIS_KINDS}")
        if not isinstance(basis.get("window"), str) or not basis["window"].strip():
            errors.append(f"{where}: basis has no data window")


def check_bars(bars):
    errors = []
    metrics = bars.get("metric")
    if not isinstance(metrics, list) or not metrics:
        return ["bars.toml has no [[metric]] entries"]
    seen = set()
    for index, metric in enumerate(metrics):
        mid = metric.get("id", f"#{index}")
        if mid in seen:
            errors.append(f"{mid}: duplicate id")
        seen.add(mid)
        for key in ("id", "name", "unit", "evidence_next_step"):
            if not isinstance(metric.get(key), str) or not metric[key].strip():
                errors.append(f"{mid}: no {key}")
        if metric.get("better") not in ("lower", "higher"):
            errors.append(f"{mid}: better is not lower or higher")
        if not isinstance(metric.get("benchmarks_rows"), list):
            errors.append(f"{mid}: benchmarks_rows is not a list")
        for name, _ in BAR_NAMES:
            if name not in metric:
                errors.append(f"{mid}.{name}: missing, it is a bar or unknown")
            else:
                check_bar(mid, name, metric[name], errors)
        limit = metric.get("own_limit")
        if limit is not None:
            for key in ("text", "source"):
                if not isinstance(limit.get(key), str) or not limit[key].strip():
                    errors.append(f"{mid}.own_limit: no {key}")
    return errors


def benchmark_rows(text):
    """First cell of each table row under the 3.x sections, without markup (the bars' tables)."""
    rows = []
    heading = 0
    active = False
    for line in text.splitlines():
        match = re.match(r"(#+) ", line)
        if match:
            heading = len(match.group(1))
            level3 = re.match(r"### 3\.\d ", line) is not None
            if heading <= 3:
                active = level3
            continue
        if heading == 0 or not line.startswith("|"):
            continue
        if heading != 3 or not active:
            continue
        cell = line.strip().strip("|").split("|")[0].strip()
        if not cell or set(cell) <= set("-: ") or cell.startswith(("Metric", "Indicator")):
            continue
        rows.append(cell.replace("*", "").replace("`", ""))
    return rows


def check_coverage(bars, benchmarks_text):
    errors = []
    rows = benchmark_rows(benchmarks_text)
    if not rows:
        return ["docs/BENCHMARKS.md: no metric rows found under its 3.x sections"]
    prefixes = [(m["id"], p) for m in bars.get("metric", []) for p in m.get("benchmarks_rows", [])]
    for row in rows:
        if not any(row.startswith(p) for _, p in prefixes):
            errors.append(f"docs/BENCHMARKS.md row has no scorecard metric: {row[:70]}")
    for mid, prefix in prefixes:
        if not any(row.startswith(prefix) for row in rows):
            errors.append(f"{mid}: benchmarks_rows entry matches no row of docs/BENCHMARKS.md: {prefix}")
    return errors


def load_evidence(root, manifest, bars, overrides):
    """{metric id: dict(value, unit, path, window, code_version, origin)} for metrics with evidence."""
    ids = {m["id"]: m for m in bars["metric"]}
    entries = manifest.get("evidence", [])
    found = {}
    for entry in entries:
        mid = entry.get("metric")
        for key in ("metric", "extractor", "path", "window", "code_version", "origin"):
            if not isinstance(entry.get(key), str) or not entry[key].strip():
                raise ScorecardError(f"evidence entry for {mid}: no {key}")
        if mid not in ids:
            raise ScorecardError(f"evidence names metric {mid}, which bars.toml does not have")
        if mid in found:
            raise ScorecardError(f"evidence names metric {mid} twice")
        if entry["extractor"] not in EXTRACTORS:
            raise ScorecardError(f"{mid}: unknown extractor {entry['extractor']}")
        found[mid] = entry
    for mid in overrides:
        if mid not in found:
            raise ScorecardError(f"--evidence {mid}: no evidence entry for it in evidence.toml to take the window and version from")
    result = {}
    for mid, entry in found.items():
        path = Path(overrides.get(mid, entry["path"]))
        shown = str(path)
        if not path.is_absolute():
            path = root / path
        try:
            text = path.read_text(encoding="utf-8")
        except OSError as error:
            raise ScorecardError(f"{mid}: cannot read evidence {shown}: {error}") from error
        fixed = dict(path=shown, window=entry["window"], code_version=entry["code_version"], origin=entry["origin"],
                     synthetic=entry.get("synthetic") is True)
        try:
            value, unit = EXTRACTORS[entry["extractor"]](card_section(text, entry.get("section")), int(entry.get("occurrence", 1)))
        except NotMeasured as line:
            result[mid] = dict(value=None, not_measured=str(line), unit=ids[mid]["unit"], **fixed)
            continue
        if unit != ids[mid]["unit"]:
            raise ScorecardError(f"{mid}: extractor gives {unit}, the metric is in {ids[mid]['unit']}")
        result[mid] = dict(value=value, unit=unit, **fixed)
    return result


# ---- verdicts and rendering -------------------------------------------------------------------


def better_than(better, ours, bar, strict):
    if better == "lower":
        return ours < bar if strict else ours <= bar
    return ours > bar if strict else ours >= bar


def verdict(metric, ours):
    """(verdict, reason or None)."""
    if ours is None:
        return "unknown", "no evidence yet"
    floor = metric["floor"]
    if not known(floor) or "value" not in floor:
        return "unknown", "no numeric floor to compare with"
    better = metric["better"]
    if not better_than(better, ours, floor["value"], False):
        return "below", None
    bars = [metric[n] for n, _ in BAR_NAMES]
    if all(known(b) and "value" in b for b in bars) and all(better_than(better, ours, b["value"], True) for b in bars):
        return "beats", None
    missing = [label.lower() for (n, label) in BAR_NAMES if not (known(metric[n]) and "value" in metric[n])]
    return "meets", ("no numeric " + ", ".join(missing)) if missing else None


def number(value):
    if value == int(value) and abs(value) >= 1:
        return f"{int(value):,}"
    if abs(value) >= 0.01:
        return f"{value:,.4f}".rstrip("0").rstrip(".")
    return f"{value:.3g}"


def cell(text):
    return str(text).replace("|", "/").replace("\n", " ")


def bar_cell(metric, name, unknowns):
    bar = metric[name]
    if not known(bar):
        unknowns.append((metric, name, bar["unknown"]))
        return f"unknown, see U{len(unknowns)}"
    if bar.get("text"):
        return bar["text"]
    return f"{number(bar['value'])} {metric['unit']}"


def render(bars, evidence):
    unknowns = []
    main, evid, sources = [], [], []
    for metric in bars["metric"]:
        mid = metric["id"]
        ev = evidence.get(mid)
        ours = ev["value"] if ev else None
        missed = ev["not_measured"] if ev and ev.get("value") is None else None
        cells = [bar_cell(metric, n, unknowns) for n, _ in BAR_NAMES]
        verdict_word, why = verdict(metric, ours)
        # Evidence from simulated scenes is named in the verdict itself, so no reader takes it for traffic.
        notes = (["synthetic"] if ev and ev.get("synthetic") and verdict_word != "unknown" else []) + ([why] if why else [])
        shown_verdict = verdict_word + (f" ({'; '.join(notes)})" if notes else "")
        if missed:
            ours_cell = "not measured by the card"
            shown_verdict = "unknown (the card did not measure it)"
        elif ev:
            ours_cell = f"{number(ev['value'])} {metric['unit']}"
        else:
            ours_cell = "no evidence yet"
        if ev and metric.get("note"):
            ours_cell += "; see the note under our evidence"
        if metric.get("own_limit"):
            ours_cell += f"; our own limit {metric['own_limit']['text']}"
        main.append(f"| {cell(metric['name'])} | {cell(metric['unit'])} | {cell(ours_cell)} | "
                    + " | ".join(cell(c) for c in cells) + f" | {cell(shown_verdict)} |")
        if missed:
            evid.append(f"| {cell(metric['name'])} | not measured | {cell(ev['window'])} | {cell(ev['code_version'])} | "
                        f"{cell(ev['path'])}; {cell(ev['origin'])}; the card says: {cell(missed)}. Next step: {cell(metric['evidence_next_step'])} |")
        elif ev:
            evid.append(f"| {cell(metric['name'])} | {cell(number(ev['value']) + ' ' + metric['unit'])} | {cell(ev['window'])} | "
                        f"{cell(ev['code_version'])} | {cell(ev['path'])}; {cell(ev['origin'])}"
                        + (f"; {cell(metric['note'])}" if metric.get("note") else "") + " |")
        else:
            evid.append(f"| {cell(metric['name'])} | no evidence yet | none | none | Next step: {cell(metric['evidence_next_step'])} |")
        for name, label in BAR_NAMES:
            bar = metric[name]
            if known(bar):
                s, b = bar["source"], bar["basis"]
                sources.append(f"| {cell(metric['name'])} | {label} | {cell(s['document'])} | {cell(s['section'])} | {cell(s['page'])} | "
                               f"{s['grade']} | {cell(b['kind'] + ', ' + b['window'])} | {cell(s['read_in'])} |")
    lines = [
        "# Best-in-class scorecard",
        "",
        "Generated by tools/gen_scorecard.py from docs/scorecard/bars.toml and docs/scorecard/evidence.toml. Do not edit by hand.",
        "The bars are read from docs/BENCHMARKS.md. Verdict rules are in tools/gen_scorecard.py.",
        "",
        "## Scorecard",
        "",
        "| Metric | Unit | Ours | Floor | Legacy | Best published | Verdict |",
        "|---|---|---|---|---|---|---|",
        *main,
        "",
        "## Our evidence",
        "",
        "| Metric | Value | Data window | Code version | Evidence |",
        "|---|---|---|---|---|",
        *evid,
        "",
        "## Unknown bars",
        "",
        "| Id | Metric | Bar | Why | Next step |",
        "|---|---|---|---|---|",
        *[f"| U{n} | {cell(m['name'])} | {dict(BAR_NAMES)[b]} | {cell(u['why'])} | {cell(u['next_step'])} |"
          for n, (m, b, u) in enumerate(unknowns, 1)],
        "",
        "## Bar sources",
        "",
        "| Metric | Bar | Document | Section | Page | Grade | Basis | Read in |",
        "|---|---|---|---|---|---|---|---|",
        *sources,
        "",
    ]
    return "\n".join(lines)


def build(root, overrides):
    bars = load_toml(root / BARS)
    errors = check_bars(bars)
    if errors:
        raise ScorecardError("bars.toml:\n  " + "\n  ".join(errors))
    try:
        benchmarks = (root / BENCHMARKS).read_text(encoding="utf-8")
    except OSError as error:
        raise ScorecardError(f"{BENCHMARKS}: {error}") from error
    errors = check_coverage(bars, benchmarks)
    if errors:
        raise ScorecardError("coverage:\n  " + "\n  ".join(errors))
    evidence = load_evidence(root, load_toml(root / EVIDENCE), bars, overrides)
    return render(bars, evidence)


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--root", type=Path, default=ROOT, help="repository root")
    parser.add_argument("--check", action="store_true", help="validate, and fail if SCORECARD.md is not the generated text")
    parser.add_argument("--evidence", action="append", default=[], metavar="ID=PATH", help="evidence file of one metric, instead of the one in evidence.toml")
    args = parser.parse_args(argv[1:])
    overrides = {}
    for item in args.evidence:
        mid, sep, path = item.partition("=")
        if not sep or not path:
            parser.error(f"--evidence {item}: expected ID=PATH")
        overrides[mid] = path
    if args.check and overrides:
        print("gen_scorecard: --check does not take --evidence", file=sys.stderr)
        return 2
    try:
        text = build(args.root, overrides)
    except ScorecardError as error:
        print(f"gen_scorecard: {error}", file=sys.stderr)
        return 1
    out = args.root / OUT
    if args.check:
        have = out.read_text(encoding="utf-8") if out.exists() else None
        if have != text:
            print(f"gen_scorecard: {OUT} is not what tools/gen_scorecard.py writes; run it and commit the result", file=sys.stderr)
            return 1
        print(f"scorecard ok: {text.count(chr(10))} lines")
        return 0
    out.write_text(text, encoding="utf-8")
    print(f"wrote {OUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
