"""Synthetic coverage for each VDD section and the clean-source gate."""
from __future__ import annotations

import contextlib
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import generate_vdd


DOC_PATH_RE = re.compile(
    r"(?<![A-Za-z0-9_-])((?:crates|tools|docs|validation|python|fuzz|demo|\.github)/"
    r"[A-Za-z0-9_./+-]+\.(?:rs|py|md|json|toml|yaml|yml|sh|c|h|csv|txt|lock|hex))(?![A-Za-z0-9_.-])"
)
DIRECT_DOC_PATH_RE = re.compile(
    r"(?<![A-Za-z0-9_-])(((?:\.\.?/)+[A-Za-z0-9_./+-]+|"
    r"(?:crates|tools|docs|validation|python|fuzz|demo|\.github)/[A-Za-z0-9_./+-]+)"
    r"\.(?:rs|py|md|json|toml|yaml|yml|sh|c|h|csv|txt|lock|hex))(?![A-Za-z0-9_.-])"
)
HISTORICAL_EVIDENCE_RE = re.compile(
    r"https://github\.com/AvilaLabs/OpenATCA-evidence/blob/[0-9a-f]{40}/"
)
HISTORICAL_MARKER_RE = re.compile(r"\bhistorical\b", re.IGNORECASE)
DOC_REFERENCE_FIELD_RE = re.compile(r"implementation|reader|writer|source|path|reference|test|script|command", re.I)
DOC_FILE_CAP = 512
DOC_FILE_BYTES = 2 * 1024 * 1024
DOC_TOTAL_BYTES = 16 * 1024 * 1024


def _doc_path_errors(root: Path, tracked_only: bool = False) -> list[str]:
    """Return missing live local pointers from bounded public doc inputs."""
    tracked = None
    if tracked_only:
        tracked = set(filter(None, generate_vdd._git_text(root, "ls-tree", "-r", "-z", "--name-only", "HEAD").split("\0")))
        names = [name for name in tracked if name == "REQUIREMENTS.md" or
                 ("acceptance" in Path(name).name.lower() and Path(name).suffix.lower() == ".md") or
                 (name.startswith("docs/") and Path(name).suffix.lower() in {".md", ".json"})]
        paths = [root / name for name in names]
    else:
        paths = [root / "REQUIREMENTS.md", *(p for p in (root / "docs").rglob("*")
                 if p.is_file() and p.suffix.lower() in {".md", ".json"})]
        paths.extend(path for path in root.rglob("*acceptance*.md") if path.is_file())
    paths = sorted(set(paths))
    if len(paths) > DOC_FILE_CAP:
        return [f"documentation inventory exceeds {DOC_FILE_CAP} files"]
    total, errors = 0, []

    def check(value: str, source: Path, markdown_link: bool = False) -> None:
        value = value.strip().strip("`<>")
        if not value or value.startswith(("https://", "http://", "mailto:", "#")):
            return
        value = value.split("#", 1)[0].split("::", 1)[0].rstrip(".,;:)")
        if not value or value.startswith(("https://", "http://")):
            return
        relative = markdown_link or value.startswith(("./", "../"))
        target = source.parent / value if relative else root / value
        try:
            relative_target = target.resolve().relative_to(root.resolve()).as_posix()
        except ValueError:
            relative_target = ""
        if ((relative_target not in tracked) if tracked is not None else not target.is_file()):
            errors.append(f"{source.relative_to(root)}: missing {value}")

    def visit_json(value, source: Path, reference: bool = False, implementation: bool = False,
                   historical_context: bool = False) -> None:
        if isinstance(value, dict):
            pinned = historical_context and any(HISTORICAL_EVIDENCE_RE.search(item)
                                                for item in value.values() if isinstance(item, str))
            for key, item in value.items():
                historical = "historical" in key.lower()
                strict = implementation or "implementation" in key.lower()
                pointer = reference or strict or bool(DOC_REFERENCE_FIELD_RE.search(key))
                if pinned and not strict and isinstance(item, str):
                    continue
                if isinstance(item, str):
                    if ((historical or HISTORICAL_MARKER_RE.search(item))
                            and HISTORICAL_EVIDENCE_RE.search(item) and not strict):
                        continue
                    pattern = DIRECT_DOC_PATH_RE if pointer or item.startswith(("./", "../")) else DOC_PATH_RE
                    for match in pattern.finditer(item):
                        check(match.group(1), source)
                else:
                    visit_json(item, source, pointer, strict, historical_context or historical)
        elif isinstance(value, list):
            for item in value:
                visit_json(item, source, reference, implementation, historical_context)
        elif isinstance(value, str):
            if ((HISTORICAL_MARKER_RE.search(value) or "historical" in value.lower())
                    and HISTORICAL_EVIDENCE_RE.search(value)):
                return
            for match in DOC_PATH_RE.finditer(value):
                check(match.group(1), source)

    for path in paths:
        size = path.stat().st_size
        if size > DOC_FILE_BYTES or total + size > DOC_TOTAL_BYTES:
            return [f"documentation inputs exceed byte limits at {path.relative_to(root)}"]
        text = generate_vdd._read(path, DOC_FILE_BYTES).decode("utf-8")
        total += size
        if path.suffix.lower() == ".json":
            visit_json(json.loads(text), path)
            continue
        for paragraph in re.split(r"\n\s*\n", text):
            if HISTORICAL_MARKER_RE.search(paragraph) and HISTORICAL_EVIDENCE_RE.search(paragraph):
                continue
            for line in paragraph.splitlines():
                links = re.findall(r"\]\(([^)]+)\)", line)
                for link in links:
                    check(link, path, markdown_link=True)
                line = re.sub(r"\]\([^)]+\)", "]", line)
                line = re.sub(r"https?://[^\s)]*", "", line)
                for match in DOC_PATH_RE.finditer(line):
                    check(match.group(1), path)
    return sorted(set(errors))


