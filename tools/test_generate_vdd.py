"""Check tracked docs/source references and supported commands.
Historical paths need pinned manifest rows; caps: 512 files, 2 MiB/file, 16 MiB total."""
from __future__ import annotations

import contextlib
import functools
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import generate_vdd


DOC_ROOTS = ("crates/", "tools/", "docs/", "validation/", "python/", "fuzz/", "demo/", ".github/")
DOC_EXT = r"(?:rs|py|md|json|toml|yaml|yml|sh|c|h|csv|txt|lock|hex)"
DOC_PATH_RE = re.compile(r"(?<![\w./-])((?:" + "|".join(re.escape(x) for x in DOC_ROOTS) + r")[\w./+-]+\." + DOC_EXT + r")(?![\w.-])")
REFERENCE_PATH_RE = re.compile(r"(?<![\w./-])((?:\.\.?/)*[\w+-][\w./+-]*\." + DOC_EXT + r")(?![\w.-])")
LINK_RE = re.compile(r"\[([^\[\]\n]*)\]\(([^)\n]+)\)")
EVIDENCE_RE = re.compile(r"https://github\.com/AvilaLabs/OpenATCA-evidence/blob/[0-9a-fA-F]{40}/[^\s)#]+#L[1-9][0-9]*(?:-L?[1-9][0-9]*)?")
EVIDENCE_REVISION_RE = re.compile(r"https://github\.com/AvilaLabs/OpenATCA-evidence/(?:blob|tree)/([^/?#\s]*)(?:/|$)")
ACTIVE_MANIFESTS = {"4e95a3642771666f6bd4278108445830dbdbbffd": ("source/64c44e7/manifest.json", "source/0b93616/manifest.json")}
# S61-pending bindings are not fetched or trusted.
PENDING_MANIFESTS = {"bf3a459ecc4c53bfe3411c1d4b9763962ae0291b": (
    "source/b33323b/manifest.json", *(f"packages/source-packages/b33323b/{name}/manifest.json" for name in ("oa-ca-run", "oa-compass-export", "oa-perf-evaluator", "oa-replay-diff")))}
FENCE_RE = re.compile(r"^```([\w-]*)[^\n]*\n(.*?)^```[ \t]*$", re.M | re.S)
COMMAND_RE = re.compile(r"(?P<cargo>(?<![\w./-])cargo(?:\\\r?\n|[^\n`])*)|(?P<bare>^[ \t]*(?:\$[ \t]*)?[A-Za-z_./][\w./-]*)(?=[ \t\n]|$)", re.M)
DOC_FILE_CAP, DOC_FILE_BYTES, DOC_TOTAL_BYTES = 512, 2 * 1024 * 1024, 16 * 1024 * 1024

@functools.lru_cache(maxsize=8)
def _manifest_rows(root, pin, path):
    if pin not in ACTIVE_MANIFESTS or path not in ACTIVE_MANIFESTS[pin]:
        raise generate_vdd.VddError(f"unconfigured evidence manifest {pin}:{path}")
    if not root:
        raise generate_vdd.VddError(f"configured evidence manifest unavailable {pin}:{path}")
    try:
        text = generate_vdd._run(Path(root), ["git", "show", f"{pin}:{path}"], cap=DOC_FILE_BYTES).decode("utf-8")
        json.loads(text)
        rows = {n: json.loads("{" + line.strip().rstrip(",") + "}")["path"]
                for n, line in enumerate(text.splitlines(), 1)
                if line.strip().startswith('"path":')}
        if not rows or any(not isinstance(value, str) or not value for value in rows.values()):
            raise ValueError("manifest has no valid path rows")
        return rows
    except (generate_vdd.VddError, OSError, UnicodeError, ValueError, KeyError) as exc:
        raise generate_vdd.VddError(f"configured evidence manifest invalid {pin}:{path}") from exc

def _preflight_active_manifests(root):
    for pin, paths in ACTIVE_MANIFESTS.items():
        for path in paths: _manifest_rows(str(root), pin, path)

