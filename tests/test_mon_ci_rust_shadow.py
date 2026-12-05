"""The shadow recorder observes real Cargo and libtest runs without changing their outcome."""
from contextlib import chdir, redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import mon_ci_native_tests as native
import mon_ci_rust_shadow as shadow

HEAVY = "bootstrap::placement::history::tests::"
PLAN = {"schemaVersion": 1, "mode": "shadow", "sourceSha": "2" * 40, "selection": "candidates",
        "reason": "fixture", "candidatePackages": ["mon-desktop"]}


def target(package, tests, *, completed=True, **values):
    return {"package": package, "target": package.replace("-", "_"), "kind": ["lib"],
            "tests": tests, "completed": completed, **values}


def planned(*packages, **values):
    return {**PLAN, "quickTargets": [{"package": name, "target": name.replace("-", "_"), "kind": ["lib"]}
                                     for name in packages], **values}


class ResultTests(unittest.TestCase):
    def test_libtest_lines_become_one_status_per_test(self):
        tests = {}
        for line in ("test a::passes ... ok", "test a::fails ... FAILED",
                     "test a::panics - should panic ... ok", "test a::child ... ignored, spawned by parent",
                     # A parent may let its ignored child write to the same stream.
                     "test a::child ... ok", "test a::flaky ... FAILED", "test a::flaky ... ok",
                     "test result: FAILED. 2 passed; 1 failed", "    test quoted output"):
            shadow.record_test_line(line + "\n", tests)
        self.assertEqual(tests, {"a::passes": "passed", "a::fails": "failed", "a::panics": "passed",
                                 "a::child": "ignored", "a::flaky": "failed"})

    def test_complete_results_separate_failures_outside_the_candidates(self):
        phases = {
            "shared": {"exitCode": 101, "targets": [target("mon-core", {"core::fails": "failed"})]},
            "quick": {"exitCode": 0, "targets": [target("mon-desktop", {"desktop::passes": "passed"})]},
        }
        report = shadow.combined_report(planned("mon-core", "mon-desktop"), phases, "2" * 40, "Windows")
        self.assertTrue(report["comparable"])
        self.assertEqual(report["outsideCandidateFailures"],
                         [{"package": "mon-core", "target": "mon_core", "test": "core::fails"}])
        self.assertEqual([item["candidate"] for item in phases["shared"]["targets"]], [False])
        self.assertEqual(phases["shared"]["targets"][0]["counts"], {"failed": 1})

    def test_a_crash_outside_the_candidates_is_not_lost_without_a_test_name(self):
        phases = {"shared": {"exitCode": 139, "targets": [
            target("mon-core", {}, completed=False, exitCode=139)]}, "quick": None}
        report = shadow.combined_report(planned("mon-core"), phases, "2" * 40, "macOS")
        self.assertFalse(report["comparable"])
        self.assertEqual(report["outsideCandidateFailures"],
                         [{"package": "mon-core", "target": "mon_core", "test": None}])

    def test_missing_unexpected_duplicated_or_mismatched_runs_are_not_comparable(self):
        core, desktop = target("mon-core", {}), target("mon-desktop", {})

        def compare(shared, quick, sha="2" * 40, plan=None):
            return shadow.combined_report(
                plan or planned("mon-core", "mon-desktop"),
                {"shared": shared and {"exitCode": 0, "targets": [dict(item) for item in shared]},
                 "quick": quick and {"exitCode": 0, "targets": [dict(item) for item in quick]}}, sha, "Windows")
        self.assertTrue(compare([core], [desktop])["comparable"])
        self.assertEqual(compare([core], [])["comparable"], False)
        self.assertEqual(compare([core], None)["comparable"], False)
        self.assertEqual(compare([core, core], [desktop])["comparable"], False)
        self.assertEqual(compare([core], [desktop, target("mon-new", {})])["unexpectedTargets"],
                         [("mon-new", "mon_new", ("lib",))])
        self.assertEqual(compare([], [desktop])["missingTargets"], [("mon-core", "mon_core", ("lib",))])
        self.assertFalse(compare([core], [{**desktop, "completed": False}])["comparable"])
        self.assertFalse(compare([core], [desktop], sha="3" * 40)["comparable"])
        uncertain = compare([core], [desktop], plan={**PLAN, "selection": "all", "candidatePackages": []})
        self.assertFalse(uncertain["comparable"])
        self.assertEqual(uncertain["outsideCandidateFailures"], [])

    def test_finish_writes_the_report_and_summary_and_never_raises(self):
        with tempfile.TemporaryDirectory() as temporary, chdir(temporary):
            root = Path(temporary)
            shadow.write_report(shadow.WORK / "shared.json", {"exitCode": 0, "targets": []})
            shadow.write_report(shadow.WORK / "quick.json", {"exitCode": 0, "targets": [
                target("mon-desktop", {"a": "passed", "b": "heavy"})]})
            summary = root / "summary"
            with patch.dict(os.environ, {"MON_RUST_SHADOW_PLAN": json.dumps(planned("mon-desktop")),
                                         "GITHUB_STEP_SUMMARY": str(summary), "RUNNER_OS": "Windows"}), \
                    patch.object(shadow.subprocess, "check_output", return_value="2" * 40 + "\n"):
                shadow.finish()
            report = json.loads(shadow.RESULTS.read_text(encoding="utf-8"))
            self.assertEqual((report["os"], report["comparable"]), ("Windows", True))
            text = summary.read_text(encoding="utf-8")
            self.assertIn("| mon-desktop | yes | 1 | 0 | 0 | 1 | 0 |", text)
            self.assertIn("Every planned target ran its quick tests", text)
            shadow.RESULTS.unlink()
            for broken in ("", "not json", "[]", "{}"):
                with self.subTest(plan=broken), redirect_stderr(io.StringIO()), \
                        patch.dict(os.environ, {"MON_RUST_SHADOW_PLAN": broken}):
                    self.assertEqual(shadow.main(["finish"]), 0)

    def test_shared_command_is_untouched_without_a_plan(self):
        with tempfile.TemporaryDirectory() as temporary, chdir(temporary), \
                patch.dict(os.environ, {"MON_RUST_SHADOW_PLAN": ""}), \
                patch.object(shadow.subprocess, "call", return_value=7) as call:
            command = ["cargo", "test", "--lib", "--", "--skip", "name"]
            self.assertEqual(shadow.main(["shared", *command]), 7)
            call.assert_called_once_with(command)
            self.assertFalse(shadow.WORK.exists())


