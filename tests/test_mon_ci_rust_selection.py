"""The quick run follows a PR's Rust plan, on a synthetic workspace built and run by the installed Cargo and nextest."""
from contextlib import redirect_stderr, redirect_stdout
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import mon_ci_native_tests as native

HEAVY = "bootstrap::placement::history::tests::"
# The committed exact-name rule for a library outside the classified packages.
SHARED_HEAVY = ("recording_segments::tests::"
                "four_hour_raw_prefix_exceeds_legacy_chunk_count_without_unbounded_descriptors")
SHA = "a" * 40
EVERY_QUICK_TEST = {
    ("mon-core", "tests::passes"), ("mon-core", "tests::intentional"), ("mon-core", "tests::panics"),
    ("mon-desktop", "tests::passes"), ("mon-desktop", "tests::intentional"),
    ("mon-desktop", "outer::" + HEAVY + "kept"),
    ("mon-storage", "tests::passes"), ("mon-storage", "tests::parent"),
}


def nextest_available():
    try:
        native.require_nextest(ROOT)
    except (OSError, ValueError):
        return False
    return True


@unittest.skipUnless(shutil.which("cargo") and shutil.which("rustc"), "real Cargo fixture requires Rust")
class RealCargoTests(unittest.TestCase):
    """Intentional failures show which packages a run really executes."""

    @classmethod
    def setUpClass(cls):
        if not nextest_available():
            # CI installs the pinned nextest; a missing install must not skip silently there.
            if os.environ.get("CI"):
                raise AssertionError("cargo-nextest is required in CI")
            raise unittest.SkipTest("real nextest fixture requires cargo-nextest (docs/guides/testing.md)")
        temporary = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temporary.cleanup)
        cls.root = Path(temporary.name).resolve()

        def write(name, content):
            path = cls.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")

        write("Cargo.toml", '[workspace]\nresolver = "2"\n'
                            'members = ["app/src-tauri", "crates/mon-core", "crates/mon-storage"]\n')
        # The committed configuration, so priority overrides and the report path are exercised.
        write(".config/nextest.toml", (ROOT / ".config/nextest.toml").read_text(encoding="utf-8"))
        for folder, name, library in (("app/src-tauri", "mon-desktop", "mon_desktop_lib"),
                                      ("crates/mon-core", "mon-core", "mon_core"),
                                      ("crates/mon-storage", "mon-storage", "mon_storage")):
            write(f"{folder}/Cargo.toml", f'[package]\nname = "{name}"\nversion = "0.0.0"\nedition = "2021"\n'
                                          f'[features]\nextra = []\n[lib]\nname = "{library}"\n')
        write("crates/mon-core/src/lib.rs", """
#[cfg(test)]
mod tests {
    #[test] fn passes() {}
    #[test] fn intentional() { assert!(std::env::var_os("MON_FIXTURE_FAIL").is_none()); }
    #[test] #[should_panic] fn panics() { panic!(); }
}
#[cfg(test)]
mod recording_segments { mod tests {
    #[test] fn four_hour_raw_prefix_exceeds_legacy_chunk_count_without_unbounded_descriptors() {
        assert!(std::env::var_os("MON_FIXTURE_HEAVY").is_some(), "heavy tests stay out of quick");
    }
} }
""")
        fixtures = "\n".join(f"    #[test] #[ignore] fn {name.rsplit('::', 1)[1]}() {{}}"
                             for name in native.SWIFT_FIXTURES)
        write("crates/mon-storage/src/lib.rs", """
#[cfg(test)]
mod tests {
    #[test] fn passes() {}
    #[test] #[ignore] fn child() { println!("child ran"); }
    #[test] fn parent() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "tests::child", "--nocapture"]).output().unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("child ran"));
    }
}
#[cfg(test)]
mod storage { mod swift_capture {
""" + fixtures + """
} }
""")
        write("app/src-tauri/src/lib.rs", """
#[cfg(test)]
mod bootstrap { mod placement { mod history { mod tests {
    #[test] fn heavy() { assert!(std::env::var_os("MON_FIXTURE_HEAVY").is_some(), "heavy tests stay out of quick"); }
} } } }
// A rule prefix is anchored: the same path below another module stays in quick.
#[cfg(test)]
mod outer { mod bootstrap { mod placement { mod history { mod tests {
    #[test] fn kept() {}
} } } } }
#[cfg(test)]
mod tests {
    #[test] fn passes() {}
    #[test] fn intentional() { assert!(std::env::var_os("MON_FIXTURE_FAIL").is_none()); }
}
""")
        subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=cls.root, check=True,
                       capture_output=True)

    def environment(self, fail=False):
        values = {"CARGO_TERM_COLOR": "never", "CARGO_TARGET_DIR": str(self.root / "target"),
                  "MON_RUST_SELECTION": ""}
        if fail:
            values["MON_FIXTURE_FAIL"] = "1"
        context = patch.dict(os.environ, values)
        context.start()
        self.addCleanup(context.stop)
        if not fail:
            os.environ.pop("MON_FIXTURE_FAIL", None)

    def plan(self, *packages, **values):
        return json.dumps({"selection": "candidates", "candidatePackages": list(packages),
                           "reason": "fixture", "sourceSha": SHA, **values})

    def run_quietly(self, action):
        # Child processes write to the inherited descriptors, so redirect those too.
        log = self.root / "forwarded.log"
        with open(log, "w", encoding="utf-8") as stream:
            sys.stdout.flush()
            sys.stderr.flush()
            saved = os.dup(1), os.dup(2)
            try:
                os.dup2(stream.fileno(), 1)
                os.dup2(stream.fileno(), 2)
                with redirect_stdout(stream), redirect_stderr(stream):
                    code = action()
            finally:
                os.dup2(saved[0], 1)
                os.dup2(saved[1], 2)
                for descriptor in saved:
                    os.close(descriptor)
        return code, log.read_text(encoding="utf-8", errors="replace")

    def native_run(self, **options):
        return self.run_quietly(lambda: native.run_native_tests(self.root, threads=2, **options))

    def cases(self, report, name="tests"):
        path = report.parent / f"junit/{name}.xml"
        return {(suite.get("name"), case.get("name")) for suite in ElementTree.parse(path).iter("testsuite")
                for case in suite.iter("testcase")}

    def test_quick_run_covers_every_library_and_leaves_the_heavy_tests_out(self):
        self.environment()
        fresh = tempfile.TemporaryDirectory()
        self.addCleanup(fresh.cleanup)
        report = self.root / "reports/quick.json"
        with patch.dict(os.environ, {"CARGO_TARGET_DIR": fresh.name}):
            code, output = self.native_run(suite="quick", timings_json=report)
        self.assertEqual(code, 0, output)
        # One build covers every workspace library, not only the classified ones.
        self.assertEqual(self.cases(report), EVERY_QUICK_TEST)
        self.assertFalse(json.loads(report.read_text())["rustSelection"]["narrowed"])
        # The run reuses the one Cargo build: nextest must not compile anything again.
        self.assertEqual(output.count("Compiling mon-desktop"), 1, output)

    def test_quick_intentional_failure_still_fails_the_run_without_stopping_the_others(self):
        self.environment(fail=True)
        report = self.root / "reports/failed.json"
        code, output = self.native_run(suite="quick", timings_json=report)
        self.assertEqual(code, 100, output)
        # No fail-fast: every test, including the other library's, still ran.
        self.assertEqual(self.cases(report), EVERY_QUICK_TEST)
        self.assertIn("FAIL", output)

    def test_a_pr_plan_runs_only_its_packages_so_a_failure_elsewhere_waits_for_main(self):
        self.environment(fail=True)
        report = self.root / "reports/planned.json"
        with patch.dict(os.environ, {"MON_RUST_SELECTION": self.plan("mon-storage")}), \
                patch.object(native, "head_sha", return_value=SHA):
            code, output = self.native_run(suite="quick", timings_json=report)
        # mon-core and mon-desktop would fail here, but their tests are not part of the plan.
        self.assertEqual(code, 0, output)
        self.assertEqual(self.cases(report), {("mon-storage", "tests::passes"), ("mon-storage", "tests::parent")})
        self.assertEqual(json.loads(report.read_text())["rustSelection"],
                         {"narrowed": True, "packages": ["mon-storage"], "reason": "fixture"})

    def test_a_plan_for_another_commit_runs_every_package(self):
        self.environment(fail=True)
        with patch.dict(os.environ, {"MON_RUST_SELECTION": self.plan("mon-storage")}), \
                patch.object(native, "head_sha", return_value="b" * 40):
            code, output = self.native_run(suite="quick")
        self.assertEqual(code, 100, output)
        self.assertIn("Running every package: the plan was made for another commit", output)

    def test_a_plan_whose_packages_have_no_quick_tests_passes(self):
        self.environment()
        report = self.root / "reports/testless.json"
        # A plan may name a package whose quick tests are all heavy or ignored: nothing runs, and that passes.
        with patch.dict(os.environ, {"MON_RUST_SELECTION": self.plan("mon-storage")}), \
                patch.object(native, "head_sha", return_value=SHA), \
                patch.object(native.suites_module(), "heavy_rules", return_value=[
                    {"prefix": "tests::", "reason": "fixture"}, {"prefix": "storage::", "reason": "fixture"}]):
            code, output = self.native_run(suite="quick", timings_json=report)
        self.assertEqual(code, 0, output)

    def test_heavy_runs_only_the_declared_tests(self):
        self.environment()
        report = self.root / "reports/heavy.json"
        with patch.dict(os.environ, {"MON_FIXTURE_HEAVY": "1"}):
            code, output = self.native_run(suite="heavy", timings_json=report)
        self.assertEqual(code, 0, output)
        self.assertEqual({name for _, name in self.cases(report)}, {HEAVY + "heavy", SHARED_HEAVY})

    def test_full_runs_both_suites_and_then_the_ignored_swift_fixtures(self):
        self.environment()
        report = self.root / "reports/full.json"
        with patch.dict(os.environ, {"MON_FIXTURE_HEAVY": "1"}):
            code, output = self.native_run(suite="full", swift_fixture=True, timings_json=report)
        self.assertEqual(code, 0, output)
        value = json.loads(report.read_text())
        self.assertEqual(value["junitReports"], ["junit/tests.xml", "junit/swift.xml"])
        names = {name for _, name in self.cases(report)}
        self.assertIn(HEAVY + "heavy", names)
        self.assertNotIn("tests::child", names)
        self.assertEqual({name for _, name in self.cases(report, "swift")}, set(native.SWIFT_FIXTURES))


if __name__ == "__main__":
    unittest.main()
