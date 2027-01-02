"""Cross-platform suite contracts and the local Make targets that use them."""
import importlib.util
import json
from pathlib import Path
import re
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
            "storage::backup::archive::tests::format8_schemas_39_through_42_portable_contents_restore_then_export_as_current",
            "storage_integration_tests::voice_backup::owned_voice_audio_roundtrips_without_its_deleted_source_meeting",
            "storage::audio_publication::cleanup_tests::completed_workspace_retires_unknown_audio_and_parts_but_preserves_documents_and_caches",
        ]
        self.assertEqual(suites.select_tests(essential, "quick"), essential)
        native = ["storage_integration_tests::hosted_admission::storage_integration_tests_retained_deletion_model_removal_tests::model_deletion_body_full_256_object_limit_does_not_double_count_staged_missing_originals",
                  "recording_segments::tests::four_hour_raw_prefix_exceeds_legacy_chunk_count_without_unbounded_descriptors",
                  "windows_integration_tests::windows_clock_drift_uses_the_single_wav_proofs_and_finalizes_without_rewriting_pcm",
                  "capture_test::files::windows_five_second_synthetic_capture_validates_and_releases_audio"]
        self.assertEqual(suites.select_tests(native, "heavy"), native)
        # A name that no longer exists would pass the checks above without protecting anything.
        names = [{"name": name} for name in (*essential, *native)]
        self.assertEqual(suites.missing_names(names), [])

    def test_every_exact_name_is_a_test_in_the_sources(self):
        self.assertEqual(suites.missing_names(), [])

    def test_an_exact_name_without_its_test_is_reported(self):
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary) / "crates/sample/src"
            source.mkdir(parents=True)
            (source / "capture.rs").write_text(
                '#[cfg(test)]\n#[path = "capture_tests.rs"]\n// A comment.\n#[allow(dead_code)]\nmod tests;\n'
                "#[cfg(windows)]\nmod windows_tests {\n    fn windows_only() {}\n}\n", encoding="utf-8")
            (source / "capture_tests.rs").write_text("fn kept() {}\n", encoding="utf-8")
            (source / "retained.rs").write_text(
                "mod profiles {\n    desktop_tests!(storage::tests;\n        from_macro,\n    );\n}\n",
                encoding="utf-8")
            existing = ["capture::tests::kept", "capture::windows_tests::windows_only",
                        "retained::profiles::from_macro"]
            stale = ["capture::tests::renamed", "moved::other::kept", "retained::other::from_macro"]
            rules = [{"name": name} for name in (*existing, *stale)] + [{"prefix": "capture::"}]
            self.assertEqual(suites.missing_names(rules, temporary), stale)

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