def _historical_link(match):
    paths = REFERENCE_PATH_RE.findall(match[1])
    if len(paths) != 1 or not re.search(r"\bhistorical\b", match[1], re.I) or not EVIDENCE_RE.fullmatch(match[2]): return False
    pin, path = match[2].split("/blob/", 1)[1].split("/", 1)
    path, anchor = path.rsplit("#", 1)
    pin = pin.lower()
    if pin not in ACTIVE_MANIFESTS or path not in ACTIVE_MANIFESTS[pin]: return False
    bounds = [int(n) for n in re.findall(r"\d+", anchor)]
    rows = _manifest_rows(os.environ.get("OPENATCA_EVIDENCE", ""), pin, path)
    return {value for line, value in rows.items() if bounds[0] <= line <= bounds[-1]} == {paths[0]}

def _doc_path_errors(root: Path, tracked_only: bool = False) -> list[str]:
    try:
        _preflight_active_manifests(os.environ.get("OPENATCA_EVIDENCE", ""))
    except generate_vdd.VddError as exc:
        return [str(exc)]
    tracked = None
    if tracked_only:
        tracked = set(filter(None, generate_vdd._git_text(root, "ls-tree", "-r", "-z", "--name-only", "HEAD").split("\0")))
        names = [n for n in tracked if n.endswith(".md") or (n.startswith("docs/") and n.endswith(".json"))]
        paths = [root / n for n in names]
    else:
        paths = [p for p in root.rglob("*") if p.is_file() and (p.suffix == ".md" or (p.suffix == ".json" and "docs" in p.relative_to(root).parts))]
    if len(paths) > DOC_FILE_CAP:
        return [f"documentation inventory exceeds {DOC_FILE_CAP} files"]
    errors, documents, total = [], [], 0

    def check(value, source, relative=False, reference=False):
        value = value.strip("`<>").split("#", 1)[0].split("::", 1)[0].rstrip(".,;:)")
        if not value or value.startswith(("https:", "http:", "mailto:", "#")):
            return
        if reference and not value.startswith(DOC_ROOTS):
            relative = value not in tracked if tracked is not None else not (root / value).is_file()
        target = source.parent / value if relative or value.startswith(("./", "../")) else root / value
        try:
            name = target.resolve().relative_to(root.resolve()).as_posix()
        except ValueError:
            name = ""
        if (name not in tracked) if tracked is not None else (not name or not target.is_file()):
            errors.append(f"{source.relative_to(root)}: missing {value}")

    def scan(text, source, reference=False):
        for match in EVIDENCE_REVISION_RE.finditer(text):
            pin = match.group(1).lower()
            if not re.fullmatch(r"[0-9a-fA-F]{40}", pin):
                errors.append(f"{source.relative_to(root)}: malformed evidence revision {pin or '<empty>'}")
            elif pin.lower() not in ACTIVE_MANIFESTS:
                status = "pending, not active" if pin.lower() in PENDING_MANIFESTS else "unapproved"
                errors.append(f"{source.relative_to(root)}: {status} evidence pin {pin}")
        def link(match):
            label, target = match.groups()
            if _historical_link(match):
                return ""
            check(target, source, True)
            return label
        text = re.sub(r"https?://[^\s)]*", "", LINK_RE.sub(link, text))
        for span in re.findall(r"`([^`\n]+)`", text) if source.name == "README.md" and (source.parent / "Cargo.toml").is_file() else ():
            for value in REFERENCE_PATH_RE.findall(span):
                if value.startswith(("src/", "tests/", "examples/", "benches/", "./", "../")): check(value, source, reference=True)
        for value in (REFERENCE_PATH_RE if reference else DOC_PATH_RE).findall(text):
            check(value, source, reference=reference)

    def visit(value, source, reference=False):
        if isinstance(value, dict):
            for key, item in value.items(): visit(item, source, reference or bool(re.search(r"implementation|reader|writer|source|path|reference|test|script|command", key, re.I)))
        elif isinstance(value, list):
            for item in value: visit(item, source, reference)
        elif isinstance(value, str):
            relative = reference or value.startswith(("./", "../")) or ("/" in value and value.endswith((".py", ".rs", ".sh", ".json", ".md")))
            scan(value, source, relative)

    for path in sorted(set(paths)):
        size = path.stat().st_size
        if size > DOC_FILE_BYTES or total + size > DOC_TOTAL_BYTES:
            return [f"documentation inputs exceed byte limits at {path.relative_to(root)}"]
        text = generate_vdd._read(path, DOC_FILE_BYTES).decode("utf-8")
        total += size
        documents.append((path, text))
        if path.suffix == ".json":
            visit(json.loads(text), path)
        else:
            scan(text, path)
    return sorted(set(errors + _documented_command_errors(root, documents, tracked)))

