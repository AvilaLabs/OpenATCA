"""Tests for tools/hazard_log.py, the reader of the hazard log folder (one file per entry).

oa-trace reads the same layout by the same rules; its tests are in tools/oa-trace/src/hazard_trace.rs.
"""
import json
import os
import tempfile
import unittest
from pathlib import Path

import hazard_log
from hazard_log import HazardLogError
from hazard_log_fixture import write_entry, write_layout


def fixture():
    return {
        "schema": "openatca.hazard-log",
        "version": 1,
        "unclassified_requirement_policy": {"classification": "unresolved"},
        "safety_requirement_ids": ["OA-AAA-001"],
        "safety_requirement_assessments": [{"id": "OA-AAA-001", "hazard_id": "HZ-SYN-1"}],
        "non_safety_requirement_assessments": [{"id": "OA-BBB-001"}],
        "withdrawn_requirement_assessments": [],
        "unresolved_requirement_assessments": [],
        "open_items": [{"id": "OI-1"}],
        "hazards": [{"id": "HZ-SYN-1", "function": "synthetic"}],
    }


def tree_size(root):
    sizes = [path.stat().st_size for path in Path(root).rglob("*") if path.is_file()]
    return sum(sizes), len(sizes)


class LogCase(unittest.TestCase):
    def setUp(self):
        self._temp = tempfile.TemporaryDirectory()
        self.addCleanup(self._temp.cleanup)
        self.root = Path(self._temp.name) / "hazard-log"
        write_layout(self.root, fixture())

    def put(self, relative, content):
        return write_entry(self.root, relative, content)

    def refused(self, *needles):
        with self.assertRaises(HazardLogError) as caught:
            hazard_log.load(self.root)
        for needle in needles:
            self.assertIn(needle, str(caught.exception))

    def pad_total_to(self, total):
        extra = total - tree_size(self.root)[0]
        files = -(-extra // hazard_log.MAX_FILE_BYTES)
        for index in range(files):
            size = extra // files + (1 if index < extra % files else 0)
            content = json.dumps({"id": f"pad-{index}"}).encode() + b" " * 100
            self.put(f"open-items/pad-{index}.json", content.ljust(size))
        self.assertEqual(tree_size(self.root)[0], total)


class LoadTests(LogCase):
    def test_load_assembles_the_single_object(self):
        log = hazard_log.load(self.root)
        expected = fixture()
        self.assertEqual(log, expected)
        self.assertEqual(log["safety_requirement_ids"], ["OA-AAA-001"])

    def test_canonical_bytes_are_two_space_json_with_a_newline(self):
        raw = hazard_log.canonical_bytes({"a": [1]})
        self.assertEqual(raw, b'{\n  "a": [\n    1\n  ]\n}\n')

    def test_a_file_of_exactly_the_per_file_cap_is_accepted_and_one_byte_more_refused(self):
        raw = (self.root / "hazards/HZ-SYN-1.json").read_bytes()
        self.put("hazards/HZ-SYN-1.json", raw.ljust(hazard_log.MAX_FILE_BYTES))
        hazard_log.load(self.root)
        self.put("hazards/HZ-SYN-1.json", raw.ljust(hazard_log.MAX_FILE_BYTES + 1))
        self.refused("HZ-SYN-1.json", "file limit")

    def test_a_log_of_exactly_the_total_cap_is_accepted_and_one_byte_more_refused(self):
        self.pad_total_to(hazard_log.MAX_TOTAL_BYTES)
        hazard_log.load(self.root)
        with (self.root / "open-items/pad-0.json").open("ab") as stream:
            stream.write(b" ")
        self.assertEqual(tree_size(self.root)[0], hazard_log.MAX_TOTAL_BYTES + 1)
        self.refused("total limit")

    def test_exactly_the_file_count_cap_is_accepted_and_one_file_more_refused(self):
        for index in range(hazard_log.MAX_FILES - tree_size(self.root)[1]):
            self.put(f"open-items/n{index}.json", json.dumps({"id": f"n{index}"}))
        self.assertEqual(tree_size(self.root)[1], hazard_log.MAX_FILES)
        hazard_log.load(self.root)
        self.put("open-items/one-more.json", '{"id":"one-more"}')
        self.refused("file limit")

    def test_only_id_json_files_belong_in_a_list_folder(self):
        for name in ("notes.txt", ".json", "bad id.json", "-x.json", "x.json.bak"):
            path = self.put(f"hazards/{name}", "{}")
            self.refused(name, "only <id>.json files belong here")
            path.unlink()
        hazard_log.load(self.root)

    def test_an_unknown_folder_or_file_is_refused(self):
        for relative in ("extras/x.json", "requirements/other/x.json", "stray.json", "requirements/stray.json"):
            path = self.put(relative, "{}")
            self.refused("not part of the hazard log layout")
            path.unlink()
            if path.parent not in (self.root, self.root / "requirements"):
                path.parent.rmdir()
        hazard_log.load(self.root)

    def test_an_id_that_does_not_match_its_file_name_is_refused(self):
        self.put("hazards/HZ-OTHER.json", {"id": "HZ-SYN-2"})
        self.refused("HZ-OTHER.json", "id must match the file name")
        self.put("hazards/HZ-OTHER.json", {"function": "no id"})
        self.refused("id must match the file name")
        self.put("hazards/HZ-OTHER.json", [])
        self.refused("must be a JSON object")

    def test_the_same_id_under_two_requirement_classes_is_refused(self):
        self.put("requirements/non-safety/OA-AAA-001.json", {"id": "OA-AAA-001"})
        self.refused("non-safety/OA-AAA-001.json", "OA-AAA-001 is also in requirements/safety")

    def test_a_list_key_inside_log_json_is_refused(self):
        for _, key in hazard_log.LISTS:
            self.put("log.json", {key: []})
            self.refused("log.json", f"{key} belongs in its own files")

    def test_safety_requirement_ids_inside_log_json_is_refused(self):
        self.put("log.json", {"safety_requirement_ids": ["OA-AAA-001"]})
        self.refused("log.json", "safety_requirement_ids comes from requirements/safety")

    def test_entries_come_back_in_id_order_not_file_name_order(self):
        # By file name "a-b.json" sorts before "a.json" ('-' is below '.'); by id "a" comes first.
        for id_ in ("b", "a-b", "a"):
            self.put(f"open-items/{id_}.json", {"id": id_})
        self.assertEqual([item["id"] for item in hazard_log.load(self.root)["open_items"]],
                         ["OI-1", "a", "a-b", "b"])

    def test_a_missing_unresolved_folder_gives_an_empty_list_and_safety_ids_follow_id_order(self):
        self.assertFalse((self.root / "requirements/unresolved").exists())
        self.assertEqual(hazard_log.load(self.root)["unresolved_requirement_assessments"], [])
        self.put("requirements/safety/OA-ZZZ-001.json", {"id": "OA-ZZZ-001"})
        self.put("requirements/safety/OA-AAA-000.json", {"id": "OA-AAA-000"})
        log = hazard_log.load(self.root)
        self.assertEqual(log["safety_requirement_ids"], ["OA-AAA-000", "OA-AAA-001", "OA-ZZZ-001"])
        self.assertEqual([item["id"] for item in log["safety_requirement_assessments"]],
                         log["safety_requirement_ids"])

    def test_a_symlinked_file_is_refused(self):
        link = self.root / "hazards/HZ-SYN-1.json"
        elsewhere = self.root.parent / "elsewhere.json"
        link.rename(elsewhere)
        os.symlink(elsewhere, link)
        self.refused("HZ-SYN-1.json", "must be a regular file")

    def test_a_symlinked_or_dangling_folder_is_refused(self):
        elsewhere = self.root.parent / "elsewhere"
        elsewhere.mkdir()
        (self.root / "open-items").rename(self.root.parent / "moved")
        os.symlink(elsewhere, self.root / "open-items")
        self.refused("must be a folder")
        (self.root / "open-items").unlink()
        os.symlink(self.root.parent / "nowhere", self.root / "open-items")
        self.refused("must be a folder")

    def test_a_missing_folder_or_log_file_is_refused(self):
        (self.root / "log.json").unlink()
        self.refused("log.json", "must be a regular file")
        with self.assertRaises(HazardLogError):
            hazard_log.load(self.root.parent / "absent")

    def test_log_json_must_be_an_object_and_files_must_be_json(self):
        self.put("log.json", "[]")
        self.refused("log.json", "must be a JSON object")
        self.put("log.json", "{")
        self.refused("log.json")


if __name__ == "__main__":
    unittest.main()