class HelperSuiteTests(unittest.TestCase):
    RULES = [{"prefix": "module::", "reason": "needs resources"},
             {"name": "module::helper_only", "helperOnly": True, "reason": "needs only the helper"},
             {"name": "other::helper_only", "helperOnly": True, "reason": "needs only the helper"},
             {"name": "other::special", "reason": "large input"}]
    NAMES = ["regular::first", "module::resource", "module::helper_only", "other::helper_only",
             "other::special", "module::new_test"]

    def test_helper_is_a_part_of_heavy_and_quick_plus_heavy_still_cover_every_test_once(self):
        quick, heavy, helper, full = (suites.select_tests(self.NAMES, suite, self.RULES)
                                      for suite in ("quick", "heavy", "helper", "full"))
        self.assertEqual(helper, ["module::helper_only", "other::helper_only"])
        self.assertTrue(set(helper) <= set(heavy))
        self.assertFalse(set(helper) & set(quick))
        self.assertFalse(set(quick) & set(heavy))
        self.assertEqual(sorted(quick + heavy), sorted(self.NAMES))
        self.assertEqual(full, self.NAMES)
        # What a pull request runs (quick, then helper) and what is left for the nightly
        # run's heavy part never overlap and always add up to the full suite.
        rest = [name for name in heavy if name not in helper]
        self.assertEqual(sorted(quick + helper + rest), sorted(full))
        # A new test in the heavy module needs the resources until it is listed as helper-only.
        self.assertIn("module::new_test", rest)
        self.assertNotIn("module::new_test", helper)

    def test_helper_filterset_names_only_the_helper_only_rules_of_libraries(self):
        self.assertEqual(suites.filterset("helper", self.RULES),
                         "(kind(lib) & (test(=module::helper_only) | test(=other::helper_only)))")
        self.assertEqual(suites.filterset("helper", [{"prefix": "slow::", "reason": "x"}]), "none()")
        # The existing suites still treat every rule, helper-only or not, as heavy.
        heavy = suites.filterset("heavy", self.RULES)
        self.assertIn("test(/^module::/)", heavy)
        self.assertIn("test(=other::helper_only)", heavy)
        self.assertEqual(suites.filterset("quick", self.RULES), f"not {heavy}")

    def test_helper_only_is_true_or_absent(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "rules.json"
            for value in (False, "yes", 1, None):
                with self.subTest(value=value):
                    path.write_text(json.dumps({"schemaVersion": 1, "heavy": [
                        {"name": "slow::test", "helperOnly": value, "reason": "needs the helper"}]}))
                    with self.assertRaises(ValueError):
                        suites.heavy_rules(path)
            path.write_text(json.dumps({"schemaVersion": 1, "heavy": [
                {"name": "slow::test", "helperOnly": True, "reason": "needs the helper"}]}))
            self.assertEqual(len(suites.helper_rules(suites.heavy_rules(path))), 1)


class CommittedHelperClassificationTests(unittest.TestCase):
    """The committed split of the Windows recording tests, checked against their sources."""
    MODULE = "windows_integration_tests::"
    INTEGRATION = ROOT / "app/src-tauri/src/windows_integration_tests.rs"
    # Tests that need the bundled inference runtime or model catalog (prepared by prepare-windows.ps1).
    NEEDS_RESOURCES = {"windows_bundled_model_catalog_is_complete_and_target_bound"}
    RESOURCE_MARKERS = ("windows_runtime", "model_official_catalog", "MON_WINDOWS_", "std::env::var")

    def integration_tests(self):
        """Test name -> (ignored, source text up to the next test) for windows_integration_tests.rs."""
        text = self.INTEGRATION.read_text(encoding="utf-8")
        found = {}
        for chunk in re.split(r"(?m)^(?=#\[test\]$)", text)[1:]:
            name = re.search(r"(?m)^fn (\w+)\(", chunk).group(1)
            found[name] = ("#[ignore" in chunk.split("fn " + name, 1)[0], chunk)
        return found

    def helper_names(self):
        return {rule["name"] for rule in suites.helper_rules()}

    def test_every_integration_test_is_either_helper_only_or_a_listed_resource_test(self):
        tests = self.integration_tests()
        self.assertGreater(len(tests), 10)
        active = {name for name, (ignored, _) in tests.items() if not ignored}
        listed = {name.removeprefix(self.MODULE) for name in self.helper_names() if name.startswith(self.MODULE)}
        self.assertEqual(listed, active - self.NEEDS_RESOURCES)
        self.assertLessEqual(self.NEEDS_RESOURCES, active)
        # Ignored tests (real models, QA roots, external fixtures) are never helper-only.
        self.assertFalse(listed & {name for name, (ignored, _) in tests.items() if ignored})

    def test_helper_only_integration_tests_never_touch_the_runtime_resources_or_the_environment(self):
        tests = self.integration_tests()
        for name in sorted(self.helper_names()):
            if name.startswith(self.MODULE):
                body = tests[name.removeprefix(self.MODULE)][1]
                for marker in self.RESOURCE_MARKERS:
                    with self.subTest(test=name, marker=marker):
                        self.assertNotIn(marker, body)
        # The marker check does see the resource test.
        self.assertIn("windows_runtime", tests[next(iter(self.NEEDS_RESOURCES))][1])

    def test_every_helper_only_rule_names_an_existing_exact_test_that_stays_heavy(self):
        rust = "\n".join(path.read_text(encoding="utf-8") for folder in ("app/src-tauri/src", "crates")
                         for path in (ROOT / folder).rglob("*.rs"))
        rules = suites.heavy_rules()
        for rule in suites.helper_rules(rules):
            with self.subTest(rule=rule):
                self.assertIn("name", rule)
                self.assertRegex(rust, rf"(?m)^\s*fn {rule['name'].rsplit('::', 1)[1]}\(")
                self.assertEqual(suites.select_tests([rule["name"]], "quick", rules), [])
                self.assertEqual(suites.select_tests([rule["name"]], "heavy", rules), [rule["name"]])
        names = self.helper_names()
        self.assertEqual(len(names), 20)
        for name in ("windows_integration_tests::windows_resampled_packets_cross_wav_checkpoint_without_reversing_or_losing_pcm",
                     "capture_test::files::windows_five_second_synthetic_capture_validates_and_releases_audio",
                     "capture_test::journal::tests::windows_owned_five_second_helper_completes_with_inherited_lease"):
            self.assertIn(name, names)
        resource = "windows_integration_tests::windows_bundled_model_catalog_is_complete_and_target_bound"
        self.assertEqual(suites.select_tests([resource], "heavy", rules), [resource])
        self.assertEqual(suites.select_tests([resource], "helper", rules), [])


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
