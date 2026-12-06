"""Cross-platform suite contracts and the local Make targets that use them."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("mon_rust_suites", ROOT / "tools/mon_rust_suites.py")
suites = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(suites)


class SuiteDefinitionTests(unittest.TestCase):
    def test_committed_rules_keep_basic_backup_voice_and_cleanup_in_quick(self):
        essential = [
            "storage::backup::archive::tests::current_contents_roundtrip_has_one_baseline_and_no_jobs_or_edits",
            "storage::backup::archive::tests::format8_reader_rejects_corruption_truncation_extra_bytes_and_old_versions",
            "storage::backup::voice_audio_tests::owned_voice_audio_roundtrips_without_its_deleted_source_meeting",
            "storage::audio_publication::cleanup_tests::completed_workspace_retires_unknown_audio_and_parts_but_preserves_documents_and_caches",
        ]
        self.assertEqual(suites.select_tests(essential, "quick"), essential)
        native = ["storage_integration_tests::hosted_admission::storage_integration_tests_retained_deletion_model_removal_tests::model_deletion_body_full_256_object_limit_does_not_double_count_staged_missing_originals",
                  "recording_segments::tests::four_hour_raw_prefix_exceeds_legacy_chunk_count_without_unbounded_descriptors",
                  "windows_integration_tests::windows_clock_drift_uses_the_same_committed_raw_maps_and_finalizes",
                  "capture_test::files::windows_five_second_synthetic_capture_validates_and_releases_audio"]
        self.assertEqual(suites.select_tests(native, "heavy"), native)

    def test_partition_is_disjoint_complete_and_new_tests_default_to_quick(self):
        names = ["regular::first", "slow::first", "regular::new", "other::special"]
        rules = [{"prefix": "slow::", "reason": "repeated crash boundaries"},
                 {"name": "other::special", "reason": "large input"}]
        quick = suites.select_tests(names, "quick", rules)
        heavy = suites.select_tests(names, "heavy", rules)
        self.assertEqual(quick, ["regular::first", "regular::new"])
        self.assertEqual(heavy, ["slow::first", "other::special"])
        self.assertFalse(set(quick) & set(heavy))
        self.assertEqual(sorted(quick + heavy), sorted(names))
        self.assertEqual(suites.select_tests(names, "full", rules), names)

    def test_rule_prefixes_are_anchored_and_exact_names_do_not_match_suffixes(self):
        names = ["slow::test", "outer::slow::test", "slowly::test", "other::special_longer"]
        rules = [{"prefix": "slow::", "reason": "integration"},
                 {"name": "other::special", "reason": "large"}]
        self.assertEqual(suites.select_tests(names, "heavy", rules), ["slow::test"])

    def test_nextest_filterset_anchors_prefixes_and_applies_only_to_libraries(self):
        rules = [{"prefix": "slow::", "reason": "integration"},
                 {"name": "other::special", "reason": "large"}]
        heavy = "(kind(lib) & (test(/^slow::/) | test(=other::special)))"
        self.assertEqual(suites.filterset("heavy", rules), heavy)
        # Binary targets are never classified: quick keeps them whole.
        self.assertEqual(suites.filterset("quick", rules), f"not {heavy}")
        self.assertIsNone(suites.filterset("full", rules))
        with self.assertRaises(ValueError):
            suites.filterset("unknown", rules)

    def test_unknown_suite_and_duplicate_inventory_are_rejected(self):
        with self.assertRaises(ValueError):
            suites.select_tests([], "unknown", [])
        with self.assertRaises(ValueError):
            suites.select_tests(["same::test", "same::test"], "full", [])

    def test_invalid_rule_definitions_cannot_silently_disable_tests(self):
        definitions = [
            {"schemaVersion": 2, "heavy": []},
            {"schemaVersion": 1, "heavy": {}},
            {"schemaVersion": 1, "heavy": [{"prefix": "slow::", "reason": " "}]},
            {"schemaVersion": 1, "heavy": [{"prefix": "slow", "reason": "ambiguous"}]},
            {"schemaVersion": 1, "heavy": [{"name": "slow::", "reason": "not exact"}]},
            {"schemaVersion": 1, "heavy": [{"prefix": "slow::", "name": "slow::test", "reason": "both"}]},
            {"schemaVersion": 1, "heavy": [{"name": "slow::test", "reason": "one"},
                                             {"name": "slow::test", "reason": "duplicate"}]},
        ]
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "rules.json"
            for definition in definitions:
                with self.subTest(definition=definition):
                    path.write_text(json.dumps(definition))
                    with self.assertRaises(ValueError):
                        suites.heavy_rules(path)


class LocalMakeTargetTests(unittest.TestCase):
    def test_make_targets_use_the_native_entry_for_the_whole_workspace(self):
        makefile = (ROOT / "Makefile").read_text(encoding="utf-8")
        for suite in ("quick", "heavy", "full"):
            self.assertIn(f"tools/mon_ci_native_tests.py --suite {suite}", makefile)
        self.assertNotIn("mon_rust_tests", makefile)
        # The native entry selects the packages; the Makefile must not list them again.
        self.assertNotIn("CLASSIFIED_RUST_PACKAGES", makefile)
        self.assertNotIn("SHARED_RUST_TESTS", makefile)


if __name__ == "__main__":
    unittest.main()