def _documented_command_errors(root, documents, tracked=None):
    commands = []
    for source, text in documents:
        text = LINK_RE.sub(lambda match: "" if _historical_link(match) else match[0], text)
        commands.extend((source, "cargo", m.group("cargo")) for m in COMMAND_RE.finditer(text) if m.group("cargo"))
        for fence in FENCE_RE.finditer(text):
            if fence[1] in {"", "bash", "sh", "shell"}:
                commands.extend((source, fence[1], m.group("bare").strip().lstrip("$ ")) for m in COMMAND_RE.finditer(fence[2].replace("\\\n", " ")) if m.group("bare"))
    if not commands:
        return []
    targets, defaults, manifests, versions = {}, {}, {}, {}
    def register(raw):
        names = set()
        for package in json.loads(raw)["packages"]:
            name = package["name"]
            names.add(name)
            targets[name] = {"bin": set(), "example": set()}
            defaults[name] = package.get("default_run")
            versions[name] = package.get("version")
            manifests[Path(package.get("manifest_path", root / "__unknown__")).resolve()] = name
            for target in package["targets"]:
                relative = Path(target["src_path"]).resolve().relative_to(root.resolve()).as_posix()
                if tracked is None or relative in tracked:
                    for kind in {"bin", "example"}.intersection(target["kind"]):
                        targets[name][kind].add(target["name"])
        return names
    register(generate_vdd._run(root, ["cargo", "+1.89.0", "metadata", "--no-deps", "--locked", "--offline", "--format-version", "1"], cap=generate_vdd.MAX_COMMAND_BYTES))
    binaries = set().union(*(value["bin"] for value in targets.values()))
    builtins = {"cd", "echo", "eval", "exit", "export", "read", "set", "shift", "source", "test", "trap", "true", "false", "unset", "wait"}
    errors = []
    for source, kind, command in commands:
        if kind != "cargo":
            workspace = command in targets or command in binaries or command.startswith(("oa-", "regional-", "openatca-"))
            if (workspace or (kind and command not in builtins and not shutil.which(command))) and command not in binaries:
                errors.append(f"{source.relative_to(root)}: missing runnable command {command}")
            continue
        try:
            tokens, options = shlex.split(command.replace("\\\n", " "), comments=True)[1:], {}
        except ValueError:
            errors.append(f"{source.relative_to(root)}: malformed cargo command")
            continue
        prefix = iter(tokens)
        subcommand = ""
        for token in prefix:
            if token in {"--config", "--color"}:
                next(prefix, None)
            elif not token.startswith(("-", "+")):
                subcommand = token
                break
        if subcommand != "run":
            continue
        args = list(prefix)
        malformed = False
        for i, token in enumerate(args):
            if token == "--":
                break
            flag, equal, value = token.partition("=")
            if flag in {"-p", "--package", "--bin", "--example", "--manifest-path"}:
                value = value if equal else (args[i+1] if i+1 < len(args) and not args[i+1].startswith("-") else "")
                if not value:
                    errors.append(f"{source.relative_to(root)}: missing cargo selector value {flag}")
                    malformed = True
                elif flag in options:
                    errors.append(f"{source.relative_to(root)}: duplicate cargo selector {flag}")
                    malformed = True
                else:
                    options[flag] = value
            elif token.startswith("-p"):
                value = token[2:]
                if not value:
                    errors.append(f"{source.relative_to(root)}: missing cargo selector value -p")
                    malformed = True
                elif "-p" in options:
                    errors.append(f"{source.relative_to(root)}: duplicate cargo selector -p")
                    malformed = True
                else:
                    options["-p"] = value
        if "-p" in options and "--package" in options:
            errors.append(f"{source.relative_to(root)}: conflicting cargo package selectors")
            malformed = True
        if "--bin" in options and "--example" in options:
            errors.append(f"{source.relative_to(root)}: conflicting cargo target selectors")
            malformed = True
        if malformed:
            continue
        package_spec = options.get("-p", options.get("--package", ""))
        package, has_version, explicit_version = package_spec.partition("@")
        if not package and "--manifest-path" not in options: continue
        manifest_members = None
        manifest = None
        if "--manifest-path" in options:
            manifest = (root / options["--manifest-path"]).resolve()
            valid_manifest = (manifest.is_file() and manifest.is_relative_to(root.resolve())
                              and (tracked is None or manifest.relative_to(root.resolve()).as_posix() in tracked))
            if not valid_manifest:
                errors.append(f"{source.relative_to(root)}: missing cargo manifest {options['--manifest-path']}")
                continue
            if manifest in manifests:
                manifest_members = {manifests[manifest]}
            else:
                try:
                    manifest_members = register(generate_vdd._run(
                        root, ["cargo", "+1.89.0", "metadata", "--manifest-path", str(manifest),
                               "--no-deps", "--locked", "--offline", "--format-version", "1"],
                        cap=generate_vdd.MAX_COMMAND_BYTES,
                    ))
                except (generate_vdd.VddError, ValueError, KeyError):
                    errors.append(f"{source.relative_to(root)}: cannot resolve cargo manifest {options['--manifest-path']}")
                    continue
            if package and package not in manifest_members:
                errors.append(f"{source.relative_to(root)}: package {package} is not in manifest {options['--manifest-path']}")
                continue
            if not package:
                package = manifests.get(manifest, "")
                if not package and len(manifest_members) == 1:
                    package = next(iter(manifest_members))
                if not package:
                    errors.append(f"{source.relative_to(root)}: cargo manifest requires a package selector {options['--manifest-path']}")
                    continue
        if has_version and versions.get(package) != explicit_version:
            errors.append(f"{source.relative_to(root)}: wrong cargo package version {package}@{explicit_version}")
            continue
        selected = options.get("--bin", options.get("--example"))
        family = "example" if "--example" in options else "bin"
        valid = package in targets and (selected in targets[package][family] if selected else (defaults[package] in targets[package]["bin"] or len(targets[package]["bin"]) == 1))
        if not valid:
            errors.append(f"{source.relative_to(root)}: missing runnable cargo target {package} {selected or ''}".rstrip())
    return errors