class VddFixture(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="openatca-vdd-test-")
        self.base = Path(self.temp.name)
        self.repo = self.base / "repo"
        self.repo.mkdir()
        self._write(
            "Cargo.toml",
            '[workspace]\nmembers = [\n    "crates/demo-core",\n    "tools/demo-cli",\n]\n'
            '[workspace.package]\nversion = "1.2.3"\n',
        )
        self._write("crates/demo-core/Cargo.toml", '[package]\nname = "demo-core"\nversion.workspace = true\n')
        self._write("tools/demo-cli/Cargo.toml", '[package]\nname = "demo-cli"\nversion = "9.8.7"\n')
        self._write("Cargo.lock", "version = 4\n")
        self._write("rust-toolchain.toml", '[toolchain]\nchannel = "1.89.0"\n')
        self._write("python/pyproject.toml", '[project]\nversion = "0.4.2"\n')
        self._write(
            "tools/oa-adapt/src/manifest.rs",
            "const LEGACY_MANIFEST_VERSION: u16 = 1;\n"
            "const ISSUED_MANIFEST_VERSION: u16 = 2;\n"
            "const CA_PRESET_MANIFEST_VERSION: u16 = 3;\n"
            "const PVER_CATALOG_MANIFEST_VERSION: u16 = 4;\n"
            "const PVER_NEXT_MANIFEST_VERSION: u16 = 5;\n",
        )
        self._write(
            "crates/oa-airspace/src/core/snapshot.rs",
            "pub const FORMAT_VERSION: u32 = 3;\npub const FORMAT_VERSION_NOTE: u32 = 4;\n",
        )
        self._write("REQUIREMENTS.md", "- **OA-GEN-001** smoke\n")
        self.hazard_bytes = b'{"schema":"test"}\n'
        self._write("docs/safety/hazard-log.json", self.hazard_bytes.decode("utf-8"))
        self._write("docs/safety/generated/pha.csv", "id\n")
        self._write("docs/safety/generated/osa.csv", "id\n")
        self._write("docs/safety/generated/ssar.csv", "id\n")
        self._write("docs/STATUS.md", "| check | state |\n|---|---|\n| tests | partial |\n")
        self._write("docs/CAPABILITIES.md", "| area | limit |\n|---|---|\n| route | partial coverage |\n")
        self._write("docs/UNKNOWNS.md", "| id | unknown |\n|---|---|\n| UK-1 | unresolved |\n")
        self.trace = self.base / "trace.txt"
        self.trace.write_text(
            "Requirements with tests (1):\n  OA-GEN-001\n\n"
            "Requirements WITHOUT tests (0):\n\n"
            "Traceability (every requirement linked, ids unique; no test or proof run): PASS\n",
            encoding="utf-8",
        )
        self.build = self.base / "release-bins"
        self.build.mkdir()
        binary = self.build / "oa-test"
        binary.write_bytes(b"binary fixture")
        binary.chmod(0o755)
        self.provenance = self.base / "toolchain-provenance.json"
        self.provenance.write_text(
            '{"toolchain":{"rustc_fields":{"release":"1.89.0"},'
            '"cargo_fields":{"release":"1.89.0"}},'
            '"host":{"kernel":{"machine":"x86_64"},'
            '"os_release":{"pretty_name":"Test Linux"}}}\n', encoding="utf-8"
        )
        (self.base / "sbom.spdx.json").write_text('{"spdxVersion":"SPDX-2.3"}\n', encoding="utf-8")
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)
        subprocess.run(["git", "-C", str(self.repo), "config", "user.email", "test@example.invalid"], check=True)
        subprocess.run(["git", "-C", str(self.repo), "config", "user.name", "VDD test"], check=True)
        subprocess.run(["git", "-C", str(self.repo), "add", "."], check=True)
        subprocess.run(["git", "-C", str(self.repo), "commit", "-qm", "initial baseline"], check=True)
        self.hazard_commit = subprocess.check_output(
            ["git", "-C", str(self.repo), "rev-parse", "HEAD"], text=True
        ).strip()
        subprocess.run(["git", "-C", str(self.repo), "tag", "v1.2.3"], check=True)
        self._write("change.txt", "updated\n")
        subprocess.run(["git", "-C", str(self.repo), "add", "."], check=True)
        subprocess.run(["git", "-C", str(self.repo), "commit", "-qm",
                        "OA-GEN-001: bounded VDD test relative/private/note"], check=True)
        subprocess.run(["git", "-C", str(self.repo), "tag", "-a", "-m", "fixture release", "v1.2.4"], check=True)

    def tearDown(self):
        self.temp.cleanup()

    def _write(self, rel, text):
        path = self.repo / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def render(self):
        return generate_vdd.generate(
            self.repo, self.base / "unused.md", mode="release", tag="v1.2.4",
            release_date="2026-11-26", previous_tag="v1.2.3",
            trace_file=self.trace, build_dir=self.build, provenance_file=self.provenance,
        ).decode("utf-8")

    def test_section_1_release_identity(self):
        text = self.render()
        self.assertIn("## 1. Release identity", text)
        self.assertIn("Version: `1.2.4`", text)
        self.assertIn("Release tag: `v1.2.4`", text)
        self.assertIn("Date: `2026-11-26`", text)

    def test_annotated_release_tag_uses_target_commit_date(self):
        tagged = generate_vdd._git_text(self.repo, "rev-parse", "v1.2.4^{commit}", cap=256)
        expected = generate_vdd._commit_utc_date(self.repo, tagged)
        _, date, _, _ = generate_vdd._tag_info(self.repo, "release", "v1.2.4", None)
        self.assertEqual(date, expected)

    def test_candidate_date_uses_commit_utc_date_not_runner_date(self):
        with patch.object(
            generate_vdd,
            "_git_text",
            side_effect=["a" * 40, "2026-11-27T00:30:00+02:00"],
        ):
            version, release_date, commit, tag = generate_vdd._tag_info(
                self.repo, "candidate", None, None
            )
        self.assertEqual((version, release_date, commit, tag),
                         ("unreleased candidate", "2026-11-26", "a" * 40, "none"))

    def test_release_date_rejects_invalid_calendar_day(self):
        with self.assertRaisesRegex(generate_vdd.VddError, "valid YYYY-MM-DD calendar date"):
            generate_vdd._tag_info(self.repo, "release", "v1.2.4", "2026-02-30")

    def test_section_2_item_versions(self):
        text = self.render()
        self.assertIn("## 2. Configuration items and versions", text)
        self.assertIn("Workspace software items (2 packages)", text)
        self.assertIn("demo-core — crates/demo-core/Cargo.toml, version 1.2.3", text)
        self.assertIn("Python package version: 0.4.2", text)
        self.assertIn("LEGACY_MANIFEST_VERSION=1, ISSUED_MANIFEST_VERSION=2, CA_PRESET_MANIFEST_VERSION=3, PVER_CATALOG_MANIFEST_VERSION=4, PVER_NEXT_MANIFEST_VERSION=5", text)

    def test_section_2_lists_each_package_and_all_format_versions(self):
        text = self.render()
        self.assertIn("demo-core — crates/demo-core/Cargo.toml, version 1.2.3", text)
        self.assertIn("demo-cli — tools/demo-cli/Cargo.toml, version 9.8.7", text)
        self.assertIn("PVER_CATALOG_MANIFEST_VERSION=4", text)
        self.assertIn("PVER_NEXT_MANIFEST_VERSION=5", text)
        self.assertIn("FORMAT_VERSION=3, FORMAT_VERSION_NOTE=4", text)
        self.assertIn("Facility-issued adaptation identity: unavailable", text)

    def test_workspace_version_inventory_limits_refuse(self):
        with patch.object(generate_vdd, "MAX_WORKSPACE_PACKAGES", 1):
            with self.assertRaisesRegex(generate_vdd.VddError, "member list is malformed or exceeds"):
                generate_vdd._versions(self.repo)
        with patch.object(generate_vdd, "MAX_PACKAGE_MANIFEST_BYTES", 8):
            with self.assertRaisesRegex(generate_vdd.VddError, "package manifest exceeds"):
                generate_vdd._versions(self.repo)
        with patch.object(generate_vdd, "MAX_TOTAL_PACKAGE_MANIFEST_BYTES", 1):
            with self.assertRaisesRegex(generate_vdd.VddError, "aggregate byte limit"):
                generate_vdd._versions(self.repo)

    def test_section_3_commit_change_requirements(self):
        text = self.render()
        self.assertIn("## 3. Changes since the prior baseline", text)
        self.assertIn("**OA-GEN-001**", text)
        self.assertIn("bounded VDD test", text)
        self.assertNotIn("private/note", text)

    def test_section_4_trace_summary_and_digest(self):
        text = self.render()
        self.assertIn("## 4. Requirements trace", text)
        self.assertIn("Traceability (every requirement linked", text)
        self.assertIn(hashlib.sha256(self.trace.read_bytes()).hexdigest(), text)

    def test_uncovered_trace_rows_are_named_as_open_requirements(self):
        self.trace.write_text(
            "Requirements with tests (0):\n\nRequirements WITHOUT tests (1):\n  OA-GEN-001\n\n"
            "Traceability (every requirement linked, ids unique; no test or proof run): FAIL\n",
            encoding="utf-8",
        )
        text = self.render()
        self.assertIn("Uncovered requirement IDs: OA-GEN-001", text)
        self.assertIn("Uncovered requirements: OA-GEN-001", text)

    def test_section_5_hazard_commit_and_generated_table_digests(self):
        text = self.render()
        heading = "## 5. Hazard record\n\n"
        section = text.split(heading, 1)[1].split("\n## ", 1)[0]
        expected_hazard_sha256 = hashlib.sha256(self.hazard_bytes).hexdigest()
        self.assertIn(f"- Hazard-log commit: `{self.hazard_commit}`", section)
        self.assertIn(f"- Hazard-log SHA-256: `{expected_hazard_sha256}`", section)
        for name in ("pha.csv", "osa.csv", "ssar.csv"):
            self.assertIn(f"`docs/safety/generated/{name}`", section)

    def test_section_6_only_public_limit_registers_are_used(self):
        text = self.render()
        self.assertIn("## 6. Known problems and limits", text)
        self.assertIn("UK-1", text)
        self.assertIn("partial, unmet, open or unknown state", text)
        self.assertNotIn("private acceptance", text)

    def test_section_7_build_environment_and_output_digest(self):
        text = self.render()
        self.assertIn("## 7. Build environment and output digests", text)
        self.assertIn("oa-test", text)
        self.assertIn(hashlib.sha256(b"binary fixture").hexdigest(), text)
        self.assertIn("Test Linux", text)
        self.assertIn("Cargo: `1.89.0`", text)
        self.assertIn("Python: `", text)
        self.assertIn(hashlib.sha256(self.provenance.read_bytes()).hexdigest(), text)
        self.assertIn(hashlib.sha256((self.base / "sbom.spdx.json").read_bytes()).hexdigest(), text)

    def test_malformed_duplicate_deep_and_nonfinite_provenance_refuse_before_output(self):
        valid = self.provenance.read_text(encoding="utf-8").rstrip()
        invalid_documents = {
            "malformed": "{",
            "duplicate-key": valid[:-1] + ',"unused":1,"unused":2}',
            "deep": "[" * 2048 + "0" + "]" * 2048,
            "nan": valid[:-1] + ',"unused":NaN}',
            "infinity": valid[:-1] + ',"unused":Infinity}',
            "overflow-float": valid[:-1] + ',"unused":1e999}',
        }
        for name, raw in invalid_documents.items():
            with self.subTest(name=name):
                self.provenance.write_text(raw, encoding="utf-8")
                output = self.base / f"refused-{name}" / "vdd.md"
                stderr = io.StringIO()
                with contextlib.redirect_stderr(stderr):
                    status = generate_vdd.main([
                        "--repo", str(self.repo), "--out", str(output),
                        "--mode", "release", "--tag", "v1.2.4",
                        "--release-date", "2026-11-26", "--previous-tag", "v1.2.3",
                        "--trace-file", str(self.trace), "--build-dir", str(self.build),
                        "--provenance-file", str(self.provenance),
                    ])
                self.assertEqual(status, 2)
                self.assertIn(
                    "VDD refused: toolchain provenance has an unsupported schema",
                    stderr.getvalue(),
                )
                self.assertNotIn("Traceback", stderr.getvalue())
                self.assertFalse(output.exists())
                self.assertFalse(output.parent.exists())

    def test_section_8_adaptation_compatibility(self):
        text = self.render()
        heading = "## 8. Installation and adaptation compatibility\n\n"
        section = text.split(heading, 1)[1]
        for statement in (
            "- Build from the release commit with the pinned toolchain and committed lockfile.",
            "- The release workflow records executable outputs; it does not install or activate software on processors.",
            "- Adaptation snapshot and manifest formats are listed in section 2; verify the target processor's accepted format before installation.",
            "- Facility-specific adaptation compatibility and approval must be checked against the issued package and its own recorded identity.",
        ):
            self.assertIn(statement, section)

    def test_dirty_source_refuses_before_render(self):
        (self.repo / "untracked.txt").write_text("dirty\n", encoding="utf-8")
        with self.assertRaisesRegex(generate_vdd.VddError, "dirty source tree"):
            self.render()

    def test_named_trace_and_history_work_caps_refuse(self):
        with patch.object(generate_vdd, "MAX_TRACE_BYTES", 8):
            with self.assertRaisesRegex(generate_vdd.VddError, "byte limit"):
                generate_vdd._trace_summary(self.trace)
        with patch.object(generate_vdd, "MAX_COMMITS", 0):
            with self.assertRaisesRegex(generate_vdd.VddError, "commit limit"):
                generate_vdd._changes(self.repo, "v1.2.3", "v1.2.4")
        with patch.object(generate_vdd, "MAX_RELEASE_TAGS", 0):
            with self.assertRaisesRegex(generate_vdd.VddError, "tag count"):
                generate_vdd._previous_tag(self.repo, "candidate", None)

    def test_explicit_previous_tag_must_be_older_and_distinct(self):
        with self.assertRaisesRegex(generate_vdd.VddError, "differ from the current"):
            generate_vdd._previous_tag(self.repo, "v1.2.4", "v1.2.4")
        with self.assertRaisesRegex(generate_vdd.VddError, "lower semantic version"):
            generate_vdd._previous_tag(self.repo, "v1.2.4", "v2.0.0")
        with self.assertRaises(generate_vdd.VddError):
            generate_vdd._previous_tag(self.repo, "v1.2.4", "v1.0.0")

    def test_public_status_and_build_caps_refuse(self):
        with patch.object(generate_vdd, "MAX_PUBLIC_LIMIT_ROWS", 0):
            with self.assertRaisesRegex(generate_vdd.VddError, "rows exceed"):
                generate_vdd._public_limits(self.repo)
        with patch.object(generate_vdd, "MAX_TEXT_SOURCE_BYTES", 4):
            with self.assertRaisesRegex(generate_vdd.VddError, "byte limit"):
                generate_vdd._public_limits(self.repo)
        with patch.object(generate_vdd, "MAX_BUILD_FILES", 0):
            with self.assertRaisesRegex(generate_vdd.VddError, "entries exceed"):
                generate_vdd._build_outputs(self.build)
        with patch.object(generate_vdd, "MAX_ONE_BUILD_FILE_BYTES", 4):
            with self.assertRaisesRegex(generate_vdd.VddError, "per-file limit"):
                generate_vdd._build_outputs(self.build)
        with patch.object(generate_vdd, "MAX_TOTAL_BUILD_BYTES", 4):
            with self.assertRaisesRegex(generate_vdd.VddError, "aggregate byte limit"):
                generate_vdd._build_outputs(self.build)

    def test_output_growth_is_refused_before_append(self):
        report = generate_vdd.BoundedText(4)
        report.append("1234")
        with self.assertRaisesRegex(generate_vdd.VddError, "rendered text exceeds"):
            report.append("5")

    def test_command_output_cap_refuses_before_accumulating_more(self):
        with self.assertRaisesRegex(generate_vdd.VddError, "command output exceeds"):
            generate_vdd._run(self.repo, [sys.executable, "-c", "print('0123456789')"], cap=4)

    def test_documentation_paths_are_live_or_explicitly_historical(self):
        self._write("tools/demo.py", "pass\n")
        spec = self._write(
            "docs/contracts/demo.json",
            '{"implementation":"HISTORICAL SOURCE ONLY ../../tools/missing.py",'
            '"reader_implementation":"../../tools/missing_reader.py",'
            '"writer":"../../tools/missing_writer.py::export",'
            '"register_clause":"Historical source: tools/retired.py",'
            '"extra_reference":"tools/demo.py tools/missing_extra.py",'
            '"implementation_source_commit":"0123456789abcdef0123456789abcdef01234567"}\n',
        )
        self.assertEqual(_doc_path_errors(self.repo), [
            "docs/contracts/demo.json: missing ../../tools/missing.py",
            "docs/contracts/demo.json: missing ../../tools/missing_reader.py",
            "docs/contracts/demo.json: missing ../../tools/missing_writer.py",
            "docs/contracts/demo.json: missing tools/missing_extra.py",
            "docs/contracts/demo.json: missing tools/retired.py",
        ])
        spec.write_text(
            '{"implementation":"../../tools/demo.py",'
            '"reader_implementation":"../../tools/demo.py",'
            '"writer":"../../tools/demo.py::export",'
            '"register_clause":"Historical source: tools/retired.py; '
            'https://github.com/AvilaLabs/OpenATCA-evidence/blob/'
            + "a" * 40 + '/source/manifest.json",'
            '"implementation_source_commit":"0123456789abcdef0123456789abcdef01234567"}\n',
            encoding="utf-8",
        )
        guide = self._write(
            "docs/guide.md",
            "Live implementation: `tools/missing.py`.\n\n"
            "Operator link: [details](VOICE_SWITCH.md).\n\n"
            "Historical source: former reader `tools/retired.py`.\n",
        )
        self._write("docs/VOICE_SWITCH.md", "fixture\n")
        self.assertEqual(_doc_path_errors(self.repo), [
            "docs/guide.md: missing tools/missing.py",
            "docs/guide.md: missing tools/retired.py",
        ])
        guide.write_text(
            "Live implementation: `tools/missing.py`.\n\n"
            "Operator link: [details](VOICE_SWITCH.md).\n\n"
            "Historical recipe: former reader `tools/retired.py`; "
            "https://github.com/AvilaLabs/OpenATCA-evidence/blob/"
            + "a" * 40 + "/source/manifest.json\n",
            encoding="utf-8",
        )
        self.assertEqual(_doc_path_errors(self.repo), ["docs/guide.md: missing tools/missing.py"])
        self._write("tools/missing.py", "pass\n")
        self._write("tools/sample.hex", "0011\n")
        guide.write_text("Fixture: `tools/sample.hex`.\n", encoding="utf-8")
        self.assertEqual(_doc_path_errors(self.repo), [])
        spec.write_text(json.dumps({"historical_source_refs": [
            {"file": "tools/retired.py", "source_manifest":
             "https://github.com/AvilaLabs/OpenATCA-evidence/blob/" + "a" * 40 + "/source/manifest.json"},
            {"file": "tools/unpinned.py"},
        ]}), encoding="utf-8")
        self.assertEqual(_doc_path_errors(self.repo), ["docs/contracts/demo.json: missing tools/unpinned.py"])
        spec.write_text("{}", encoding="utf-8")
        guide.write_text("Outside [file](../../outside.md).\n", encoding="utf-8")
        (self.base / "outside.md").write_text("not in HEAD\n", encoding="utf-8")
        tracked = "REQUIREMENTS.md\0docs/guide.md\0"
        with patch.object(generate_vdd, "_git_text", return_value=tracked):
            self.assertEqual(_doc_path_errors(self.repo, tracked_only=True), [
                "docs/guide.md: missing ../../outside.md",
            ])

    def test_current_public_documentation_has_no_missing_live_local_paths(self):
        repo = Path(__file__).resolve().parents[1]
        self.assertEqual(_doc_path_errors(repo, tracked_only=True), [])


if __name__ == "__main__":
    unittest.main()
