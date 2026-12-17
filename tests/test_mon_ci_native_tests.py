import importlib.util
import io
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib
from types import SimpleNamespace
import unittest
from contextlib import redirect_stderr, redirect_stdout
from unittest.mock import MagicMock, patch

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("mon_ci_native_tests", ROOT / "tools/mon_ci_native_tests.py")
native = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(native)

NEXTEST = ["cargo", "nextest"]
HEAVY = "bootstrap::placement::history::tests::heavy"


class NativeCiTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.manifest = self.root / "Cargo.toml"
        self.manifest.write_text("[workspace]\n", encoding="utf-8")
        (self.root / ".config").mkdir()
        shutil.copy2(ROOT / ".config/nextest.toml", self.root / ".config/nextest.toml")
        for folder, name in (("app/src-tauri", "mon-desktop"), ("crates/mon-storage", "mon-storage"),
                             ("crates/mon-integration-tests", "mon-integration-tests")):
            self.package(folder, name)
        self.executable = self.root / "target with spaces/debug/build/mon-desktop/0123456789abcdef/out/test binary.exe"
        self.executable.parent.mkdir(parents=True)
        self.executable.write_bytes(b"synthetic executable; never launched")
        self.junit = self.root / "app/src-tauri/target/nextest/ci/junit.xml"
        self.original_require_nextest = native.require_nextest
        require = patch.object(native, "require_nextest")
        self.require = require.start()
        self.addCleanup(require.stop)
        # Windows may spawn a process to resolve uname on its first call.
        # Keep host diagnostics independent of the mocked Cargo/test processes.
        host = patch.object(native.platform, "uname", return_value=SimpleNamespace(
            system="TestOS", release="test-release", machine="test-machine"))
        host.start()
        self.addCleanup(host.stop)
        self.original_diagnostic_context = native.diagnostic_context
        context = patch.object(native, "diagnostic_context", return_value={"rustc": "fixture rustc"})
        context.start()
        self.addCleanup(context.stop)
        self.calls = []
        self.codes = {}
        self.tests = {
            "mon-desktop": {"regular::passes": False, HEAVY: False},
            "mon-storage": {"regular::passes": False, "regular::child": True,
                            **{name: True for name in native.SWIFT_FIXTURES}},
            "mon-integration-tests": {"regular::passes": False},
        }
        self.listing_override = lambda listing: listing

    def package(self, folder, name):
        (self.root / folder).mkdir(parents=True, exist_ok=True)
        (self.root / folder / "Cargo.toml").write_text(f"[package]\nname = '{name}'\n", encoding="utf-8")

    def listing(self, command):
        """Answer a list command the way nextest applies the same filterset."""
        filterset = command[command.index("--filterset") + 1] if "--filterset" in command else None
        ignored_only = "--run-ignored" in command
        restricted = set(re.findall(r"package\(=([\w-]+)\)", filterset or ""))
        suites = {}
        for package, tests in self.tests.items():
            cases = {}
            for name, ignored in tests.items():
                if ignored_only:
                    matched = ignored and filterset is not None and f"test(={name})" in filterset
                elif ignored:
                    matched = False
                elif filterset is None:
                    matched = True
                else:
                    heavy = name == HEAVY
                    matched = not heavy if "not (kind(lib)" in filterset else heavy
                    matched = matched and (not restricted or package in restricted)
                cases[name] = {"ignored": ignored,
                               "filter-match": {"status": "matches" if matched else "mismatch"}}
            suites[package] = {"binary-id": package, "package-name": package, "kind": "lib",
                               "binary-path": str(self.executable), "testcases": cases}
        return self.listing_override({"rust-suites": suites})

    def run_command(self, command, **options):
        self.calls.append((command, options))
        if command[1] == "test":
            return subprocess.CompletedProcess(command, self.codes.get("doc", 0))
        if command[2] == "list":
            return subprocess.CompletedProcess(command, 0, json.dumps(self.listing(command)))
        key = "swift" if "--run-ignored" in command else "tests"
        return subprocess.CompletedProcess(command, self.codes.get(key, 0))

    def cargo(self, messages=(), code=0):
        child = MagicMock()
        child.__enter__.return_value = child
        child.stdout = io.StringIO("".join(json.dumps(message) + "\n" for message in messages))
        child.wait.return_value = code
        return patch.object(native.subprocess, "Popen", return_value=child)

    def run_native(self, **options):
        output = io.StringIO()
        with patch.object(native.subprocess, "run", side_effect=self.run_command), redirect_stdout(output):
            code = native.run_native_tests(self.root, **options)
        self.output = output.getvalue()
        return code

    def commands(self, action=None):
        return [command for command, _ in self.calls
                if action is None or command[1:3] == ["nextest", action]]

    def selection(self, lib=True):
        return ["--manifest-path", str(self.manifest), "--locked", "--workspace", *(["--lib"] if lib else [])]

    def test_builds_the_whole_workspace_once_and_runs_nextest_on_the_same_targets(self):
        with self.cargo() as cargo:
            self.assertEqual(self.run_native(suite="quick", threads=8), 0)
        selected = self.selection()
        cargo.assert_called_once_with(
            ["cargo", "test", *selected, "--timings", "--no-run", "--message-format=json"],
            cwd=self.root, stdout=subprocess.PIPE, text=True, encoding="utf-8", errors="replace")
        quick = native.suites_module().filterset("quick")
        self.assertEqual(self.commands(), [
            [*NEXTEST, "list", *selected, "--profile", "ci", "--message-format", "json",
             "--filterset", quick],
            [*NEXTEST, "run", *selected, "--profile", "ci", "--test-threads", "8",
             "--filterset", quick],
        ])
        self.assertTrue(all(options["cwd"] == self.root for _, options in self.calls))
        self.assertIn("[rust-tests] suite=quick: 1 of 2 inventoried tests in mon-desktop "
                      "(ignored tests retain libtest policy)", self.output)
        self.assertIn("4 of 4 inventoried tests in mon-storage", self.output)

    def plan(self, **values):
        return json.dumps({"selection": "candidates", "candidatePackages": ["mon-storage"],
                           "reason": "fixture", "sourceSha": "a" * 40, **values})

    def run_planned(self, plan, *, sha="a" * 40, **options):
        with patch.dict(os.environ, {"MON_RUST_SELECTION": plan}), \
                patch.object(native, "head_sha", return_value=sha), self.cargo():
            return self.run_native(suite="quick", threads=8, **options)

    def test_a_pr_plan_lists_and_runs_only_the_candidate_packages_from_the_same_build(self):
        report = self.root / "output/rust-tests/plan.json"
        self.assertEqual(self.run_planned(self.plan(), timings_json=report), 0)
        selected = self.selection()
        quick = native.suites_module().filterset("quick")
        narrowed = f"({quick}) & (package(=mon-storage))"
        self.assertEqual(self.commands(), [
            [*NEXTEST, "list", *selected, "--profile", "ci", "--message-format", "json", "--filterset", quick],
            [*NEXTEST, "list", *selected, "--profile", "ci", "--message-format", "json", "--filterset", narrowed],
            [*NEXTEST, "run", *selected, "--profile", "ci", "--test-threads", "8", "--filterset", narrowed,
             "--no-tests", "pass"],
        ])
        self.assertIn("suite=quick: 0 of 2 inventoried tests in mon-desktop", self.output)
        self.assertIn("suite=quick: 4 of 4 inventoried tests in mon-storage", self.output)
        metrics = json.loads(report.read_text())
        self.assertEqual(metrics["rustSelection"], {"narrowed": True, "packages": ["mon-storage"],
                                                    "reason": "fixture"})

    def test_a_plan_that_cannot_be_trusted_runs_every_package(self):
        cases = {
            "another commit": (self.plan(), {"sha": "b" * 40}),
            "no narrower selection": (self.plan(selection="all", reason="Shared configuration changed"), {}),
            "not valid JSON": ("{broken", {}),
            "no candidates": (self.plan(candidatePackages=[]), {}),
            "candidate that is not a workspace library": (self.plan(candidatePackages=["mon-gone"]), {}),
        }
        for label, (plan, options) in cases.items():
            self.calls = []
            with self.subTest(label=label):
                self.assertEqual(self.run_planned(plan, timings_json=self.root / "plan.json", **options), 0)
                self.assertEqual(len(self.commands("list")), 1)
                self.assertNotIn("package(=", " ".join(self.commands("run")[0]))
                self.assertNotIn("--no-tests", self.commands("run")[0])
                self.assertIn("Running every package", self.output)
                self.assertFalse(json.loads((self.root / "plan.json").read_text())["rustSelection"]["narrowed"])

    def test_only_the_quick_suite_follows_a_plan(self):
        for suite in ("heavy", "full", "helper"):
            self.calls = []
            if suite == "helper":
                self.helper_inventory()
            with self.subTest(suite=suite), patch.dict(os.environ, {"MON_RUST_SELECTION": self.plan()}), \
                    patch.object(native, "head_sha", return_value="a" * 40), self.cargo():
                self.assertEqual(self.run_native(suite=suite), 0)
                self.assertNotIn("package(=", " ".join(self.commands("run")[0]))

    def test_a_candidate_without_tests_passes_instead_of_failing_on_no_tests(self):
        self.tests["mon-integration-tests"] = {}
        self.assertEqual(self.run_planned(self.plan(candidatePackages=["mon-integration-tests"])), 0)
        self.assertEqual(self.commands("run")[0][-2:], ["--no-tests", "pass"])

    def test_a_narrowed_nextest_selection_that_differs_from_the_plan_never_runs(self):
        def select_everything(listing):
            for suite in listing["rust-suites"].values():
                for case in suite["testcases"].values():
                    if not case["ignored"]:
                        case["filter-match"]["status"] = "matches"
            return listing
        self.listing_override = select_everything
        with self.assertRaisesRegex(ValueError, "differs from the declared"):
            self.run_planned(self.plan())
        self.assertEqual(self.commands("run"), [])

    def test_a_plan_summary_names_the_packages_that_ran(self):
        summary = self.root / "summary.md"
        with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary), "RUNNER_OS": "Windows"}):
            self.assertEqual(self.run_planned(self.plan()), 0)
        text = summary.read_text(encoding="utf-8")
        self.assertIn("### Rust quick tests — Windows", text)
        self.assertIn("`mon-storage`", text)
        self.assertIn("main", text)

    def test_full_suite_runs_without_a_filterset_and_leaves_threads_to_nextest(self):
        with self.cargo():
            self.assertEqual(self.run_native(), 0)
        for command in self.commands():
            self.assertNotIn("--filterset", command)
            self.assertNotIn("--test-threads", command)

    def helper_inventory(self):
        """A desktop library that holds every committed helper-only test, one resource test and a quick test."""
        suites = native.suites_module()
        helper = [rule["name"] for rule in suites.helper_rules()]
        resource = "windows_integration_tests::windows_bundled_model_catalog_is_complete_and_target_bound"
        self.tests["mon-desktop"] = {"regular::passes": False, resource: False,
                                     **{name: False for name in helper}}
        def match_helper(listing):
            for package, suite in listing["rust-suites"].items():
                for name, case in suite["testcases"].items():
                    selected = package == "mon-desktop" and name in helper
                    case["filter-match"]["status"] = "matches" if selected else "mismatch"
            return listing
        self.listing_override = match_helper
        return helper, resource

    def test_helper_suite_runs_only_the_helper_only_tests_from_the_quick_build(self):
        helper, resource = self.helper_inventory()
        with self.cargo() as cargo:
            self.assertEqual(self.run_native(suite="helper", threads=8), 0)
        # The same workspace library build as quick; helper never adds doc tests or other targets.
        cargo.assert_called_once_with(
            ["cargo", "test", *self.selection(), "--timings", "--no-run", "--message-format=json"],
            cwd=self.root, stdout=subprocess.PIPE, text=True, encoding="utf-8", errors="replace")
        selected = self.selection()
        filterset = native.suites_module().filterset("helper")
        self.assertEqual(self.commands(), [
            [*NEXTEST, "list", *selected, "--profile", "ci", "--message-format", "json", "--filterset", filterset],
            [*NEXTEST, "run", *selected, "--profile", "ci", "--test-threads", "8", "--filterset", filterset],
        ])
        self.assertIn(f"[rust-tests] suite=helper: {len(helper)} of {len(helper) + 2} inventoried tests "
                      "in mon-desktop (ignored tests retain libtest policy)", self.output)
        self.assertIn("suite=helper: 0 of 4 inventoried tests in mon-storage", self.output)
        for name in helper:
            self.assertIn(f"[rust-tests] helper test: mon-desktop {name}", self.output)
        self.assertNotIn(resource, self.output)
        # Even with every target, helper adds no desktop doc tests.
        self.calls = []
        with self.cargo():
            self.assertEqual(self.run_native(suite="helper", all_targets=True), 0)
        self.assertFalse([command for command in self.commands() if "--doc" in command])

    def test_helper_suite_stops_when_a_helper_only_test_no_longer_exists_or_the_selection_differs(self):
        helper, resource = self.helper_inventory()
        # A renamed test must not quietly drop out of the pull request run.
        renamed = self.tests["mon-desktop"]
        renamed[helper[0] + "_renamed"] = renamed.pop(helper[0])
        with self.cargo(), self.assertRaisesRegex(ValueError, "match no test"):
            self.run_native(suite="helper")
        self.assertEqual(self.commands("run"), [])
        # Selecting a resource test, or leaving out a helper-only test, is refused before running.
        self.tests["mon-desktop"] = {"regular::passes": False, resource: False, **{name: False for name in helper}}
        base = self.listing_override
        for change in ({resource: "matches"}, {helper[0]: "mismatch"}):
            def select(listing, change=change):
                listing = base(listing)
                for name, status in change.items():
                    listing["rust-suites"]["mon-desktop"]["testcases"][name]["filter-match"]["status"] = status
                return listing
            self.listing_override, self.calls = select, []
            with self.subTest(change=change), self.cargo(), self.assertRaisesRegex(ValueError, "differs from the declared"):
                self.run_native(suite="helper")
            self.assertEqual(self.commands("run"), [])

    def test_a_test_binary_rewritten_after_the_build_is_reported_without_failing(self):
        report = self.root / "diagnostics/rust-tests.json"
        message = {"reason": "compiler-artifact", "profile": {"test": True},
                   "executable": str(self.executable)}
        built_ns = self.executable.stat().st_mtime_ns
        for rewrite, expected in ((False, []), (True, ["test binary.exe"])):
            def run(command, *, rewrite=rewrite, **options):
                if rewrite and command[2] == "list":
                    os.utime(self.executable, ns=(built_ns, built_ns + 1_000_000_000))
                return self.run_command(command, **options)
            output = io.StringIO()
            with self.subTest(rewrite=rewrite), self.cargo([message]), redirect_stdout(output), \
                    patch.object(native.subprocess, "run", side_effect=run):
                self.assertEqual(native.run_native_tests(self.root, timings_json=report), 0)
                self.assertEqual(json.loads(report.read_text())["rebuiltAfterBuild"], expected)
                self.assertEqual("::warning::" in output.getvalue(), rewrite)

    def test_build_failure_preserves_exit_code_and_never_lists_or_runs_tests(self):
        with self.cargo(code=101):
            self.assertEqual(self.run_native(swift_fixture=True), 101)
        self.assertEqual(self.calls, [])

    def test_a_nextest_selection_that_differs_from_the_declared_suite_never_runs(self):
        def select_everything(listing):
            for suite in listing["rust-suites"].values():
                for case in suite["testcases"].values():
                    if not case["ignored"]:
                        case["filter-match"]["status"] = "matches"
            return listing
        self.listing_override = select_everything
        for mode in ("quick", "heavy"):
            self.calls = []
            with self.subTest(mode=mode), self.cargo():
                if mode == "heavy":
                    self.listing_override = select_everything
                with self.assertRaisesRegex(ValueError, "differs from the declared"):
                    self.run_native(suite=mode)
                self.assertEqual(self.commands("run"), [])

    def test_a_missing_or_duplicated_package_library_never_runs(self):
        def drop(listing):
            del listing["rust-suites"]["mon-storage"]
            return listing
        def duplicate(listing):
            listing["rust-suites"]["again"] = dict(listing["rust-suites"]["mon-storage"], **{"binary-id": "again"})
            return listing
        for change in (drop, duplicate):
            self.calls, self.listing_override = [], change
            with self.subTest(change=change.__name__), self.cargo():
                with self.assertRaisesRegex(ValueError, "expected one mon-storage library"):
                    self.run_native(suite="quick")
                self.assertEqual(self.commands("run"), [])

    def test_test_failure_preserves_exit_code_and_skips_the_swift_fixture(self):
        self.codes["tests"] = 100
        with self.cargo():
            self.assertEqual(self.run_native(swift_fixture=True), 100)
        self.assertEqual(len(self.commands("run")), 1)

    def test_swift_fixture_runs_exactly_the_two_ignored_storage_tests_from_the_same_build(self):
        with self.cargo() as cargo:
            self.assertEqual(self.run_native(swift_fixture=True, threads=4), 0)
        cargo.assert_called_once()
        selected = self.selection()
        names = " | ".join(f"test(={name})" for name in native.SWIFT_FIXTURES)
        arguments = ["--run-ignored", "only", "--filterset", f"package(mon-storage) & ({names})"]
        self.assertEqual(self.commands()[2:], [
            [*NEXTEST, "list", *selected, "--profile", "ci", "--message-format", "json", *arguments],
            [*NEXTEST, "run", *selected, "--profile", "ci", "--test-threads", "4", *arguments],
        ])

    def test_a_missing_swift_fixture_is_not_reported_as_a_pass(self):
        del self.tests["mon-storage"][native.SWIFT_FIXTURES[0]]
        with self.cargo():
            with self.assertRaisesRegex(ValueError, "Swift fixture filters"):
                self.run_native(swift_fixture=True)
        self.assertEqual(len(self.commands("run")), 1)

    def test_swift_fixture_failure_preserves_exit_code(self):
        self.codes["swift"] = 100
        with self.cargo():
            self.assertEqual(self.run_native(swift_fixture=True), 100)

    def test_all_targets_keeps_binary_targets_and_the_desktop_doc_tests(self):
        with self.cargo() as cargo:
            self.assertEqual(self.run_native(suite="quick", all_targets=True), 0)
        self.assertNotIn("--lib", cargo.call_args.args[0])
        self.assertFalse(any("--lib" in command for command in self.commands("run") + self.commands("list")))
        self.assertEqual(self.calls[-1][0], ["cargo", "test", "--manifest-path", str(self.manifest),
                                             "--locked", "--timings", "--doc", "-p", "mon-desktop"])

    def test_heavy_and_failed_runs_skip_doc_tests(self):
        for options, codes in ((dict(suite="heavy"), {}), (dict(), {"tests": 100})):
            self.calls, self.codes = [], codes
            with self.subTest(options=options), self.cargo():
                self.run_native(all_targets=True, **options)
            self.assertFalse(any(command[1] == "test" for command in self.commands()))

    def test_missing_nextest_is_reported_before_any_build(self):
        self.require.side_effect = self.original_require_nextest
        errors = io.StringIO()
        with patch.object(native, "ROOT", self.root), self.cargo() as cargo, redirect_stderr(errors), \
                patch.object(native.subprocess, "run",
                             return_value=subprocess.CompletedProcess([], 101)) as run, \
                redirect_stdout(io.StringIO()):
            self.assertEqual(native.main(["--suite", "quick"]), 1)
        cargo.assert_not_called()
        run.assert_called_once_with([*NEXTEST, "--version"], cwd=self.root, capture_output=True, check=False)
        self.assertIn("cargo-nextest is not installed", errors.getvalue())
        self.assertIn("docs/guides/testing.md", errors.getvalue())

    def test_fake_worker_executable_is_built_after_the_tests_and_before_they_run(self):
        # `cargo test --lib` leaves binaries out; the tests copy this one.
        self.package("crates/mon-test-worker", "mon-test-worker")
        self.tests["mon-test-worker"] = {"regular::passes": False}
        with self.cargo():
            self.assertEqual(self.run_native(suite="quick"), 0)
        build = ["cargo", "build", "--manifest-path", str(self.manifest), "--locked", "-p", "mon-test-worker"]
        self.assertEqual(self.commands()[0], build)
        self.assertIn("mon-test-worker", native.DEDICATED_PACKAGES)

    def test_a_failed_fake_worker_build_stops_before_any_test_runs(self):
        self.package("crates/mon-test-worker", "mon-test-worker")
        self.codes["tests"] = 101
        with self.cargo():
            self.assertEqual(self.run_native(suite="quick"), 101)
        self.assertEqual(self.commands("list"), [])
        self.assertEqual(self.commands("run"), [])

    def test_invalid_selection_options_are_rejected_before_build(self):
        with patch.object(native.subprocess, "Popen") as popen:
            for options, message in ((dict(suite="other"), "unknown"), (dict(threads=0), "threads"),
                                     (dict(threads=65), "threads"),
                                     (dict(suite="quick", swift_fixture=True), "Swift"),
                                     (dict(suite="helper", swift_fixture=True), "Swift")):
                with self.subTest(options=options), self.assertRaisesRegex(ValueError, message):
                    native.run_native_tests(self.root, **options)
            popen.assert_not_called()

    def test_cli_reports_build_launch_errors_and_returns_failure(self):
        errors = io.StringIO()
        with patch.object(native, "ROOT", self.root), \
                patch.object(native.subprocess, "Popen", side_effect=FileNotFoundError("cargo unavailable")), \
                redirect_stderr(errors), redirect_stdout(io.StringIO()):
            self.assertEqual(native.main(["--swift-fixture"]), 1)
        self.assertIn("cargo unavailable", errors.getvalue())

    def test_compiler_diagnostics_and_non_json_output_remain_visible(self):
        child = MagicMock()
        child.__enter__.return_value = child
        child.stdout = io.StringIO("plain Cargo output\n" + "".join(json.dumps(message) + "\n" for message in (
            {"reason": "compiler-message", "message": {"rendered": "error: fixture diagnostic\n"}},
            {"reason": "compiler-message", "message": {"rendered": None, "message": "unrendered diagnostic"}})))
        child.wait.return_value = 101
        output, errors = io.StringIO(), io.StringIO()
        with patch.object(native.subprocess, "Popen", return_value=child), \
                redirect_stdout(output), redirect_stderr(errors):
            self.assertEqual(native.build_tests(self.root, self.selection()), (101, []))
        self.assertIn("plain Cargo output", output.getvalue())
        self.assertIn("error: fixture diagnostic", errors.getvalue())
        self.assertIn("unrendered diagnostic", errors.getvalue())

    def test_timing_report_records_phases_counts_and_this_runs_junit(self):
        report = self.root / "output/rust-tests/phases.json"
        self.junit.parent.mkdir(parents=True)
        self.junit.write_text("stale result of an earlier run", encoding="utf-8")
        clock = [0]
        def wait():
            clock[0] += 2
            return 0
        def run(command, **options):
            if command[1] == "test":
                clock[0] += 11
            elif command[2] == "list":
                clock[0] += 1
            else:
                self.assertFalse(self.junit.exists(), "a stale report could pass for this run")
                swift = "--run-ignored" in command
                clock[0] += 7 if swift else 3
                self.junit.write_text("swift" if swift else "tests", encoding="utf-8")
            return self.run_command(command, **options)
        with self.cargo() as build, patch.object(native.time, "monotonic", side_effect=lambda: clock[0]), \
                patch.object(native.subprocess, "run", side_effect=run), redirect_stdout(io.StringIO()):
            build.return_value.wait.side_effect = wait
            self.assertEqual(native.run_native_tests(self.root, all_targets=True, swift_fixture=True,
                                                    timings_json=report), 0)
        metrics = json.loads(report.read_text())
        self.assertEqual(metrics["schemaVersion"], 2)
        # The Swift fixture lists its two tests again before running them.
        self.assertEqual(metrics["phaseSeconds"], {"diagnosticContext": 0, "inventory": 1, "tests": 3,
                                                   "swiftFixture": 8, "docTests": 11})
        self.assertEqual((metrics["buildSeconds"], metrics["executionSeconds"], metrics["totalSeconds"]),
                         (2, 23, 25))
        self.assertEqual(metrics["inventory"]["mon-desktop"],
                         {"inventoried": 2, "selected": 2, "ignored": 0, "heavy": 0})
        self.assertEqual([(report.parent / path).read_text() for path in metrics["junitReports"]],
                         ["tests", "swift"])
        self.assertEqual(metrics["context"]["rustc"], "fixture rustc")

    def test_timing_report_preserves_failure(self):
        report = self.root / "diagnostics/rust-tests.json"
        with self.cargo(code=101):
            self.assertEqual(self.run_native(timings_json=report), 101)
        value = json.loads(report.read_text())
        self.assertEqual((value["suite"], value["platform"], value["exitCode"]),
                         ("full", "TestOS-test-release-test-machine", 101))
        self.assertEqual(value["junitReports"], [])
        self.assertGreaterEqual(value["totalSeconds"], value["buildSeconds"] + value["executionSeconds"])

    def test_timing_report_is_written_when_build_launch_raises(self):
        report = self.root / "diagnostics/rust-tests.json"
        with patch.object(native.subprocess, "Popen", side_effect=OSError("cannot launch")), \
                redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(OSError, "cannot launch"):
                native.run_native_tests(self.root, timings_json=report)
        self.assertEqual(json.loads(report.read_text())["exitCode"], 1)

    def test_diagnostics_allowlist_build_context_and_hash_tauri_configuration(self):
        environment = {"RUNNER_OS": "Windows", "ImageVersion": "fixture-image", "RUSTFLAGS": "-C opt-level=1",
                       "MON_CI_RUST_CACHE_HIT": "true", "TAURI_CONFIG": '{"bundle":{"active":false}}',
                       "GITHUB_TOKEN": "must-not-be-recorded", "PRIVATE_OTHER": "also-secret"}
        with patch.dict(native.os.environ, environment, clear=True), patch.object(
                native.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, "rustc fixture\nhost: target\n")):
            context = self.original_diagnostic_context(self.root)
        self.assertEqual(context["rustc"], "rustc fixture\nhost: target")
        self.assertEqual(context["environment"], {k: environment[k] for k in
                         ("RUNNER_OS", "ImageVersion", "RUSTFLAGS", "MON_CI_RUST_CACHE_HIT")})
        serialized = json.dumps(context)
        self.assertNotIn("secret", serialized)
        self.assertNotIn(environment["TAURI_CONFIG"], serialized)
        self.assertEqual(len(context["tauriConfigSha256"]), 64)

    def test_optional_toolchain_diagnostic_failure_does_not_prevent_tests(self):
        with patch.object(native.subprocess, "run", side_effect=OSError("rustc unavailable")):
            self.assertIsNone(self.original_diagnostic_context(self.root)["rustc"])

    def test_diagnostic_source_sha_uses_actual_checkout_instead_of_workflow_sha(self):
        actual = "a" * 40
        def query(command, **options):
            if command[0] == "git":
                self.assertEqual(command, ["git", "-C", str(self.root), "rev-parse", "HEAD"])
                self.assertEqual(options["timeout"], 10)
                self.assertFalse(options["check"])
                return subprocess.CompletedProcess(command, 0, actual + "\n")
            return subprocess.CompletedProcess(command, 0, "rustc fixture")
        with patch.dict(native.os.environ, {"GITHUB_SHA": "b" * 40}), \
                patch.object(native.subprocess, "run", side_effect=query):
            context = self.original_diagnostic_context(self.root)
        self.assertEqual(context["sourceSha"], actual)
        self.assertNotIn("GITHUB_SHA", context["environment"])

    def test_missing_or_invalid_git_source_sha_is_nonfatal_and_recorded_as_null(self):
        for git_result in (OSError("git unavailable"), subprocess.TimeoutExpired("git", 10),
                           subprocess.CompletedProcess([], 128, ""),
                           subprocess.CompletedProcess([], 0, "unrelated diagnostic text")):
            def query(command, *, git_result=git_result, **_):
                if command[0] != "git":
                    return subprocess.CompletedProcess(command, 0, "rustc fixture")
                if isinstance(git_result, Exception):
                    raise git_result
                return git_result
            with self.subTest(git_result=git_result), patch.object(native.subprocess, "run", side_effect=query):
                context = self.original_diagnostic_context(self.root)
            self.assertIsNone(context["sourceSha"])
            self.assertEqual(context["rustc"], "rustc fixture")

    def test_cargo_timing_collection_excludes_stale_and_unrelated_html(self):
        source = self.root / "app/src-tauri/target/cargo-timings"
        source.mkdir(parents=True)
        fresh = source / "cargo-timing.html"
        stale = source / "cargo-timing-old.html"
        unrelated = source / "other.html"
        for path in (fresh, stale, unrelated):
            path.write_text(path.name)
        os.utime(fresh, ns=(200, 200))
        os.utime(stale, ns=(50, 50))
        destination = self.root / "output/rust-tests/cargo-timings"
        reports = native.collect_cargo_timings(self.root, [self.executable], destination, "build", 100)
        self.assertEqual(len(reports), 1)
        self.assertEqual((destination.parent / reports[0]).read_text(), fresh.name)
        self.assertIn("cargo-timings/build/", reports[0])
        self.assertFalse(any(path.name == stale.name for path in destination.rglob("*.html")))

    def test_cargo_timing_collection_honors_relative_target_dir_on_failed_build(self):
        source = self.root / "custom-target/cargo-timings"
        source.mkdir(parents=True)
        timing = source / "cargo-timing.html"
        report = self.root / "output/rust-tests/failure.json"
        def wait():
            timing.write_text("failed compilation timing")
            os.utime(timing, ns=(200, 200))
            return 101
        with patch.dict(native.os.environ, {"CARGO_TARGET_DIR": "custom-target"}), self.cargo() as build, \
                patch.object(native.time, "time_ns", return_value=100):
            build.return_value.wait.side_effect = wait
            self.assertEqual(self.run_native(timings_json=report), 101)
        metrics = json.loads(report.read_text())
        self.assertEqual(len(metrics["cargoTimingReports"]), 1)
        self.assertEqual((report.parent / metrics["cargoTimingReports"][0]).read_text(),
                         "failed compilation timing")

    def test_build_and_doc_timing_html_are_snapshotted_before_cargo_overwrites_latest(self):
        report = self.root / "output/rust-tests/phases.json"
        source = self.root / "app/src-tauri/target/cargo-timings"
        source.mkdir(parents=True)
        latest = source / "cargo-timing.html"
        def write(text, modified):
            latest.write_text(text)
            os.utime(latest, ns=(modified, modified))
        def wait():
            write("test build", 150)
            return 0
        def run(command, **options):
            if command[1] == "test":
                write("doc compilation", 250)
            return self.run_command(command, **options)
        with self.cargo() as build, patch.object(native.time, "time_ns", side_effect=[100, 200]), \
                patch.object(native.subprocess, "run", side_effect=run), redirect_stdout(io.StringIO()):
            build.return_value.wait.side_effect = wait
            self.assertEqual(native.run_native_tests(self.root, all_targets=True, timings_json=report), 0)
        reports = json.loads(report.read_text())["cargoTimingReports"]
        self.assertEqual([(report.parent / path).read_text() for path in reports],
                         ["test build", "doc compilation"])

    def test_cargo_timing_copy_error_cannot_mask_test_failure_or_json_report(self):
        report = self.root / "failure.json"
        self.codes["tests"] = 100
        with self.cargo(), patch.object(native, "collect_cargo_timings", side_effect=OSError("full disk")), \
                redirect_stderr(io.StringIO()):
            self.assertEqual(self.run_native(timings_json=report), 100)
        self.assertEqual(json.loads(report.read_text())["exitCode"], 100)