class VddFixture(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="openatca-vdd-test-")
        self.base = Path(self.temp.name)
        self.repo = self.base / "repo"
        self.repo.mkdir()
        self._write(
            "Cargo.toml",
            '[workspace]\nmembers = [\n    "crates/demo-core",\n    "crates/oa-encounter",\n    "tools/demo-cli",\n]\n'
            '[workspace.package]\nversion = "1.2.3"\n',
        )
        self._write("crates/demo-core/Cargo.toml", '[package]\nname = "demo-core"\nversion.workspace = true\n')
        self._write("crates/oa-encounter/Cargo.toml", '[package]\nname = "oa-encounter"\nversion.workspace = true\n')
        self._write("tools/demo-cli/Cargo.toml", '[package]\nname = "demo-cli"\nversion = "9.8.7"\n')
        self._write("crates/demo-core/src/lib.rs", "pub fn demo() {}\n")
        self._write("crates/oa-encounter/src/lib.rs", "pub fn retained_library() {}\n")
        self._write("tools/demo-cli/src/main.rs", "fn main() {}\n")
        self._write("tools/demo-cli/examples/show.rs", "fn main() {}\n")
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
        self._write("docs/commands.md", "\n")
        self._write("tools/demo-cli/README.md", "\n")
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
            side_effect=["4e95a3642771666f6bd4278108445830dbdbbffd", "2026-11-27T00:30:00+02:00"],
        ):
            version, release_date, commit, tag = generate_vdd._tag_info(
                self.repo, "candidate", None, None
            )
        self.assertEqual((version, release_date, commit, tag),
                         ("unreleased candidate", "2026-11-26", "4e95a3642771666f6bd4278108445830dbdbbffd", "none"))

    def test_release_date_rejects_invalid_calendar_day(self):
        with self.assertRaisesRegex(generate_vdd.VddError, "valid YYYY-MM-DD calendar date"):
            generate_vdd._tag_info(self.repo, "release", "v1.2.4", "2026-02-30")

    def test_section_2_item_versions(self):
        text = self.render()
        self.assertIn("## 2. Configuration items and versions", text)
        self.assertIn("Workspace software items (3 packages)", text)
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

    def doc_errors(self, files, manifest_metadata=None):
        for path, text in files.items():
            self._write(path, json.dumps(text) if isinstance(text, dict) else text)
        metadata = {"packages": [{"name": "demo-cli", "version": "9.8.7", "manifest_path": str(self.repo / "tools/demo-cli/Cargo.toml"), "targets": [{"name": "demo-cli", "kind": ["bin"], "src_path": str(self.repo / "tools/demo-cli/src/main.rs")}]}]}
        def metadata_for(root, argv, **kwargs):
            selected = manifest_metadata if manifest_metadata and "--manifest-path" in argv else metadata
            return json.dumps(selected).encode()
        with patch.object(generate_vdd, "_run", side_effect=metadata_for), patch(__name__ + "._manifest_rows", return_value={4: "tools/old.py", 5: "tools/old.rs", 6: "tools/other.py"}):
            return _doc_path_errors(self.repo)

    def test_documentation_paths_are_live_or_explicitly_historical(self):
        pin = "https://github.com/AvilaLabs/OpenATCA-evidence/blob/" + "4e95a3642771666f6bd4278108445830dbdbbffd" + "/source/64c44e7/manifest.json#L4"
        files = {"docs/a.json": {"reader_implementation": "HISTORICAL SOURCE ONLY ./gone.py", "writer": "src/missing.rs::run"},
                 "docs/guide.md": f"[historical tools/old.py]({pin}); [details](VOICE.md); `tools/missing.py`."}
        self._write("docs/VOICE.md", "fixture\n")
        self.assertEqual(self.doc_errors(files), ["docs/a.json: missing ./gone.py", "docs/a.json: missing src/missing.rs", "docs/guide.md: missing tools/missing.py"])
        self._write("tools/missing.py", "pass\n")
        self._write("tools/sample.hex", "0011\n")
        files["docs/a.json"] = {"implementation": "../tools/missing.py"}
        files["docs/guide.md"] = f"[historical tools/old.py]({pin}); `tools/sample.hex`."
        self.assertEqual(self.doc_errors(files), [])
        files["docs/guide.md"] = "[outside](../../outside.md)"
        (self.base / "outside.md").write_text("not in HEAD\n")
        self.assertIn("docs/guide.md: missing ../../outside.md", self.doc_errors(files))

    def test_historical_path_exemptions_do_not_cover_sibling_references(self):
        pin = "https://github.com/AvilaLabs/OpenATCA-evidence/blob/" + "4e95a3642771666f6bd4278108445830dbdbbffd" + "/source/64c44e7/manifest.json#L4"
        files = {"REQUIREMENTS.md": f"[historical tools/old.py]({pin})\nCurrent tools/missing.py\n", "docs/log.json": {"register_clause": f"[historical tools/old.py]({pin}); tools/reproduce_zau.sh"}}
        self.assertEqual(self.doc_errors(files), ["REQUIREMENTS.md: missing tools/missing.py", "docs/log.json: missing tools/reproduce_zau.sh"])
        files["REQUIREMENTS.md"] = f"[historical tools/old.py and tools/other.py]({pin})"
        errors = self.doc_errors(files)
        self.assertIn("REQUIREMENTS.md: missing tools/old.py", errors)
        self.assertIn("REQUIREMENTS.md: missing tools/other.py", errors)

    def test_json_reference_context_reaches_relative_leaves_and_bad_locator_names(self):
        pin = "https://github.com/AvilaLabs/OpenATCA-evidence/blob/" + "4e95a3642771666f6bd4278108445830dbdbbffd" + "/source/64c44e7/manifest.json#L4"
        files = {"docs/a.json": {"synthetic_test_references": ["./test_format_specs.py::old", "src/missing.rs", "missing_test.py::x"], "historical": f"[historical tools/other.py]({pin[:-1]}6); tools/retired.py"}}
        self.assertEqual(self.doc_errors(files), ["docs/a.json: missing ./test_format_specs.py", "docs/a.json: missing missing_test.py", "docs/a.json: missing src/missing.rs", "docs/a.json: missing tools/retired.py"])

    def test_cargo_and_bare_shell_commands_resolve_real_head_targets(self):
        files = {"tools/demo-cli/README.md": "```\noa-encounter --out old\noa-legacy-traj --arrival-meter-fix\n```\n", "docs/commands.md": "```sh\ncargo run -p demo-cli --bin demo-cli\ncargo run -p demo-cli --bin missing-bin\ncargo run -p oa-encounter\nfixm_survey --help\n```\n"}
        files["docs/commands.md"] += "[historical cargo run -p retired `tools/old.rs`](https://github.com/AvilaLabs/OpenATCA-evidence/blob/" + "4e95a3642771666f6bd4278108445830dbdbbffd" + "/source/64c44e7/manifest.json#L5)\n"
        errors = self.doc_errors(files)
        self.assertFalse(any("target retired" in error for error in errors), errors)
        for name in ("missing-bin", "oa-encounter", "oa-legacy-traj", "fixm_survey"):
            self.assertTrue(any(name in error for error in errors), errors)
        self.assertFalse(any("target demo-cli demo-cli" in error for error in errors), errors)

    def test_historical_label_must_name_its_own_manifest_row(self):
        pin = "https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L4"
        self.assertEqual(self.doc_errors({"docs/a.md": f"For current export use [tools/reproduce_zau.sh (historical source reference)]({pin})."}), ["docs/a.md: missing tools/reproduce_zau.sh"])

    def test_shell_comment_cannot_replace_the_invoked_cargo_target(self):
        errors = self.doc_errors({"tools/demo-cli/README.md": "```sh\ncargo run -p oa-encounter-run --bin oa-encounter # replacement: -p demo-cli --bin demo-cli\n```\n"})
        self.assertIn("tools/demo-cli/README.md: missing runnable cargo target oa-encounter-run oa-encounter", errors)

    def test_json_entrypoint_paths_are_checked_without_key_classification(self):
        self.assertEqual(self.doc_errors({"docs/a.json": {"contracts": [[{"entrypoint": "./reference_readers.py"}]]}}), ["docs/a.json: missing ./reference_readers.py"])

    def test_manifest_readme_and_pin_counterexamples_are_refused(self):
        bad = "4e95a3642771666f6bd4278108445830dbdbbffe"
        cases = [
            ({"tools/demo-cli/README.md": "```sh\ncargo run --manifest-path tools/demo-cli/Cargo.toml --bin missing-bin\ncargo run --manifest-path tools/demo-cli/Cargo.toml --bin demo-cli\n```\n"}, "tools/demo-cli/README.md: missing runnable cargo target demo-cli missing-bin"),
            ({"tools/demo-cli/README.md": "Current entry: `src/absent.rs`. Retained: `src/main.rs`."}, "tools/demo-cli/README.md: missing src/absent.rs"),
            ({"docs/a.md": f"[historical aggregate](https://github.com/AvilaLabs/OpenATCA-evidence/blob/{bad}/packages/x.json)"}, f"docs/a.md: unapproved evidence pin {bad}"),
        ]
        for files, expected in cases:
            with self.subTest(expected=expected): self.assertEqual(self.doc_errors({"tools/demo-cli/README.md": "", "docs/a.md": "", **files}), [expected])

    def test_malformed_and_pending_evidence_revisions_are_refused(self):
        base = "4e95a3642771666f6bd4278108445830dbdbbffd"
        revisions = [base[:-1], base + "0", "main", ""]
        for revision in revisions:
            token = revision or "<empty>"
            url = f"https://github.com/AvilaLabs/OpenATCA-evidence/blob/{revision}/source/x.json"
            with self.subTest(revision=token):
                self.assertEqual(self.doc_errors({"docs/a.md": f"[source]({url})"}),
                                 [f"docs/a.md: malformed evidence revision {token}"])
        pending = "bf3a459ecc4c53bfe3411c1d4b9763962ae0291b"
        url = f"https://github.com/AvilaLabs/OpenATCA-evidence/blob/{pending}/source/b33323b/manifest.json"
        self.assertEqual(self.doc_errors({"docs/a.md": f"[package]({url})"}),
                         [f"docs/a.md: pending, not active evidence pin {pending}"])

    def test_explicit_cargo_manifest_must_match_package_and_selector_values(self):
        manifest = "validation/oa-feed-work-check/Cargo.toml"
        self._write(manifest, '[package]\nname = "oa-feed-work-check"\nversion = "0.1.0"\n')
        selected = self.repo / manifest
        metadata = {"packages": [{
            "name": "oa-feed-work-check", "version": "0.1.0", "manifest_path": str(selected),
            "targets": [{"name": "oa-feed-work-check", "kind": ["bin"],
                         "src_path": str(self.repo / "validation/oa-feed-work-check/src/main.rs")}],
        }]}
        readme = "tools/demo-cli/README.md"
        files = {readme: (
            f"```sh\ncargo run --manifest-path {manifest} -p demo-cli --bin demo-cli\n"
            f"cargo run --manifest-path {manifest} -p --bin demo-cli\n"
            "cargo run -p demo-cli@9.0.0 --bin demo-cli\n```\n"
        )}
        self.assertEqual(self.doc_errors(files, metadata), [
            f"{readme}: missing cargo selector value -p",
            f"{readme}: package demo-cli is not in manifest {manifest}",
            f"{readme}: wrong cargo package version demo-cli@9.0.0",
        ])

    def test_unused_configured_manifest_failure_is_fatal(self):
        missing = "source/0b93616/manifest.json"
        calls = []
        def manifest_rows(root, pin, path):
            calls.append((pin, path))
            if path == missing:
                raise generate_vdd.VddError(f"configured evidence manifest invalid {pin}:{path}")
            return {1: "source.rs"}
        with patch(__name__ + "._manifest_rows", side_effect=manifest_rows):
            errors = _doc_path_errors(self.repo, tracked_only=True)
        self.assertEqual(calls, [
            ("4e95a3642771666f6bd4278108445830dbdbbffd", "source/64c44e7/manifest.json"),
            ("4e95a3642771666f6bd4278108445830dbdbbffd", missing),
        ])
        self.assertEqual(errors, [f"configured evidence manifest invalid 4e95a3642771666f6bd4278108445830dbdbbffd:{missing}"])

    def test_current_public_documentation_has_no_missing_live_local_paths(self):
        repo = Path(__file__).resolve().parents[1]
        self.assertEqual(_doc_path_errors(repo, tracked_only=True), [])


if __name__ == "__main__":
    unittest.main()
