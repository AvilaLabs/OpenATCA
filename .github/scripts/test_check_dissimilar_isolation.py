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


if __name__ == "__main__":
    unittest.main()