class NextestConfigTests(unittest.TestCase):
    def test_prioritized_tests_still_exist_in_the_rust_sources(self):
        config = tomllib.loads((ROOT / ".config/nextest.toml").read_text(encoding="utf-8"))
        sources = "\n".join(path.read_text(encoding="utf-8") for path in (ROOT / "crates").rglob("*.rs"))
        names = [term.split("::")[-1].rstrip(") ") for override in config["profile"]["ci"]["overrides"]
                 for term in override["filter"].split(" | ")]
        self.assertTrue(names)
        for name in names:
            with self.subTest(test=name):
                self.assertIn(f"fn {name}(", sources)


class TestSupportBoundaryTests(unittest.TestCase):
    """The combined test build unifies features, so only dev-dependencies may enable test-support."""

    def test_no_product_dependency_or_default_feature_enables_test_support(self):
        manifests = [ROOT / "app/src-tauri/Cargo.toml", *sorted((ROOT / "crates").glob("*/Cargo.toml"))]
        self.assertGreater(len(manifests), 5)
        for manifest in manifests:
            value = tomllib.loads(manifest.read_text(encoding="utf-8"))
            tables = [value, *value.get("target", {}).values()]
            for table in tables:
                for section in ("dependencies", "build-dependencies"):
                    for name, dependency in table.get(section, {}).items():
                        with self.subTest(manifest=manifest.parent.name, dependency=name):
                            features = dependency.get("features", []) if isinstance(dependency, dict) else []
                            self.assertNotIn("test-support", features)
            defaults = value.get("features", {}).get("default", [])
            with self.subTest(manifest=manifest.parent.name, feature="default"):
                self.assertFalse([item for item in defaults if "test-support" in item])


if __name__ == "__main__":
    unittest.main()
