#!/usr/bin/env python3
import tempfile
import unittest
from pathlib import Path

import repro_xhost as r

REPO = Path(__file__).resolve().parents[2]


def write(path: Path, text: str = "") -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


class Discovery(unittest.TestCase):
    def test_every_source_binary_is_listed(self):
        # A bin file added anywhere in a member must show up: scan the tree independently.
        # Paths the root workspace excludes (tools/oa-bundle-sign builds aws-lc on its own) are out of scope.
        listed = set(r.workspace_bins(REPO))
        excluded = {REPO / e for e in r._manifest(REPO / "Cargo.toml")["workspace"].get("exclude", [])}
        on_disk = set()
        for main in list((REPO / "crates").glob("*/src/main.rs")) + list((REPO / "tools").glob("*/src/main.rs")):
            if main.parents[1] in excluded:
                continue
            if "[[bin]]" not in (main.parents[1] / "Cargo.toml").read_text(encoding="utf-8"):
                on_disk.add(main.parents[1].name)
        for src in list((REPO / "crates").glob("*/src/bin/*.rs")) + list((REPO / "tools").glob("*/src/bin/*.rs")):
            if src.parents[2] in excluded:
                continue
            if f"src/bin/{src.name}" not in (src.parents[2] / "Cargo.toml").read_text(encoding="utf-8"):
                on_disk.add(src.stem)
        self.assertTrue(on_disk <= listed, sorted(on_disk - listed))
        self.assertIn("oa-flight", listed)
        self.assertIn("oa-scope", listed)
        self.assertIn("regional-scale-load", listed)
        self.assertIn("oa-regional-console", listed)
        self.assertNotIn("oa-flight-sfdps", listed)

    def test_package_forms(self):
        with tempfile.TemporaryDirectory() as tmp:
            crate = Path(tmp)
            write(crate / "Cargo.toml", '[package]\nname = "p"\n[[bin]]\nname = "tool"\npath = "src/main.rs"\n')
            write(crate / "src/main.rs")
            write(crate / "src/bin/a.rs")
            write(crate / "src/bin/dir/main.rs")
            write(crate / "src/bin/notes.txt")
            self.assertEqual(r.package_bins(crate), ["a", "dir", "tool"])

    def test_autobins_off_and_plain_main(self):
        with tempfile.TemporaryDirectory() as tmp:
            crate = Path(tmp)
            write(crate / "Cargo.toml", '[package]\nname = "p"\nautobins = false\n')
            write(crate / "src/main.rs")
            self.assertEqual(r.package_bins(crate), [])
            write(crate / "Cargo.toml", '[package]\nname = "p"\n')
            self.assertEqual(r.package_bins(crate), ["p"])


class FallbackParser(unittest.TestCase):
    def test_matches_tomllib_on_every_manifest(self):
        try:
            import tomllib
        except ModuleNotFoundError:
            self.skipTest("no tomllib on this Python")
        paths = [REPO / "Cargo.toml"] + sorted(REPO.glob("crates/*/Cargo.toml")) + sorted(REPO.glob("tools/*/Cargo.toml"))
        for path in paths:
            text = path.read_text(encoding="utf-8")
            full, lines = tomllib.loads(text), r._manifest_lines(text)
            self.assertEqual(lines["package"].get("name"), full.get("package", {}).get("name"), path)
            self.assertEqual(
                [(b.get("name"), b.get("path")) for b in lines["bin"]],
                [(b.get("name"), b.get("path")) for b in full.get("bin", [])], path)
            self.assertEqual(lines["workspace"]["members"], full.get("workspace", {}).get("members", []), path)
            self.assertEqual(lines["package"].get("autobins", True), full.get("package", {}).get("autobins", True), path)

    def test_multiline_members(self):
        text = '[workspace]\nmembers = [\n  "a", # c\n  "b"\n]\n[package]\nname = "x"\n'
        self.assertEqual(r._manifest_lines(text)["workspace"]["members"], ["a", "b"])
        self.assertEqual(r._manifest_lines('[workspace]\nmembers = ["a", "b"]\n')["workspace"]["members"], ["a", "b"])


class Hashing(unittest.TestCase):
    def test_missing_product_binary_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root / "Cargo.toml", '[workspace]\nmembers = ["c"]\n')
            write(root / "c/Cargo.toml", '[package]\nname = "c"\n')
            write(root / "c/src/main.rs")
            release = root / "release"
            release.mkdir()
            with self.assertRaises(SystemExit) as caught:
                r.hash_artifacts(root, release, {})
            self.assertIn("c", str(caught.exception))
            (release / "c").write_bytes(b"x")
            row = r.hash_artifacts(root, release, {})["c"]
            self.assertEqual(row["size"], 1)
            self.assertEqual(row["sha256"], r.sha256_file(release / "c"))


class Comparison(unittest.TestCase):
    def test_equal_passes(self):
        rec = {"a": {"sha256": "1"}, "b": {"sha256": "2"}}
        self.assertEqual(r.compare_records(rec, dict(rec), ["a", "b"]), [])

    def test_difference_named(self):
        problems = r.compare_records({"a": {"sha256": "1"}}, {"a": {"sha256": "2"}}, ["a"])
        self.assertEqual(len(problems), 1)
        self.assertIn("a: sha256 differs", problems[0])

    def test_expected_binary_missing_from_both_fails(self):
        problems = r.compare_records({"a": {"sha256": "1"}}, {"a": {"sha256": "1"}}, ["a", "new-bin"])
        self.assertEqual(problems, ["new-bin: missing from host A"])

    def test_missing_from_one_side_names_it(self):
        self.assertIn("host B", r.compare_records({"a": {"sha256": "1"}}, {}, ["a"])[0])

    def test_first_differences(self):
        self.assertEqual(r.first_differences(b"abcd", b"abcd"), [])
        self.assertEqual(r.first_differences(b"abcd", b"aXcY"), [1, 3])
        self.assertEqual(r.first_differences(b"abc", b"abcde"), [3])
        self.assertEqual(r.first_differences(b"0" * 20, b"1" * 20), list(range(8)))

    def test_section_at_boundaries(self):
        secs = [(".text", 10, 5)]
        self.assertEqual(r.section_at(secs, 10), ".text")
        self.assertEqual(r.section_at(secs, 14), ".text")
        self.assertIn("outside", r.section_at(secs, 15))
        self.assertIn("outside", r.section_at(secs, 9))

    def test_readelf_rows_skip_nobits(self):
        text = (
            "  [ 1] .text PROGBITS 0000000000001000 001000 000010 00 AX 0 0 16\n"
            "  [ 2] .bss NOBITS 0000000000003000 002000 000020 00 WA 0 0 8\n"
        )
        rows = [(m.group(1), m.group(2), int(m.group(3), 16), int(m.group(4), 16)) for m in r.SECTION.finditer(text)]
        self.assertEqual(rows, [(".text", "PROGBITS", 0x1000, 0x10), (".bss", "NOBITS", 0x2000, 0x20)])

    def test_elf_sections_of_non_elf_is_empty(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "f"
            path.write_bytes(b"not an elf")
            self.assertEqual(r.elf_sections(path), [])


if __name__ == "__main__":
    unittest.main()