@unittest.skipUnless(shutil.which("cargo") and shutil.which("rustc"), "real Cargo fixture requires Rust")
class RealCargoTests(unittest.TestCase):
    """A synthetic workspace with an intentional failure, built and run by the installed Cargo."""

    @classmethod
    def setUpClass(cls):
        temporary = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temporary.cleanup)
        cls.root = Path(temporary.name).resolve()

        def write(name, content):
            path = cls.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")

        write("Cargo.toml", '[workspace]\nresolver = "2"\n'
                            'members = ["app/src-tauri", "crates/mon-core", "crates/mon-storage"]\n')
        for folder, name, library in (("app/src-tauri", "mon-desktop", "mon_desktop_lib"),
                                      ("crates/mon-core", "mon-core", "mon_core"),
                                      ("crates/mon-storage", "mon-storage", "mon_storage")):
            write(f"{folder}/Cargo.toml", f'[package]\nname = "{name}"\nversion = "0.0.0"\nedition = "2021"\n'
                                          f'[features]\nextra = []\n[lib]\nname = "{library}"\n')
        write("crates/mon-core/src/lib.rs", """
#[cfg(test)]
mod tests {
    #[test] fn passes() { println!("{{\\"printed\\": true}}"); }
    #[test] fn intentional() { assert!(std::env::var_os("MON_FIXTURE_FAIL").is_none()); }
    #[test] #[should_panic] fn panics() { panic!(); }
}
""")
        write("crates/mon-storage/src/lib.rs", """
#[cfg(test)]
mod tests {
    #[test] fn passes() {}
    #[test] #[ignore] fn child() {}
    #[test] fn parent() {
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "tests::child"]).status().unwrap().success());
    }
}
""")
        write("app/src-tauri/src/lib.rs", """
#[cfg(test)]
mod bootstrap { mod placement { mod history { mod tests {
    #[test] fn heavy() { panic!("heavy tests stay out of quick"); }
} } } }
#[cfg(test)]
mod tests {
    #[test] fn passes() {}
    #[test] fn intentional() { assert!(std::env::var_os("MON_FIXTURE_FAIL").is_none()); }
}
""")
        subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=cls.root, check=True,
                       capture_output=True)

    def environment(self, fail=False):
        shutil.rmtree(self.root / shadow.WORK, ignore_errors=True)
        values = {"MON_RUST_SHADOW_PLAN": json.dumps(PLAN),
                  "CARGO_TARGET_DIR": str(self.root / "target")}
        if fail:
            values["MON_FIXTURE_FAIL"] = "1"
        context = patch.dict(os.environ, values)
        context.start()
        self.addCleanup(context.stop)
        if not fail:
            os.environ.pop("MON_FIXTURE_FAIL", None)

    def phase(self, name):
        value = json.loads((self.root / shadow.WORK / f"{name}.json").read_text(encoding="utf-8"))
        return value["exitCode"], {item["package"]: item for item in value["targets"]}

    def run_quietly(self, action):
        # Forwarded test output goes to a file so it stays inspectable.
        log = self.root / "forwarded.log"
        with open(log, "w", encoding="utf-8") as stream, redirect_stdout(stream), redirect_stderr(stream):
            code = action()
        return code, log.read_text(encoding="utf-8", errors="replace")

    def shared(self):
        with chdir(self.root):
            return self.run_quietly(lambda: shadow.main(
                ["shared", "cargo", "test", "--workspace", "--exclude", "mon-desktop", "--locked",
                 "--offline", "--lib", "--", "--skip", "nothing::matches"]))

    def test_shared_run_records_every_library_with_its_features_and_results(self):
        self.environment()
        code, output = self.shared()
        self.assertEqual(code, 0, output)
        exit_code, targets = self.phase("shared")
        self.assertEqual((exit_code, set(targets)), (0, {"mon-core", "mon-storage"}))
        self.assertEqual(targets["mon-core"]["tests"],
                         {"tests::passes": "passed", "tests::intentional": "passed", "tests::panics": "passed"})
        self.assertEqual(targets["mon-storage"]["tests"],
                         {"tests::passes": "passed", "tests::parent": "passed", "tests::child": "ignored"})
        self.assertEqual(targets["mon-core"]["target"], "mon_core")
        self.assertEqual(targets["mon-core"]["features"], [])
        self.assertTrue(all(item["completed"] for item in targets.values()))
        self.assertIn("test result:", output)
        self.assertNotIn('"reason":"compiler-artifact"', output)

    def test_shared_intentional_failure_keeps_the_cargo_exit_code_and_name(self):
        self.environment(fail=True)
        code, output = self.shared()
        self.assertEqual(code, 101, output)
        exit_code, targets = self.phase("shared")
        self.assertEqual(exit_code, 101)
        self.assertEqual(targets["mon-core"]["tests"]["tests::intentional"], "failed")
        self.assertIn("intentional", output)

    def quick(self):
        return self.run_quietly(lambda: native.run_native_tests(self.root, suite="quick", processes=2,
                                                                threads=2))

    def test_quick_run_records_heavy_exclusions_and_every_library_result(self):
        self.environment()
        code, output = self.quick()
        self.assertEqual(code, 0, output)
        exit_code, targets = self.phase("quick")
        self.assertEqual((exit_code, set(targets)), (0, {"mon-desktop", "mon-storage"}))
        self.assertEqual(targets["mon-desktop"]["tests"],
                         {"tests::passes": "passed", "tests::intentional": "passed", HEAVY + "heavy": "heavy"})
        self.assertEqual(targets["mon-desktop"]["heavy"], {HEAVY + "heavy": HEAVY})
        self.assertEqual(targets["mon-storage"]["tests"]["tests::child"], "ignored")
        self.assertTrue(all(item["completed"] and item["exitCode"] == 0 for item in targets.values()))
        self.assertIn("test tests::passes ... ok", output)

    def test_quick_intentional_failure_still_fails_the_run_and_is_recorded(self):
        self.environment(fail=True)
        code, output = self.quick()
        self.assertEqual(code, 101, output)
        exit_code, targets = self.phase("quick")
        self.assertEqual(exit_code, 101)
        self.assertEqual(targets["mon-desktop"]["tests"]["tests::intentional"], "failed")
        self.assertEqual(targets["mon-desktop"]["exitCode"], 101)
        self.assertTrue(targets["mon-storage"]["completed"])

    def test_quick_run_without_a_plan_writes_no_shadow_record(self):
        self.environment()
        os.environ["MON_RUST_SHADOW_PLAN"] = ""
        code, output = self.quick()
        self.assertEqual(code, 0, output)
        self.assertFalse((self.root / shadow.WORK).exists())


if __name__ == "__main__":
    unittest.main()
