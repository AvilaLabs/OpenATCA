import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_dissimilar_isolation as c  # noqa: E402


class Isolation(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        (self.root / "dissimilar" / "dis-thread" / "src").mkdir(parents=True)
        (self.root / "Cargo.toml").write_text('[workspace]\nmembers = [\n    "crates/oa-track",\n    "crates/oa-ca",\n]\n')
        (self.root / "dissimilar" / "Cargo.toml").write_text('[workspace]\nmembers = ["dis-thread"]\n')
        (self.root / "dissimilar" / "Cargo.lock").write_text('[[package]]\nname = "dis-thread"\nversion = "0.1.0"\n')
        (self.root / "dissimilar" / "dis-thread" / "Cargo.toml").write_text('[package]\nname = "dis-thread"\n\n[dependencies]\n')
        (self.root / "dissimilar" / "dis-thread" / "src" / "lib.rs").write_text("use std::fmt;\n// oa-track in a comment\n")
        self._saved = (c.ROOT, c.THREAD)
        c.ROOT, c.THREAD = self.root, self.root / "dissimilar"

    def tearDown(self):
        c.ROOT, c.THREAD = self._saved
        self.tmp.cleanup()

    # Derivation: a thread with an empty dependency table, std-only use and a main crate's name only
    # in a comment passes.
    def test_clean_thread_passes(self):
        self.assertEqual(c.check(), [])

    # Derivation: each of the ways a main crate or an outside crate can get in is found: a
    # dependency line, a path, a lock package, a use, an extern crate, a main crate's path in code.
    def test_every_entry_is_found(self):
        manifest = self.root / "dissimilar" / "dis-thread" / "Cargo.toml"
        manifest.write_text('[package]\nname = "dis-thread"\n\n[dependencies]\nx = { path = "../../crates/oa-track" }\n')
        self.assertTrue(any("a dependency" in b for b in c.check()))
        manifest.write_text('[package]\nname = "dis-thread"\n\n[dependencies]\n')
        (self.root / "dissimilar" / "Cargo.lock").write_text('[[package]]\nname = "dis-thread"\n\n[[package]]\nname = "serde"\nsource = "registry+x"\n')
        bad = c.check()
        self.assertTrue(any("other than" in b for b in bad) and any("source" in b for b in bad))
        (self.root / "dissimilar" / "Cargo.lock").write_text('[[package]]\nname = "dis-thread"\n')
        lib = self.root / "dissimilar" / "dis-thread" / "src" / "lib.rs"
        for text, why in [("use serde::Serialize;\n", "use of serde"), ("extern crate oa_ca;\n", "extern crate"), ("fn f() { oa_track::x(); }\n", "names a crate")]:
            lib.write_text(text)
            self.assertTrue(any(why in b for b in c.check()), text)

    # Derivation: the SPARK crate is held to the same rule: an Alire manifest with the compiler, prover
    # and builder only, Ada units that `with` their own units and the standard ones, and nothing of the
    # Rust thread naming it; a library dependency, an outside `with`, a Rust file, a main crate's name
    # in code and a Rust thread naming the crate are each found.
    # REQ: OA-DIS-033
    def test_spark_crate_is_isolated(self):
        spark = self.root / "dissimilar" / "spark"
        (spark / "src").mkdir(parents=True)
        manifest = spark / "alire.toml"
        manifest.write_text('name = "dis_spark"\n\n[[depends-on]]\ngnat_native = "=16.1.0"\ngprbuild = "=26.0.1"\n')
        unit = spark / "src" / "dis_a.ads"
        unit.write_text("--  oa-track in a comment\nwith Dis_B;\nwith Interfaces;\nwith Ada.Text_IO;\npackage Dis_A is\nend Dis_A;\n")
        (spark / "src" / "dis_b.ads").write_text("package Dis_B is\nend Dis_B;\n")
        self.assertEqual(c.check(), [])
        manifest.write_text('name = "dis_spark"\n\n[[depends-on]]\naunit = "*"\n')
        self.assertTrue(any("a dependency other than" in b for b in c.check()))
        manifest.write_text('name = "dis_spark"\n')
        unit.write_text("with GNAT.Sockets;\npackage Dis_A is\nend Dis_A;\n")
        self.assertTrue(any("with of GNAT.Sockets" in b for b in c.check()))
        unit.write_text("package Dis_A is\n   X : Integer := oa_track;\nend Dis_A;\n")
        self.assertTrue(any("names a crate" in b for b in c.check()))
        unit.write_text("package Dis_A is\nend Dis_A;\n")
        (spark / "src" / "x.rs").write_text("fn main() {}\n")
        self.assertTrue(any("Rust file" in b for b in c.check()))
        (spark / "src" / "x.rs").unlink()
        (self.root / "dissimilar" / "dis-thread" / "src" / "lib.rs").write_text("fn f() { dis_spark::x(); }\n")
        self.assertTrue(any("names the SPARK crate" in b for b in c.check()))


if __name__ == "__main__":
    unittest.main()
