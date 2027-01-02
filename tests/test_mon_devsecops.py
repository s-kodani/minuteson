"""Behavioral tests for security policy, documentation, and release boundaries.

All provider mutations are in-memory fakes. No signing, publication or Store
submission is performed by this suite.
"""
import base64
from contextlib import chdir, redirect_stdout
from copy import deepcopy
from datetime import date
import hashlib
import io
import json
import os
import re
import shutil
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch
import zipfile
from urllib.parse import parse_qs, urlsplit

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import mon_ci_scope as scope
import mon_docs as docs
import mon_macos_release as mac
import mon_release as release
import mon_main_build as main_build
import mon_store_provenance as provenance
import mon_release_artifacts as artifacts
import mon_security as security
import mon_store_submission as store

SHA = "1" * 40
RUNTIME_PUBLISHER = "./.github/workflows/windows-runtime-cache.yml"
RUNTIME_PUBLISHER_PERMISSIONS = {
    "actions": "read", "contents": "read", "attestations": "write", "id-token": "write",
}


def versions(name):
    if name.endswith("Cargo.toml"):
        return '[package]\nversion = "1.2.3"\n'
    if name.endswith("package-lock.json"):
        return json.dumps({"packages": {"": {"version": "1.2.3"}}})
    return json.dumps({"version": "1.2.3"})


class Provider:
    def __init__(self):
        self.repository = "owner/repo"
        self.value = {"id": 123, "tag_name": "v1.2.3", "target_commitish": "main", "draft": True,
                      "prerelease": False, "name": "Release", "body": "Release notes", "author": {"login": "owner"}, "assets": []}
        self.dispatches, self.uploads = [], []
        self.compare_status, self.commit = "identical", SHA

    def releases(self):
        return [deepcopy(self.value)]

    def release(self, _):
        return deepcopy(self.value)

    def file(self, name, _):
        return versions(name)

    def save_state(self, value, record, **changes):
        self.value = deepcopy(value)
        self.value.update(changes)
        encoded = base64.b64encode(json.dumps(record).encode()).decode()
        self.value["body"] = release.clean_body(value.get("body")) + f"\n\n<!-- mon-release:{encoded} -->"
        return deepcopy(self.value)

    def call(self, endpoint, data=None, method=None, binary=None):
        if "/permission" in endpoint:
            return {"permission": "admin"}
        if "/matching-refs/" in endpoint:
            return []
        if endpoint.startswith("/commits/"):
            return {"sha": self.commit}
        if endpoint.startswith("/compare/"):
            return {"status": self.compare_status}
        if endpoint.endswith("/dispatches"):
            self.dispatches.append(data)
            return None
        if "/assets?" in endpoint:
            self.uploads.append(endpoint)
            name = parse_qs(urlsplit(endpoint).query)["name"][0]
            self.value["assets"].append({"name": name, "size": len(binary), "digest": "sha256:" + hashlib.sha256(binary).hexdigest()})
            return {"id": len(self.uploads)}
        raise AssertionError(endpoint)


# The browser job runs the frontend unit tests, so no plan adds the separate job beside it.
EVERY_CHECK = set(scope.CHECKS) - {'frontend'}


class ReleaseWorkflowTests(unittest.TestCase):
    def test_checkout_source_selects_the_admitted_older_main_commit_in_a_real_repository(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            def git(*args):
                return subprocess.run(['git', *args], cwd=root, check=True, capture_output=True,
                                      text=True, encoding='utf8').stdout.strip()
            git('init', '-q', '-b', 'main')
            source = root / 'source.txt'
            source.write_text('admitted version', encoding='utf8')
            git('add', '.')
            git('-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-qm', 'admitted')
            admitted = git('rev-parse', 'HEAD')
            source.write_text('new main version', encoding='utf8')
            git('add', '.')
            git('-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-qm', 'main advanced')
            git('update-ref', 'refs/remotes/origin/main', git('rev-parse', 'HEAD'))
            with patch.dict(os.environ, {'GITHUB_REF': 'refs/heads/main'}), patch.object(release, 'ROOT', root):
                release.checkout_source(admitted)
            self.assertEqual(git('rev-parse', 'HEAD'), admitted)
            self.assertEqual(source.read_text(encoding='utf8'), 'admitted version')

    def test_candidate_tests_and_builds_once_before_saving(self):
        workflow = yaml.safe_load((release.ROOT / '.github/workflows/release-build.yml').read_text())
        events = workflow.get('on', workflow.get(True))
        self.assertEqual(set(events), {'workflow_dispatch'})
        self.assertEqual(set(events['workflow_dispatch']['inputs']), {'source_sha'})
        self.assertTrue(events['workflow_dispatch']['inputs']['source_sha']['required'])
        self.assertTrue(workflow['jobs']['ci']['with']['full'])
        self.assertIn('build_release', workflow['jobs']['ci']['with'])
        self.assertEqual(workflow['jobs']['security']['needs'], 'guard')
        self.assertEqual(workflow['jobs']['security']['if'], "needs.guard.outputs.reuse == 'false'")
        self.assertTrue(workflow['jobs']['security']['with']['full'])
        self.assertEqual(set(workflow['jobs']['candidate']['needs']), {'guard', 'ci', 'security', 'macos-sign'})
        cache = workflow['jobs']['windows-runtime-cache']
        self.assertEqual(set(cache['needs']), {'guard', 'ci'})
        self.assertEqual(cache['permissions'], RUNTIME_PUBLISHER_PERMISSIONS)
        self.assertEqual(cache['uses'], RUNTIME_PUBLISHER)
        self.assertNotIn('publish', workflow['jobs'])
        for name in ('macos-sign', 'candidate'):
            self.assertEqual(workflow['jobs'][name]['steps'][0]['with']['ref'], '${{ github.sha }}')
        steps = workflow['jobs']['candidate']['steps']
        self.assertEqual(steps[-1]['name'], provenance.CANDIDATE_STEP)
        upload = next(step for step in steps if step.get('id') == 'candidate')
        self.assertEqual(upload['with']['retention-days'], 30)
        self.assertNotIn('overwrite', upload['with'])
        commands = '\n'.join(step.get('run', '') for step in steps)
        self.assertNotIn('mon_release.py publish', commands)

    def test_checkout_source_rejects_untrusted_refs_dirty_trees_and_non_main_commits(self):
        for values in ({'GITHUB_REF': 'refs/heads/other'}, {'GITHUB_REF': 'refs/heads/main'}):
            with patch.dict(os.environ, values), patch.object(release.subprocess, 'run') as run:
                with self.assertRaises(ValueError):
                    release.checkout_source(SHA if values['GITHUB_REF'] != 'refs/heads/main' else '--option')
                run.assert_not_called()
        for dirty, contained in ((True, True), (False, False), (False, True)):
            calls = []
            def run(args, *, calls=calls, contained=contained, dirty=dirty, **kwargs):
                calls.append(args)
                return subprocess.CompletedProcess(args, 0 if args[1] != 'merge-base' or contained else 1,
                                                   ' M unreviewed.py' if args[1] == 'status' and dirty else '')
            with patch.dict(os.environ, {'GITHUB_REF': 'refs/heads/main'}), patch.object(release.subprocess, 'run', side_effect=run):
                if dirty or not contained:
                    with self.assertRaises(ValueError): release.checkout_source(SHA)
                    self.assertFalse(any(args[1] == 'checkout' for args in calls))
                else:
                    release.checkout_source(SHA)
                    self.assertEqual(calls[-1], ['git', 'checkout', '--detach', SHA])

    def test_only_draft_controller_can_attach_and_never_dispatches_a_build(self):
        workflow = yaml.safe_load((release.ROOT / '.github/workflows/release-controller.yml').read_text())
        self.assertEqual(workflow['permissions']['contents'], 'write')
        self.assertEqual(workflow['permissions']['actions'], 'read')
        commands = '\n'.join(step.get('run', '') for step in workflow['jobs']['discover']['steps'])
        self.assertIn('mon_release.py discover', commands)
        self.assertNotIn('publish', commands)


class DesktopWorkflowTests(unittest.TestCase):
    def setUp(self):
        self.workflow = yaml.safe_load((release.ROOT / ".github/workflows/desktop-platform-build.yml").read_text())
        self.events = self.workflow.get("on", self.workflow.get(True))

    @staticmethod
    def expression(value, context):
        """Evaluate the small boolean subset used by the native step guards."""
        value = value.removeprefix("${{ ").removesuffix(" }}")
        value = re.sub(r"\b(?:inputs|github|runner|env|steps|matrix)(?:\.[A-Za-z_][A-Za-z_0-9-]*)+",
                       lambda match: repr(context[match[0]]), value)
        value = value.replace("&&", " and ").replace("||", " or ")
        return eval(value, {"__builtins__": {}},
                    {"always": lambda: True, "success": lambda: True, "false": False, "true": True})

    def native_steps(self, event="pull_request", full=False, suite="", operating_system="Windows", rust_cache_hit=False,
                     build_release=False, workflow="Desktop platform validation", seed_runtime_cache=False,
                     ref="refs/heads/main", runtime_cache_status="built", source_ref="", native_scope="desktop",
                     package_qa=False, capture_integration=False, worker_tests=False, swift_tests=False):
        context = {"inputs.full": full, "inputs.suite": suite, "github.event_name": event,
                   "inputs.build_release": build_release,
                   "inputs.package_qa": package_qa,
                   "inputs.seed_windows_runtime_cache": seed_runtime_cache,
                   "inputs.restore_cache_only": False,
                   "runner.os": operating_system, "github.ref": ref, "matrix.scope": native_scope,
                   "github.workflow": workflow, "inputs.source_ref": source_ref, "github.sha": SHA,
                   "steps.native_downloads.outputs.cache-hit": "false",
                   "steps.windows_preparation.outputs.runtime-cache": runtime_cache_status,
                   **{f"steps.{name}_cache.outputs.cache-hit": "false" for name in (
                       "windows_runtime", "windows_capture", "macos_capture", "macos_workers")},
                   "steps.rust_cache.outputs.cache-hit": str(rust_cache_hit).lower(),
                   "env.MON_CAPTURE_INTEGRATION": str(capture_integration).lower(),
                   "env.MON_WORKER_TESTS": str(worker_tests).lower(),
                   "env.MON_SWIFT_TESTS": str(swift_tests).lower()}
        native = self.workflow["jobs"]["native"]
        context["env.MON_CI_FULL"] = str(self.expression(native["env"]["MON_CI_FULL"], context)).lower()
        context["env.MON_SAVE_CI_CACHE"] = str(self.expression(native["env"]["MON_SAVE_CI_CACHE"], context)).lower()
        context["env.MON_BUILD_RELEASE"] = str(build_release).lower()
        context["env.MON_PACKAGE_QA"] = str(bool(self.expression(native["env"]["MON_PACKAGE_QA"], context))).lower()
        return [step for step in native["steps"] if self.expression(step.get("if", "True"), context)]

    def native_commands(self, event="pull_request", full=False, suite="", operating_system="Windows", **options):
        return "\n".join(step.get("run", "")
                         for step in self.native_steps(event, full, suite, operating_system, **options))

    def test_selected_native_scope_runs_its_checks_and_skips_desktop_build(self):
        for operating_system, capture_step in (
                ("Windows", "Windows capture regression tests without packaged resources"),
                ("macOS", "macOS Swift compiler and capture regression tests")):
            with self.subTest(os=operating_system):
                capture = {step.get("name") for step in self.native_steps(
                    operating_system=operating_system, native_scope="capture", capture_integration=True,
                    swift_tests=True)}
                updater = {step.get("name") for step in self.native_steps(
                    operating_system=operating_system, native_scope="updater")}
                self.assertIn(capture_step, capture)
                self.assertNotIn(capture_step, updater)
                self.assertIn("Build updater verifier", updater)
                if operating_system == "macOS":
                    self.assertIn("Verify updater artifacts with synthetic signatures", updater)
                else:
                    self.assertIn("Validate updater key policy on Windows", updater)
                for steps in (capture, updater):
                    self.assertIn("Rust formatting", steps)
                    self.assertNotIn("Quick native Rust tests without packaged resources", steps)

    def test_only_a_pr_without_recording_changes_skips_the_helper_build_and_ctest(self):
        build = "Windows capture regression tests without packaged resources"
        def runs(**options):
            return build in [step.get("name") for step in self.native_steps(**options)]
        self.assertFalse(runs(capture_integration=False))
        self.assertTrue(runs(capture_integration=True))
        # Anything but an explicit "false" runs them.
        self.assertTrue(runs(capture_integration=""))
        # Main pushes, nightly and manual quick runs always run them.
        for event in ("push", "schedule", "workflow_dispatch"):
            with self.subTest(event=event):
                self.assertTrue(runs(event=event, suite="quick", capture_integration=False))

    def test_recording_changes_run_the_helper_only_tests_after_quick_and_the_helper_build_on_windows(self):
        name = "Windows recording helper integration tests without packaged resources"
        build = "Windows capture regression tests without packaged resources"
        quick = "Quick native Rust tests without packaged resources"
        def names(**options):
            return [step.get("name") for step in self.native_steps(**options)]
        for event in ("pull_request", "push"):
            with self.subTest(event=event):
                steps = names(event=event, capture_integration=True)
                self.assertLess(steps.index(quick), steps.index(build))
                self.assertLess(steps.index(build), steps.index(name))
                self.assertEqual(steps.count(name), 1)
                # Without a recording change the pull request job is exactly what it was.
                self.assertNotIn(name, names(event=event))
        # Only the Windows desktop job, never the updater or capture-only scopes, the macOS job or a full run.
        for options in (dict(operating_system="macOS"), dict(native_scope="updater"), dict(native_scope="capture"),
                        dict(event="workflow_dispatch", full=True, suite="full")):
            with self.subTest(options=options):
                self.assertNotIn(name, names(capture_integration=True, **options))
        # A manual quick run still runs them.
        self.assertIn(name, names(event="workflow_dispatch", suite="quick", capture_integration=True))
        steps = {step.get("name"): step for step in self.workflow["jobs"]["native"]["steps"]}
        step = steps[name]
        # The environment is the quick run's, so Cargo reuses its test binaries; no resources are prepared.
        self.assertEqual(step["env"], {"TAURI_CONFIG": steps[quick]["env"]["TAURI_CONFIG"]})
        self.assertEqual(step["run"], "python tools/mon_ci_native_tests.py --suite helper --threads 8 "
                                      "--timings-json output/rust-tests/helper/${{ runner.os }}.json")
        for text in (step["run"], str(step.get("if"))):
            self.assertNotIn("prepare-windows", text)
            self.assertNotIn("ctest", text)
        self.assertEqual(self.workflow["jobs"]["changes"]["outputs"]["capture_integration"],
                         "${{ steps.scope.outputs.capture_integration }}")
        self.assertEqual(self.workflow["jobs"]["native"]["env"]["MON_CAPTURE_INTEGRATION"],
                         "${{ needs.changes.outputs.capture_integration }}")
        # The full run keeps running everything, with the resources prepared and no helper suite.
        full = self.native_commands(event="workflow_dispatch", full=True, suite="full")
        self.assertIn("--suite full", full)
        self.assertNotIn("--suite helper", full)

    def test_only_a_pr_without_worker_changes_skips_the_worker_and_helper_tests(self):
        name = "Inference worker and diarization helper tests without models"
        def runs(**options):
            return name in [step.get("name") for step in self.native_steps(**{"operating_system": "macOS", **options})]
        self.assertFalse(runs(worker_tests=False))
        self.assertTrue(runs(worker_tests=True))
        # Anything but an explicit "false" runs them.
        self.assertTrue(runs(worker_tests=""))
        # Main pushes, nightly and manual runs always run them, once per run.
        for options in (dict(event="push"), dict(event="schedule", full=True), dict(event="workflow_dispatch", suite="quick"),
                        dict(event="workflow_dispatch", full=True, suite="full")):
            with self.subTest(options=options):
                self.assertTrue(runs(worker_tests=False, **options))
        for options in (dict(operating_system="Windows"), dict(native_scope="capture"), dict(native_scope="updater")):
            with self.subTest(options=options):
                self.assertFalse(runs(worker_tests=True, **options))
        step, = [step for step in self.workflow["jobs"]["native"]["steps"] if step.get("name") == name]
        self.assertTrue(step["run"].startswith("set -euo pipefail\n"))
        for command in ("sh probes/diarization-helper/check.sh", "cmake -S probes/inference-worker ",
                        "--output-on-failure --no-tests=error",
                        # Without both header folders CMake leaves out the protocol and transducer tests.
                        "-DMON_JSON_INCLUDE_DIR=", "-DMON_SHERPA_INCLUDE_DIR="):
            self.assertIn(command, step["run"])
        self.assertEqual(self.workflow["jobs"]["changes"]["outputs"]["worker_tests"],
                         "${{ steps.scope.outputs.worker_tests }}")
        self.assertEqual(self.workflow["jobs"]["native"]["env"]["MON_WORKER_TESTS"],
                         "${{ needs.changes.outputs.worker_tests }}")

    def test_only_a_pr_without_helper_changes_skips_the_swift_build_and_tests(self):
        name = "macOS Swift compiler and capture regression tests"
        lint = "macOS Swift formatting and plist lint"
        def names(**options):
            return [step.get("name") for step in self.native_steps(**{"operating_system": "macOS", **options})]
        for native_scope in ("desktop", "capture"):
            with self.subTest(native_scope=native_scope):
                self.assertNotIn(name, names(native_scope=native_scope, swift_tests=False))
                # The lint stays on every one of these pull requests, before the build.
                self.assertIn(lint, names(native_scope=native_scope, swift_tests=False))
                steps = names(native_scope=native_scope, swift_tests=True)
                self.assertLess(steps.index(lint), steps.index(name))
        # Anything but an explicit "false" runs them.
        self.assertIn(name, names(swift_tests=""))
        # Main pushes, nightly and manual runs always run them.
        for options in (dict(event="push"), dict(event="schedule", full=True), dict(event="workflow_dispatch", suite="quick"),
                        dict(event="workflow_dispatch", full=True, suite="full")):
            with self.subTest(options=options):
                self.assertIn(name, names(swift_tests=False, **options))
        for options in (dict(operating_system="Windows"), dict(native_scope="updater")):
            with self.subTest(options=options):
                self.assertNotIn(name, names(swift_tests=True, **options))
        steps = {step.get("name"): step for step in self.workflow["jobs"]["native"]["steps"]}
        # The lint step selects the Xcode for itself and, through GITHUB_ENV, for the build.
        self.assertIn("source tools/select-xcode.sh", steps[lint]["run"])
        for command in ("build-core.sh", "swift build", "swift test"):
            self.assertIn(command, steps[name]["run"])
            self.assertNotIn(command, steps[lint]["run"])
        self.assertEqual(self.workflow["jobs"]["changes"]["outputs"]["swift_tests"],
                         "${{ steps.scope.outputs.swift_tests }}")
        self.assertEqual(self.workflow["jobs"]["native"]["env"]["MON_SWIFT_TESTS"],
                         "${{ needs.changes.outputs.swift_tests }}")

    def test_desktop_scope_runs_clippy_with_warnings_denied_on_both_systems(self):
        command = "cargo clippy --workspace --all-targets --locked -- -D warnings"
        for operating_system in ("Windows", "macOS"):
            with self.subTest(os=operating_system):
                for native_scope, expected in (("desktop", True), ("capture", False), ("updater", False)):
                    commands = [step.get("run", "") for step in self.native_steps(
                        operating_system=operating_system, native_scope=native_scope)]
                    self.assertEqual(command in commands, expected, native_scope)
        for job in ("browser", "native"):
            toolchains = [step for step in self.workflow["jobs"][job]["steps"]
                          if step.get("uses", "").startswith("dtolnay/rust-toolchain@")]
            self.assertTrue(toolchains)
            if job == "native":
                for step in toolchains:
                    self.assertEqual(step["with"]["components"], "rustfmt, clippy")

    def test_python_and_typescript_lint_run_in_ci_with_pinned_tools(self):
        repository = Path(__file__).resolve().parents[1]
        python_steps = self.workflow["jobs"]["python"]["steps"]
        install = next(step for step in python_steps if "requirements-lint.txt" in step.get("run", ""))
        lint = next(step for step in python_steps if step.get("name") == "Python lint (ruff)")
        self.assertLess(python_steps.index(install), python_steps.index(lint))
        self.assertEqual(lint["run"], "ruff check tools tests")
        requirements = (repository / "tools/requirements-lint.txt").read_text(encoding="utf8")
        self.assertRegex(requirements, r"(?m)^ruff==\d+\.\d+\.\d+ \\$")
        self.assertIn("--hash=sha256:", requirements)
        browser = {step.get("name"): step for step in self.workflow["jobs"]["browser"]["steps"]}
        self.assertIn("npm run lint", browser["Frontend lint, tests and build"]["run"])
        manifest = json.loads((repository / "app/package.json").read_text(encoding="utf8"))
        for name in ("eslint", "@eslint/js", "typescript-eslint", "globals"):
            self.assertRegex(manifest["devDependencies"][name], r"^\d+\.\d+\.\d+$", name)
        self.assertEqual(manifest["scripts"]["lint"], "eslint .")

    def test_make_lint_remainder_runs_in_ci_before_the_swift_build(self):
        # make lint の Rust・ESLint・ruff 以外の3つ（Swift の整形・plist・評価設定）も CI で実行する。
        python_steps = self.workflow["jobs"]["python"]["steps"]
        names = [step.get("name") for step in python_steps]
        evaluation = next(step for step in python_steps if step.get("name") == "Evaluation configuration validation")
        self.assertEqual(evaluation["run"], "python tools/mon_eval.py validate")
        self.assertLess(names.index("Python lint (ruff)"), names.index("Evaluation configuration validation"))
        for native_scope in ("desktop", "capture"):
            with self.subTest(native_scope=native_scope):
                lines = [line.strip() for step in self.native_steps(operating_system="macOS", native_scope=native_scope)
                         if step.get("name") == "macOS Swift formatting and plist lint"
                         for line in step["run"].splitlines()]
                commands = ["swift format lint --strict -r Sources Tests Package.swift",
                            "plutil -lint probes/macos-capture/Info.plist",
                            "plutil -lint probes/macos-capture/PrivacyInfo.xcprivacy"]
                for command in commands:
                    line = next((line for line in lines if command in line), None)
                    self.assertIsNotNone(line, command)
                self.assertIn("(cd probes/macos-capture && " + commands[0] + ")", lines)
        updater = [step.get("name") for step in self.native_steps(operating_system="macOS", native_scope="updater")]
        self.assertNotIn("macOS Swift formatting and plist lint", updater)
        # 検査の実行条件は native の判定（probes/ の変更は native）に任せ、gate の必須条件は native のまま。
        self.assertIn("native", self.workflow["jobs"]["gate"]["needs"])

    def test_release_candidate_only_restores_the_build_and_browser_caches(self):
        candidate = yaml.safe_load((release.ROOT / '.github/workflows/release-build.yml').read_text(encoding='utf8'))
        for job in ('ci', 'security'):
            self.assertIs(candidate['jobs'][job]['with']['restore_cache_only'], True, job)
        for name in ('desktop-platform-build.yml', 'security.yml'):
            called = yaml.safe_load((release.ROOT / '.github/workflows' / name).read_text(encoding='utf8'))
            declared = called.get('on', called.get(True))['workflow_call']['inputs']['restore_cache_only']
            self.assertEqual((declared['type'], declared['default']), ('boolean', False), name)

    def test_no_condition_depends_on_a_workflow_display_name(self):
        # Renaming a workflow must not change what it saves or publishes.
        def values(node, key=''):
            if isinstance(node, dict):
                for name, value in node.items():
                    if name != 'concurrency':
                        yield from values(value, name)
            elif isinstance(node, list):
                for value in node:
                    yield from values(value, key)
            else:
                yield str(node)
        for path in (release.ROOT / '.github/workflows').glob('*.yml'):
            workflow = yaml.safe_load(path.read_text(encoding='utf8'))
            self.assertFalse([value for value in values(workflow) if re.search(r'github\.workflow\b(?!_)', value)],
                             path.name)

    def test_make_check_formats_the_same_files_as_ci(self):
        ci = next(step for step in self.workflow["jobs"]["native"]["steps"] if step.get("name") == "Rust formatting")
        makefile = (Path(__file__).resolve().parents[1] / "Makefile").read_text(encoding="utf-8")
        recipe = re.search(r"^check-app:\n((?:\t.*\n)+)", makefile, re.M)[1].splitlines()
        self.assertEqual([line.strip() for line in recipe if "cargo fmt" in line], [ci["run"]])

    def test_native_cache_is_exact_and_only_successful_trusted_main_jobs_save(self):
        # inputs.restore_cache_only is null for events that are not a workflow_call.
        context = {"github.ref": "refs/heads/main", "inputs.restore_cache_only": None,
                   "github.event_name": "push", "inputs.source_ref": "", "github.sha": SHA}
        for job in ('native', 'browser'):
            expression = self.workflow['jobs'][job]['env']['MON_SAVE_CI_CACHE']
            self.assertTrue(self.expression(expression, context))
            for change in ({'github.ref': 'refs/pull/1/merge'}, {'github.event_name': 'pull_request'},
                           {'inputs.source_ref': '2' * 40}, {'inputs.restore_cache_only': True}):
                self.assertFalse(self.expression(expression, {**context, **change}), change)
            self.assertTrue(self.expression(expression, {**context, 'github.event_name': 'schedule',
                                                         'inputs.source_ref': SHA, 'inputs.restore_cache_only': False}))
        for job in ('native', 'browser'):
            for step in self.workflow['jobs'][job]['steps']:
                action = step.get('uses', '')
                if action.startswith('actions/cache/restore@'):
                    self.assertNotIn('restore-keys', step['with'])
                if action.startswith('actions/cache/save@'):
                    self.assertIn('success()', step['if'])
                    self.assertIn("env.MON_SAVE_CI_CACHE == 'true'", step['if'])

    def test_full_rust_cache_preserves_legacy_fallback_without_duplicate_warm_restores(self):
        for full, hit, count in ((False, False, 1), (False, True, 1), (True, False, 2), (True, True, 1)):
            with self.subTest(full=full, hit=hit):
                steps = self.native_steps(event='workflow_dispatch', suite='full' if full else 'quick', rust_cache_hit=hit)
                caches = [s for s in steps if s.get('uses', '').startswith('Swatinem/rust-cache@')]
                self.assertEqual(len(caches), count)
                primary = next(s for s in caches if s.get('id') == 'rust_cache')
                self.assertEqual(self.expression(primary['with']['key'], {'env.MON_CI_FULL': str(full).lower()}), 'full' if full else '')
                self.assertEqual(primary['with']['workspaces'], '. -> app/src-tauri/target')
                if count == 2:
                    fallback = next(s for s in caches if s is not primary)
                    self.assertNotIn('key', fallback['with'])
                    self.assertEqual(fallback['with']['save-if'], 'false')

    def test_native_intermediate_caches_have_component_specific_exact_inputs_and_paths(self):
        native = self.workflow['jobs']['native']['steps']
        for component, operating_system in (("windows-runtime", "Windows"), ("windows-capture", "Windows"),
                                            ("macos-capture", "macOS"), ("macos-workers", "macOS")):
            identifier = component.replace('-', '_')
            fingerprint = next(s for s in native if s.get('id') == identifier + '_key')
            self.assertIn('--component ' + component, fingerprint['run'])
            self.assertIn("runner.os == '" + operating_system + "'", fingerprint['if'])
            restore = next(s for s in native if s.get('id') == identifier + '_cache')
            save = next(s for s in native if s.get('name') == 'Save ' + component + ' build intermediates')
            self.assertEqual(restore['with'], save['with'])
            self.assertNotIn('restore-keys', restore['with'])
            self.assertIn(identifier + '_key.outputs.paths', restore['with']['path'])
            self.assertIn("env.MON_SAVE_CI_CACHE == 'true'", save['if'])

    def test_finished_windows_runtime_cache_is_read_only_for_prs(self):
        restore = 'Restore the attested Windows runtime archive'
        upload = 'Upload the unsigned Windows runtime for same-run attestation'
        jobs = self.workflow['jobs']
        self.assertEqual(self.workflow['permissions'], {'contents': 'read'})
        self.assertNotIn('permissions', jobs['native'])
        quick = [step.get('name') for step in self.native_steps()]
        self.assertNotIn(restore, quick)
        pr = [step.get('name') for step in self.native_steps(
            full=True, ref='refs/pull/42/merge', seed_runtime_cache=True)]
        self.assertIn(restore, pr)
        self.assertNotIn(upload, pr)
        stage = 'Stage the newly built Windows runtime for attestation'
        for event in ('workflow_dispatch', 'schedule'):
            seed = dict(event=event, full=True, seed_runtime_cache=True, source_ref=SHA)
            for status in ('built', 'verified'):
                main = [step.get('name') for step in self.native_steps(**seed, runtime_cache_status=status)]
                self.assertIn(restore, main)
                for name in (stage, upload):
                    self.assertEqual(name in main, status == 'built', (event, status, name))
            for change in ({'ref': 'refs/heads/feature'}, {'source_ref': '2' * 40}, {'seed_runtime_cache': False},
                           {'operating_system': 'macOS'}):
                names = [step.get('name') for step in self.native_steps(**{**seed, **change})]
                self.assertNotIn(stage, names, (event, change))
                self.assertNotIn(upload, names, (event, change))
        for event in ('push', 'pull_request'):
            names = [step.get('name') for step in self.native_steps(
                event=event, full=True, seed_runtime_cache=True, source_ref=SHA)]
            self.assertNotIn(upload, names, event)
        # Only the release candidate and the nightly validation ask to stage a runtime.
        seeding = {path.name for path in (release.ROOT / '.github/workflows').glob('*.yml')
                   for job in yaml.safe_load(path.read_text(encoding='utf8'))['jobs'].values()
                   if (job.get('with') or {}).get('seed_windows_runtime_cache')}
        self.assertEqual(seeding, {'release-build.yml', 'desktop-daily.yml'})

    def test_publish_finds_the_runtime_from_any_attempt_of_the_same_run(self):
        """A re-run of failed jobs publishes under a later attempt than the one that built the runtime."""
        import fnmatch
        build = yaml.safe_load((release.ROOT / '.github/workflows/desktop-platform-build.yml').read_text(encoding='utf8'))
        upload, = [step for step in build['jobs']['native']['steps']
                   if step.get('name') == 'Upload the unsigned Windows runtime for same-run attestation']
        self.assertEqual(upload['with']['name'], 'windows-runtime-cache-input-${{ github.run_attempt }}')
        publisher = yaml.safe_load((release.ROOT / '.github/workflows/windows-runtime-cache.yml').read_text(encoding='utf8'))
        steps = publisher['jobs']['publish']['steps']
        download, = [step for step in steps if step.get('uses', '').startswith('actions/download-artifact@')]
        pattern = download['with']['pattern']
        # Not tied to the current attempt, and still limited to this workflow's own artifact names.
        self.assertNotIn('run_attempt', pattern)
        self.assertEqual(pattern, 'windows-runtime-cache-input-*')
        for attempt in (1, 2, 3, 12):
            self.assertTrue(fnmatch.fnmatch(upload['with']['name'].replace('${{ github.run_attempt }}', str(attempt)), pattern))
        self.assertFalse(fnmatch.fnmatch('rust-tests-Windows', pattern))
        # Several attempts stay in separate directories, so the script can tell them apart and refuse a mix of keys.
        self.assertNotIn('merge-multiple', download['with'])
        self.assertNotIn('run-id', download['with'])
        self.assertNotIn('github-token', download['with'])
        script, = [step['run'] for step in steps if step.get('id') == 'runtime']
        for required in ('^windows-runtime-package-v1-[0-9a-f]{64}$', '^windows-runtime-cache-input-([0-9]+)$',
                         '$keys.Count -ne 1', "throw 'Unexpected Windows runtime cache archive.'",
                         "throw 'Unexpected Windows runtime cache artifact.'"):
            self.assertIn(required, script)
        # Only the one validated archive is staged for the attestation and the cache.
        attest, = [step for step in steps if step.get('uses', '').startswith('actions/attest-build-provenance@')]
        self.assertEqual(attest['with']['subject-path'], 'output/ci-windows-runtime/${{ steps.runtime.outputs.key }}.tar')
        save, = [step for step in steps if step.get('uses', '').startswith('actions/cache/save@')]
        self.assertEqual(save['with']['path'], 'output/ci-windows-runtime')

    @unittest.skipUnless(shutil.which('pwsh') or shutil.which('powershell'), 'PowerShell is not installed')
    def test_publish_script_accepts_the_layouts_download_artifact_produces(self):
        """A lone artifact is extracted into the path itself; several get one directory each (#436)."""
        publisher = yaml.safe_load((release.ROOT / '.github/workflows/windows-runtime-cache.yml').read_text(encoding='utf8'))
        script, = [step['run'] for step in publisher['jobs']['publish']['steps'] if step.get('id') == 'runtime']
        shell = shutil.which('pwsh') or shutil.which('powershell')
        key_a, key_b = 'windows-runtime-package-v1-' + 'a' * 64, 'windows-runtime-package-v1-' + 'b' * 64

        def run(layout):
            with tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                for relative, content in layout.items():
                    path = root / 'output/ci-windows-runtime-inputs' / relative
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(content, encoding='utf8')
                (root / 'step.ps1').write_text(script, encoding='utf8')
                output = root / 'github-output'
                output.write_text('', encoding='utf8')
                result = subprocess.run([shell, '-NoProfile', '-NonInteractive', '-File', str(root / 'step.ps1')],
                                        cwd=root, capture_output=True, timeout=60,
                                        env={**os.environ, 'GITHUB_OUTPUT': str(output)})
                staged = root / 'output/ci-windows-runtime'
                copied = {path.name: path.read_text(encoding='utf8') for path in staged.iterdir()} if staged.exists() else {}
                # Windows PowerShell 5.1 appends UTF-16; pwsh (the runner's shell) appends UTF-8.
                raw = output.read_bytes()
                written = raw.decode('utf-16') if raw.startswith(b'\xff\xfe') else raw.decode('utf8')
                return result.returncode, written.strip(), copied

        # The usual case: one attempt built and uploaded the runtime.
        self.assertEqual(run({f'{key_a}.tar': 'one'}), (0, f'key={key_a}', {f'{key_a}.tar': 'one'}))
        # Re-runs of failed jobs: the newest attempt's archive of the same key is used (numeric, not text, order).
        self.assertEqual(run({f'windows-runtime-cache-input-2/{key_a}.tar': 'two',
                              f'windows-runtime-cache-input-10/{key_a}.tar': 'ten'}),
                         (0, f'key={key_a}', {f'{key_a}.tar': 'ten'}))
        # Nothing was built in this run: nothing to publish.
        self.assertEqual(run({}), (0, '', {}))
        for refused in ({'windows-runtime-cache-input-1/' + f'{key_a}.tar': '1', 'windows-runtime-cache-input-2/' + f'{key_b}.tar': '2'},
                        {f'{key_a}.tar': '1', f'other-{key_a}.tar': '2'},
                        {f'{key_a}.tar': '1', f'windows-runtime-cache-input-2/{key_a}.tar': '2'},
                        {f'windows-runtime-cache-input-1/{key_a}.tar': '1', f'windows-runtime-cache-input-1/{key_b}.tar': '2'},
                        {f'something-else/{key_a}.tar': '1'},
                        {f'{key_a}.zip': '1'},
                        {'not-a-runtime.tar': '1'}):
            code, written, copied = run(refused)
            self.assertNotEqual(code, 0, refused)
            self.assertEqual((written, copied), ('', {}), refused)

    def test_only_trusted_main_runs_publish_the_windows_runtime_cache(self):
        workflows = {path.name: yaml.safe_load(path.read_text(encoding='utf8'))
                     for path in (release.ROOT / '.github/workflows').glob('*.yml')}
        publisher = workflows['windows-runtime-cache.yml']
        # Only a caller can start the signing workflow.
        self.assertEqual(set(publisher.get('on', publisher.get(True))), {'workflow_call'})
        self.assertEqual(publisher['permissions'], {'contents': 'read'})
        self.assertEqual(set(publisher['jobs']), {'publish'})
        job = publisher['jobs']['publish']
        self.assertEqual(job['permissions'], RUNTIME_PUBLISHER_PERMISSIONS)
        # The signing job never runs repository code.
        self.assertFalse(any(step.get('uses', '').startswith('actions/checkout@') for step in job['steps']))
        trusted = {'github.ref': 'refs/heads/main', 'github.event_name': 'schedule',
                   'github.event.repository.private': False, 'github.event.repository.fork': False}
        for event in ('schedule', 'workflow_dispatch'):
            self.assertTrue(self.expression(job['if'], {**trusted, 'github.event_name': event}), event)
        for change in ({'github.ref': 'refs/heads/feature'}, {'github.ref': 'refs/pull/1/merge'},
                       {'github.event_name': 'pull_request'}, {'github.event_name': 'pull_request_target'},
                       {'github.event_name': 'push'}, {'github.event.repository.private': True},
                       {'github.event.repository.fork': True}):
            self.assertFalse(self.expression(job['if'], {**trusted, **change}), change)

        callers = {(name, identifier) for name, workflow in workflows.items()
                   for identifier, caller in workflow['jobs'].items() if caller.get('uses') == RUNTIME_PUBLISHER}
        self.assertEqual(callers, {('release-build.yml', 'windows-runtime-cache'),
                                   ('desktop-daily.yml', 'windows-runtime-cache')})
        writers = {(name, identifier) for name, workflow in workflows.items()
                   for identifier, writer in workflow['jobs'].items()
                   if (writer.get('permissions') or {}).get('attestations') == 'write'}
        self.assertEqual(writers, callers | {('release-build.yml', 'candidate'), ('windows-runtime-cache.yml', 'publish')})
        for name, workflow in workflows.items():
            self.assertNotIn('write', str((workflow.get('permissions') or {}).get('attestations')), name)

        nightly = workflows['desktop-daily.yml']
        self.assertEqual(set(nightly.get('on', nightly.get(True))), {'schedule', 'workflow_dispatch'})
        self.assertTrue(nightly['jobs']['validate']['with']['seed_windows_runtime_cache'])
        self.assertNotIn('permissions', nightly['jobs']['validate'])
        cache = nightly['jobs']['windows-runtime-cache']
        self.assertEqual(cache['needs'], 'validate')
        self.assertEqual(cache['permissions'], RUNTIME_PUBLISHER_PERMISSIONS)
        self.assertNotIn('if', cache)

    def test_windows_resources_and_all_native_checks_precede_both_package_flavors(self):
        steps = self.native_steps(event='workflow_call', full=True, package_qa=True)
        names = [s.get('name') for s in steps]
        prepare = names.index('Prepare Windows resources before native validation')
        native = names.index('Validate Windows capture and model catalog')
        llm = names.index('Validate upgraded LLM runtimes with representative weights')
        qa = names.index('Build Windows QA installer')
        qa_dpi = names.index('Verify DPI declarations in the linked Windows installer executable')
        store = names.index('Build and verify Microsoft Store MSIX')
        store_dpi = names.index('Verify DPI declarations in the linked Windows Store executable')
        self.assertLess(prepare, native)
        self.assertLess(native, llm)
        self.assertLess(llm, qa)
        self.assertLess(qa, qa_dpi)
        self.assertLess(qa_dpi, store)
        self.assertLess(store, store_dpi)
        preparation = steps[prepare]
        self.assertIn('-Receipt $receipt', preparation['run'])
        self.assertIn('MON_WINDOWS_PREPARATION_RECEIPT=$receipt', preparation['run'])
        for index in (prepare, qa, store):
            self.assertIn('mon_windows_preparation.py run --phase', steps[index]['run'])

    def test_main_collects_final_exe_before_store_build_in_the_validated_job(self):
        steps = self.native_steps(event='push', full=True, build_release=True, workflow='Main build')
        commands = '\n'.join(step.get('run', '') for step in steps)
        self.assertNotIn('tauri:windows:qa:build', commands)
        self.assertEqual(commands.count('tauri:windows:unsigned:build'), 1)
        self.assertEqual(commands.count('tauri:windows:store:build'), 1)
        self.assertLess(commands.index('collect --flavor windows'), commands.index('tauri:windows:store:build'))
        self.assertIn('--suite full', commands)
        self.assertNotRegex(commands, r'mon_ci_native_tests\.py[^\n]*--all-targets')
        uploads = [step['with'] for step in steps if step.get('uses', '').startswith('actions/upload-artifact@')]
        for name in ('release-windows', 'release-store'):
            upload = next(item for item in uploads if item['name'] == name)
            self.assertEqual(upload['retention-days'], 30)
        mac_steps = self.native_steps(event='push', full=True, build_release=True, workflow='Main build', operating_system='macOS')
        self.assertTrue(any('mon_macos_release.py --prepare' in step.get('run', '') for step in mac_steps))

    def test_packaging_dpi_checks_read_the_folder_that_was_built(self):
        for build_release, target in ((False, 'target'), (True, 'target-unsigned')):
            with self.subTest(build_release=build_release):
                steps = self.native_steps(full=True, build_release=build_release, package_qa=not build_release)
                named = {s.get('name'): s for s in steps}
                selection = {'env.MON_BUILD_RELEASE': str(build_release).lower()}
                installer = named['Verify DPI declarations in the linked Windows installer executable']
                self.assertEqual(self.expression(installer['env']['MON_WINDOWS_DPI_TARGET'], selection), target)
                self.assertIn('app/src-tauri/$env:MON_WINDOWS_DPI_TARGET/', installer['run'])
                # The candidate's Store build shares the folder of its unsigned installer.
                store_build = named['Build and verify Microsoft Store MSIX']
                store = named['Verify DPI declarations in the linked Windows Store executable']
                for step in (store_build, store):
                    self.assertEqual(self.expression(step['env']['MON_WINDOWS_STORE_TARGET'], selection), target)
                self.assertIn('app/src-tauri/$env:MON_WINDOWS_STORE_TARGET/', store['run'])
                for step in (installer, store):
                    self.assertIn('MON_WINDOWS_DPI_BINARY', step['run'])
                    self.assertIn('test_mon_windows_dpi.py', step['run'])

    def test_every_packaging_path_runs_capture_tests_through_the_job_record(self):
        steps = self.native_steps(full=True, build_release=True)
        native = next(s for s in steps if s.get('name') == 'Validate Windows capture and model catalog')
        self.assertIn('mon_windows_preparation.py capture-tests --ctest ctest', native['run'])
        self.assertNotIn('ctest --test-dir', native['run'])
        script = (release.ROOT / 'app/build-windows.ps1').read_text(encoding='utf-8')
        self.assertIn('capture-tests --ctest $ctest.Source', script)
        self.assertNotIn('--test-dir', script)

    def test_final_packaging_requires_main_and_full_validation(self):
        step = next(s for s in self.workflow['jobs']['changes']['steps'] if s.get('name') == 'Validate main packaging request')
        script = '\n'.join(step['run'].splitlines()[1:-1])
        for build, full, ref in (('true', 'false', 'refs/heads/main'), ('true', 'true', 'refs/heads/feature'),
                                 ('true', 'true', 'refs/heads/main'), ('false', 'false', 'refs/pull/1/merge')):
            with self.subTest(build=build, full=full, ref=ref), patch.dict(os.environ, {
                    'MON_BUILD_RELEASE': build, 'MON_CI_FULL': full, 'GITHUB_REF': ref}):
                if build == 'true' and (full != 'true' or ref != 'refs/heads/main'):
                    with self.assertRaises(SystemExit): exec(compile(script, 'main-packaging', 'exec'), {})
                else:
                    exec(compile(script, 'main-packaging', 'exec'), {})

    def test_swift_analysis_cache_preserves_extraction_and_trusted_main_writes(self):
        workflow = yaml.safe_load((release.ROOT / '.github/workflows/security.yml').read_text())
        job = workflow['jobs']['codeql']
        cache = next(step for step in job['steps'] if step.get('uses', '').startswith('Swatinem/rust-cache@'))
        self.assertEqual(cache['if'], "matrix.language == 'swift'")
        self.assertEqual(cache['with']['workspaces'], '. -> probes/macos-capture/.build/capture-core')
        self.assertEqual(cache['with']['save-if'], "${{ env.MON_SAVE_CI_CACHE == 'true' }}")
        context = {'github.ref': 'refs/heads/main', 'inputs.restore_cache_only': None,
                   'github.event_name': 'push', 'inputs.source_ref': '', 'github.sha': SHA}
        expression = job['env']['MON_SAVE_CI_CACHE']
        self.assertTrue(self.expression(expression, context))
        for change in ({'github.event_name': 'pull_request'}, {'inputs.source_ref': '2' * 40},
                       {'inputs.restore_cache_only': True}, {'github.ref': 'refs/heads/topic'}):
            self.assertFalse(self.expression(expression, {**context, **change}), change)
        extraction = next(step for step in job['steps'] if step.get('name') == 'Swift extraction build')
        self.assertEqual(extraction['if'], "matrix.language == 'swift'")
        self.assertIn('swift build', extraction['run'])
        self.assertNotIn('cache-hit', extraction['if'])

    @unittest.skipUnless(os.name != 'nt' and shutil.which('bash'), 'Run the CI Bash control test on Unix, not the Windows WSL launcher')
    def test_required_browser_check_failure_cannot_be_masked_by_a_later_success(self):
        cases = (
            ('Check generated command contracts', 'python tools/mon_contracts.py --check', 'python tools/mon_model_catalog.py --check'),
            ('Frontend lint, tests and build', 'npm run lint', 'npm test'),
            ('Frontend lint, tests and build', 'npm test', 'npm run build'),
        )
        for name, check, later in cases:
            with self.subTest(step=name):
                step = next(s for s in self.workflow['jobs']['browser']['steps'] if s.get('name') == name)
                self.assertEqual(step['shell'], 'bash')
                script = step['run'].replace(check, 'false').replace(later, "printf 'incorrectly continued'")
                result = subprocess.run(['bash', '-c', script], capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn('incorrectly continued', result.stdout)

    def test_windows_browser_tests_run_in_two_shards_and_the_one_time_checks_run_once_per_os(self):
        job = self.workflow['jobs']['browser']
        self.assertEqual(job['name'], 'browser (${{ matrix.label }})')
        include = job['strategy']['matrix']['include']
        shards = {}
        for entry in include:
            shards.setdefault(entry['os'], []).append(entry)
        self.assertEqual({name: sorted(entry['shard'] for entry in entries) for name, entries in shards.items()},
                         {'macos-15': ['1/1'], 'windows-2022': ['1/2', '2/2']})
        self.assertEqual(len({entry['label'] for entry in include}), len(include))
        self.assertEqual(len({entry['suffix'] for entry in include}), len(include))
        for entries in shards.values():
            # Each OS runs its shared checks exactly once, in the first shard.
            primary = [entry['shard'] for entry in entries if entry['primary']]
            self.assertEqual(primary, [next(entry['shard'] for entry in entries if entry['shard'].startswith('1/'))])
        steps = {step.get('name'): step for step in job['steps']}
        for name in ('Check generated command contracts', 'Check generated IPC types and validators',
                     'Check application permissions and platform configuration',
                     'Dependency notice generation tests', 'Installer identity and safe publication tests',
                     'Frontend lint, tests and build'):
            self.assertEqual(steps[name]['if'], 'matrix.primary', name)
        for name in ('Install frontend dependencies', 'Install browser engine'):
            self.assertNotIn('primary', str(steps[name].get('if', '')), name)
        runs = [step for step in job['steps'] if 'test:browser' in step.get('run', '')]
        self.assertEqual(len(runs), 2)
        for step in runs:
            self.assertEqual(step['env']['MON_BROWSER_SHARD'], '${{ matrix.shard }}')
            self.assertIn('--shard "$MON_BROWSER_SHARD"', step['run'])
        for step in job['steps']:
            if step.get('uses', '').startswith('actions/cache/save@'):
                self.assertIn('matrix.primary', step['if'])
            if step.get('uses', '').startswith('actions/upload-artifact@'):
                self.assertIn('matrix.suffix', step['with']['name'])

    def assert_nextest_installed_before_native_tests(self, steps):
        install, = [index for index, step in enumerate(steps)
                    if step.get("uses", "").startswith("taiki-e/install-action@")]
        first = next(index for index, step in enumerate(steps) if "mon_ci_native_tests.py" in step.get("run", ""))
        self.assertLess(install, first)

    def test_nextest_comes_from_the_commit_pinned_action_at_the_configured_version(self):
        config = tomllib.loads((release.ROOT / ".config/nextest.toml").read_text(encoding="utf-8"))
        version = config["nextest-version"]
        jobs = self.workflow["jobs"]
        for name in ("python", "native"):
            with self.subTest(job=name):
                step, = [item for item in jobs[name]["steps"]
                         if item.get("uses", "").startswith("taiki-e/install-action@")]
                self.assertRegex(step["uses"], r"\Ataiki-e/install-action@[0-9a-f]{40}\Z")
                # No fallback: only the checksummed release listed by the pinned action.
                self.assertEqual(step["with"], {"tool": f"cargo-nextest@{version}", "fallback": "none"})
        python = [step.get("uses", "") + step.get("run", "") for step in jobs["python"]["steps"]]
        self.assertLess(next(index for index, text in enumerate(python) if "install-action" in text),
                        next(index for index, text in enumerate(python) if "unittest discover -s tests -v" in text))

    def test_pr_and_main_keep_quick_rust_and_validate_native_capture_on_both_platforms(self):
        for event in ("pull_request", "push"):
            for operating_system in ("Windows", "macOS"):
                with self.subTest(event=event, os=operating_system):
                    commands = self.native_commands(event=event, operating_system=operating_system,
                                                    capture_integration=event == "pull_request",
                                                    swift_tests=event == "pull_request")
                    self.assertIn("--suite quick --threads 8", commands)
                    self.assert_nextest_installed_before_native_tests(
                        self.native_steps(event=event, operating_system=operating_system))
                    self.assertIn("--timings-json", commands)
                    for excluded in ("tauri:windows:qa:build", "tauri:windows:store:build", "--swift-fixture",
                                     "--suite full"):
                        self.assertNotIn(excluded, commands)
                    # Quick Rust tests cannot compile or exercise Swift capture.
                    # Keep installer/resource packaging separate while requiring
                    # the native capture tests on the supported macOS runner.
                    for capture in ("build-core.sh", "swift build", "swift test"):
                        if operating_system == "macOS":
                            self.assertIn(capture, commands)
                        else:
                            self.assertNotIn(capture, commands)
                    if operating_system == "macOS":
                        self.assertLess(commands.index("swift test"), commands.index("--suite quick"))
                        self.assertNotIn("ctest --test-dir probes/windows-capture", commands)
                    else:
                        self.assertIn("mon_windows_capture_dependencies.py", commands)
                        self.assertIn("-DBUILD_TESTING=ON", commands)
                        self.assertIn("cmake --build probes/windows-capture/build --config Release", commands)
                        self.assertEqual(commands.count("ctest --test-dir"), 1)
                        self.assertIn("--output-on-failure --no-tests=error", commands)

    def test_reusable_full_and_manual_default_keep_packaging_and_native_checks(self):
        dispatch = self.events["workflow_dispatch"]["inputs"]["suite"]
        self.assertEqual(dispatch["default"], "full")
        self.assertEqual(set(dispatch["options"]), {"quick", "full"})
        for event, full, suite in (("workflow_dispatch", False, "full"),):
            windows = self.native_commands(event, full, suite, "Windows")
            self.assertIn("tauri:windows:qa:build", windows)
            self.assertIn("tauri:windows:store:build", windows)
            self.assertIn("mon_windows_preparation.py capture-tests", windows)
            self.assertIn("test_mon_windows_dpi.py", windows)
            self.assertIn("--suite full", windows)
            macos = self.native_commands(event, full, suite, "macOS")
            self.assertIn("build-core.sh", macos)
            self.assertIn("swift test", macos)
            self.assertIn("--suite full --swift-fixture", macos)
            for operating_system in ("Windows", "macOS"):
                self.assert_nextest_installed_before_native_tests(
                    self.native_steps(event, full, suite, operating_system))
            self.assertNotIn("--suite quick", windows + macos)
            self.assertNotIn("--processes", windows + macos)
            self.assertNotIn("--threads", windows + macos)
        self.assertIn("--suite quick", self.native_commands("workflow_dispatch", False, "quick"))

    def test_final_binaries_are_saved_only_by_explicit_main_packaging(self):
        for definition in self.workflow['jobs'].values():
            for step in definition.get('steps', []):
                if step.get('uses', '').startswith('actions/upload-artifact@'):
                    if step['with']['name'] in ('prepared-macos', 'release-windows', 'release-store'):
                        self.assertIn("env.MON_BUILD_RELEASE == 'true'", step['if'])
                        self.assertIn("env.MON_CI_FULL == 'true'", step['if'])

    def test_quick_and_full_keep_diagnostics_without_uploading_installers(self):
        for event, full, suite in (("pull_request", False, ""), ("push", False, ""),
                                   ("workflow_dispatch", False, "quick"),
                                   ("workflow_dispatch", False, "full"), ("schedule", True, "")):
            for operating_system in ("Windows", "macOS"):
                with self.subTest(event=event, full=full, suite=suite, os=operating_system):
                    uploads = {step["with"]["name"] for step in self.native_steps(event, full, suite, operating_system)
                               if step.get("uses", "").startswith("actions/upload-artifact@")}
                    expected = {"rust-tests-${{ runner.os }}"}
                    if operating_system == "Windows" and suite == "full":
                        expected |= {"minuteson-windows-x64-store-identity", "mon-windows-x64-qa-identity"}
                    self.assertEqual(uploads, expected)

    def test_nightly_uses_one_sha_and_main_has_independent_quick_and_security_results(self):
        daily = yaml.safe_load((release.ROOT / '.github/workflows/desktop-daily.yml').read_text())
        self.assertEqual(set(daily.get('on', daily.get(True))), {'schedule', 'workflow_dispatch'})
        self.assertTrue(daily['jobs']['validate']['with']['full'])
        self.assertTrue(daily['jobs']['security']['with']['full'])
        self.assertEqual(daily['jobs']['security']['with']['source_ref'], daily['jobs']['validate']['with']['source_ref'])
        self.assertNotIn('needs', daily['jobs']['security'])
        self.assertIn("github.event_name == 'workflow_dispatch'", daily['jobs']['validate']['with']['package_qa'])
        for os_name in ("Windows", "macOS"):
            commands = self.native_commands("schedule", True, "", os_name)
            self.assertIn("--suite full", commands)
            self.assertIn("mon_llama_runtime_check.py", commands)
            self.assertNotIn("tauri:windows:qa:build", commands)
            self.assertNotIn("tauri:windows:store:build", commands)
            self.assertNotIn("mon_macos_release.py --prepare", commands)
        self.assertNotIn('push', self.events)
        security = yaml.safe_load((release.ROOT / '.github/workflows/security.yml').read_text())
        events = security.get('on', security.get(True))
        self.assertNotIn('push', events)
        self.assertNotIn('schedule', events)
        for workflow, job in (('main-validation.yml', 'validate'), ('main-security.yml', 'security')):
            main = yaml.safe_load((release.ROOT / '.github/workflows' / workflow).read_text())
            self.assertEqual(main.get('on', main.get(True)), {'push': {'branches': ['main']}})
            self.assertEqual(set(main['jobs']), {job})
            self.assertEqual(set(main['jobs'][job]['with']), {'source_ref'})

    def test_gate_accepts_only_planned_skips_and_fails_when_scope_is_unavailable(self):
        gate = self.workflow['jobs']['gate']
        self.assertEqual(gate['if'], 'always()')
        script = '\n'.join(gate['steps'][0]['run'].splitlines()[1:-1])
        jobs = ('PYTHON', 'FRONTEND', 'BROWSER', 'NATIVE')
        for affected in ((), ('PYTHON',), ('BROWSER',), ('NATIVE',), ('FRONTEND', 'NATIVE'), jobs):
            values = {'MON_CHANGES': 'success'}
            for job in jobs:
                values['MON_REQUIRE_' + job] = str(job in affected).lower()
                values['MON_' + job] = 'success' if job in affected else 'skipped'
            with patch.dict(os.environ, values): exec(compile(script, 'ci-gate', 'exec'), {})
            for key in ('MON_CHANGES', *('MON_' + job for job in affected)):
                for result in ('failure', 'cancelled', 'skipped'):
                    with self.subTest(affected=affected, key=key, result=result), patch.dict(os.environ, {**values, key: result}):
                        with self.assertRaises(SystemExit): exec(compile(script, 'ci-gate', 'exec'), {})
            with patch.dict(os.environ, {**values, 'MON_REQUIRE_NATIVE': ''}):
                with self.assertRaises(SystemExit): exec(compile(script, 'ci-gate', 'exec'), {})

    def test_scoped_jobs_and_gate_use_the_same_classification_output(self):
        jobs = self.workflow['jobs']
        gate = jobs['gate']
        for job in ('python', 'frontend', 'browser', 'native'):
            with self.subTest(job=job):
                self.assertEqual(jobs['changes']['outputs'][job], f'${{{{ steps.scope.outputs.{job} }}}}')
                self.assertEqual(jobs[job]['if'], f"needs.changes.outputs.{job} == 'true'")
                self.assertIn(job, gate['needs'])
                self.assertEqual(gate['env']['MON_' + job.upper()], f'${{{{ needs.{job}.result }}}}')
                self.assertEqual(gate['env']['MON_REQUIRE_' + job.upper()],
                                 f'${{{{ needs.changes.outputs.{job} }}}}')

    def test_frontend_job_only_installs_dependencies_and_runs_unit_tests(self):
        frontend = self.workflow['jobs']['frontend']
        self.assertEqual(frontend['runs-on'], 'ubuntu-24.04')
        self.assertEqual([step['run'] for step in frontend['steps'] if 'run' in step],
                         ['npm ci --prefix app', 'npm --prefix app test'])

    def test_security_gate_rejects_scope_failure_and_unplanned_codeql_skips(self):
        workflow = yaml.safe_load((release.ROOT / '.github/workflows/security.yml').read_text())
        gate = workflow['jobs']['gate']
        self.assertEqual(gate['if'], 'always()')
        script = '\n'.join(gate['steps'][0]['run'].splitlines()[1:-1])
        values = {'MON_CHANGES': 'success', 'MON_POLICY': 'success', 'MON_DOCS': 'success',
                  'MON_CODEQL': 'success', 'MON_HAS_CODEQL': 'true', 'MON_PRIVATE': 'false'}
        for change in ({}, {'MON_HAS_CODEQL': 'false', 'MON_CODEQL': 'skipped'}):
            with patch.dict(os.environ, {**values, **change}): exec(compile(script, 'security-gate', 'exec'), {})
        for change in ({'MON_CHANGES': 'failure'}, {'MON_POLICY': 'cancelled'}, {'MON_DOCS': 'skipped'},
                       {'MON_HAS_CODEQL': ''}, {'MON_CODEQL': 'skipped'}):
            with patch.dict(os.environ, {**values, **change}):
                with self.assertRaises(SystemExit): exec(compile(script, 'security-gate', 'exec'), {})

    def test_docs_and_full_scope_run_through_the_actual_scope_program(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / 'output'
            with patch.dict(os.environ, {'MON_BASE': SHA, 'MON_FULL': 'false', 'GITHUB_OUTPUT': str(output)}), \
                    patch.object(scope.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0,
                        b'docs/guides/testing.md\0README.md\0AGENTS.md\0.github/pull_request_template.md\0'
                        b'.agents/skills/desktop-ui-quality/agents/openai.yaml\0'
                        b'third-party/notices/README.md\0tests/fixtures/audio-import/README.md\0')) as diff:
                scope.main()
                self.assertIn('--no-renames', diff.call_args.args[0])
            values = dict(line.split('=', 1) for line in output.read_text().splitlines())
            self.assertTrue(all(values[key] == 'false' for key in (*scope.CHECKS, 'has_codeql', 'code')))
            output.unlink()
            with patch.dict(os.environ, {'MON_BASE': SHA, 'MON_FULL': 'true', 'GITHUB_OUTPUT': str(output)}), patch.object(scope.subprocess, 'run') as diff:
                scope.main()
                diff.assert_not_called()
            values = dict(line.split('=', 1) for line in output.read_text().splitlines())
            self.assertEqual({key for key in scope.CHECKS if values[key] == 'true'}, EVERY_CHECK)


class SecurityPolicyTests(unittest.TestCase):
    def test_severity_boundary_unknown_and_exact_alias_exception(self):
        findings = [{"tool": "osv", "id": "OSV-test", "aliases": ["CVE-test"], "target": "npm:example@1", "score": value}
                    for value in (6.9, 7.0, 9.8, None)]
        self.assertEqual(len(security.blocked(findings, [])), 3)
        exception = {"tool": "osv", "id": "CVE-test", "target": "npm:example@1"}
        self.assertEqual(security.blocked(findings, [exception]), [])
        self.assertEqual(len(security.blocked(findings, [{**exception, "target": "npm:example@2"}])), 3)

    def test_pinned_native_sources_are_in_the_dependency_inventory(self):
        inventory = {(item["repository"], item.get("commit")) for item in security.native_dependencies()}
        # ONNX Runtime 1.28.2, whose C API headers are compiled into the sherpa worker.
        self.assertIn(("microsoft/onnxruntime", "33ca9628233dc8f002435e868d4c2e9f82766ca1"), inventory)

    def test_cvss_and_provider_severity_are_not_downgraded(self):
        advisory = {"severity": [{"type": "CVSS_V3", "score": "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H"}], "database_specific": {"severity": "LOW"}}
        self.assertEqual(security.score(advisory), 9.8)
        self.assertEqual(security.score({"database_specific": {"severity": "HIGH"}}), 7)
        self.assertIsNone(security.score({}))

    def test_aliases_share_score_and_maintenance_notices_remain_nonblocking(self):
        advisories = [{"id": "RUSTSEC-test", "aliases": ["GHSA-test"]},
                      {"id": "GHSA-test", "aliases": ["RUSTSEC-test"], "database_specific": {"severity": "MODERATE"}},
                      {"id": "unmaintained", "affected": [{"database_specific": {"informational": "unmaintained"}}]},
                      {"id": "unsound", "affected": [{"database_specific": {"informational": "unsound"}}]}]
        findings = security.osv_findings({"results": [{"packages": [{"package": {"ecosystem": "crates.io", "name": "example", "version": "1"}, "vulnerabilities": advisories}]}]})
        self.assertEqual(len(findings), 3)
        self.assertEqual([item["id"] for item in security.blocked(findings, [])], ["unsound"])

    def test_expired_overlong_future_and_blanket_exceptions_fail(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / ".github").mkdir()
            valid = {"tool": "osv", "id": "OSV-test", "target": "npm:example@1", "reason": "Reviewed reachability", "owner": "maintainer", "created": "2026-11-01", "expires": "2026-11-30"}
            for changes, fails in [({}, False), ({"expires": "2026-11-03"}, True), ({"expires": "2027-01-01"}, True), ({"created": "2026-11-10"}, True), ({"target": "*"}, True), ({"reason": " "}, True), ({"tool": "gitleaks"}, True)]:
                (root / ".github/security-exceptions.json").write_text(json.dumps({"exceptions": [{**valid, **changes}]}))
                if fails:
                    with self.assertRaises(ValueError):
                        security.exceptions(root, date(2026, 11, 3))
                else:
                    self.assertEqual(len(security.exceptions(root, date(2026, 11, 3))), 1)

    def test_sarif_suppression_cannot_bypass_repository_exception_policy(self):
        data = {"runs": [{"tool": {"driver": {"rules": [{"id": "unsafe", "properties": {"security-severity": "8.1"}}]}},
                          "results": [{"ruleId": "unsafe", "suppressions": [{"kind": "inSource"}], "locations": [{"physicalLocation": {"artifactLocation": {"uri": "app/test.rs"}}}]}]}]}
        findings = security.sarif_findings(data)
        self.assertEqual(len(security.blocked(findings, [])), 1)
        with self.assertRaises(ValueError):
            security.sarif_findings({"runs": []})

    def test_malformed_osv_and_service_failure_do_not_pass(self):
        with self.assertRaises(ValueError):
            security.osv_findings({})
        with patch.object(security, "request_json", side_effect=OSError("offline")), patch.object(security.subprocess, "run") as run:
            with tempfile.TemporaryDirectory() as temporary:
                output = Path(temporary)
                (output / "osv.json").write_text('{"results": []}')
                run.return_value.returncode = 0
                with self.assertRaises(OSError):
                    security.scan(output)

    def test_scope_selects_components_and_unknown_changes_fail_closed(self):
        cases = [(['docs/guides/testing.md', 'README.md'], set()),
                 (['app/src/main.ts'], {'browser'}), (['tools/mon_release.py'], {'python'}),
                 (['store/listings/ja-jp/description.txt', 'store/listings/ja-jp/screenshots/recording.png'], {'python'}),
                 (['app/src-tauri/src/storage.rs'], {'frontend', 'native'}),
                 (['crates/mon-contracts/src/model.rs'], {'browser', 'native'}),
                 (['.github/workflows/security.yml'], EVERY_CHECK),
                 (['new-directory/file.md'], EVERY_CHECK),
                 (['third-party/notice.md'], EVERY_CHECK)]
        for paths, expected in cases:
            self.assertEqual({key for key in scope.CHECKS if scope.select(paths)[key]}, expected, paths)
        result = scope.select(['app/src/main.ts'], main=True)
        self.assertEqual({key for key in scope.CHECKS if result[key]}, EVERY_CHECK)

    def test_recording_inputs_select_the_helper_only_integration_tests(self):
        for path in ('probes/windows-capture/main.cpp', 'probes/windows-capture/CMakeLists.txt',
                     'crates/mon-core/src/capture/wav.rs', 'crates/mon-core/src/media/voice.rs',
                     'crates/mon-capture-ffi/src/lib.rs', 'app/src-tauri/src/windows_integration_tests.rs',
                     'crates/mon-recording/src/capture_test/files.rs',
                     'crates/mon-storage/src/storage/recordings.rs',
                     'crates/mon-storage/src/storage/recordings/legacy.rs',
                     'crates/mon-storage/src/audio_finalization.rs',
                     'crates/mon-media/src/recording_segments/live.rs',
                     'app/src-tauri/src/recording_recovery.rs', 'app/src-tauri/src/recorder.rs',
                     'app/src-tauri/src/input_status/diagnostics.rs',
                     'tools/rust-test-suites.json', 'tools/mon_rust_suites.py', 'tools/mon_ci_scope.py',
                     'tools/mon_ci_native_tests.py', '.github/workflows/desktop-platform-build.yml',
                     # Built by the helper's CMake project or read by its CTest.
                     'crates/mon-core/src/media/m4a.rs', 'crates/mon-core/src/media/resampling.rs',
                     'crates/mon-core/src/hash.rs', 'crates/mon-core/src/lib.rs', 'crates/mon-core/Cargo.toml',
                     'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', '.cargo/config.toml',
                     'tools/mon_windows_capture_dependencies.py', 'tools/mon_windows_parity_assets.py',
                     'tests/fixtures/audio-import/manifest.json'):
            with self.subTest(path=path):
                self.assertTrue(scope.capture_integration([path]), path)
        for path in ('docs/guides/testing.md', 'app/src/main.ts', 'probes/windows-capture/README.md',
                     'crates/mon-processing/src/generation.rs', 'crates/mon-storage/src/storage/backup/archive.rs',
                     'crates/mon-contracts/src/model.rs', 'app/src-tauri/src/generation.rs',
                     'probes/macos-capture/Sources/MONMacOSCapture/App.swift', 'tests/test_mon_rust_suites.py',
                     'crates/mon-core/src/model.rs', 'app/src-tauri/Cargo.toml',
                     'tests/fixtures/audio-import/README.md', 'tests/contracts/model-recipes.json'):
            with self.subTest(path=path):
                self.assertFalse(scope.capture_integration([path]), path)
        self.assertTrue(scope.capture_integration(['docs/guides/testing.md', 'crates/mon-core/src/capture/wav.rs']))
        self.assertFalse(scope.capture_integration([]))
        # Without a diff the plan fails closed.
        self.assertTrue(scope.capture_integration(None))

    def test_worker_inputs_select_the_worker_and_helper_tests_in_a_native_job(self):
        for path in ('probes/inference-worker/worker.hpp', 'probes/inference-worker/CMakeLists.txt',
                     'probes/diarization-helper/main.rs', 'probes/diarization-helper/check.sh',
                     'tests/check_worker_log_paths.py', 'tests/check_transducer_segments.py',
                     'tools/mon_inference_runtime.py', 'tools/mon_windows_capture_dependencies.py',
                     'tools/mon_windows_parity_assets.py', 'rust-toolchain.toml',
                     'tools/mon_ci_scope.py', '.github/workflows/desktop-platform-build.yml'):
            with self.subTest(path=path):
                self.assertTrue(scope.worker_tests([path]), path)
                self.assertTrue(scope.select([path])["native"], path)
                plan, _ = scope.desktop_plan(scope.select([path]), [("M", path)])
                self.assertIn({"os": "macos-15", "scope": "desktop"}, plan["native_matrix"]["include"], path)
        for path in ('docs/guides/testing.md', 'app/src/main.ts', 'probes/inference-worker/README.md',
                     'probes/windows-capture/main.cpp', 'crates/mon-processing/src/generation.rs', 'Cargo.lock'):
            with self.subTest(path=path):
                self.assertFalse(scope.worker_tests([path]), path)
        self.assertFalse(scope.worker_tests([]))
        # Without a diff the plan fails closed.
        self.assertTrue(scope.worker_tests(None))

    def test_macos_helper_inputs_select_the_swift_tests_in_a_native_job(self):
        for path in ('probes/macos-capture/Sources/MONMacOSCapture/App.swift',
                     'probes/macos-capture/Tests/MONMacOSCaptureTests/TapFormatTests.swift',
                     'probes/macos-capture/Package.swift', 'probes/macos-capture/build-core.sh',
                     'probes/macos-capture/Info.plist', 'crates/mon-capture-ffi/src/lib.rs',
                     'crates/mon-capture-ffi/include/mon_capture.h', 'crates/mon-core/src/capture/wav.rs',
                     'crates/mon-core/src/model.rs', 'crates/mon-contracts/src/model.rs', 'Cargo.toml', 'Cargo.lock',
                     'rust-toolchain.toml', '.cargo/config.toml', 'tools/select-xcode.sh',
                     'tools/mon_ci_scope.py', '.github/workflows/desktop-platform-build.yml'):
            with self.subTest(path=path):
                self.assertTrue(scope.swift_tests([path]), path)
                plan, _ = scope.desktop_plan(scope.select([path]), [("M", path)])
                self.assertIn("macos-15", [job["os"] for job in plan["native_matrix"]["include"]], path)
        # main() selects the native job itself for changed fixtures.
        self.assertTrue(scope.swift_tests(['tests/fixtures/audio-import/manifest.json']))
        for path in ('docs/guides/testing.md', 'app/src/main.ts', 'probes/macos-capture/README.md',
                     'probes/windows-capture/main.cpp', 'crates/mon-processing/src/generation.rs',
                     'crates/mon-storage/src/storage.rs', 'app/src-tauri/src/recorder.rs'):
            with self.subTest(path=path):
                self.assertFalse(scope.swift_tests([path]), path)
        self.assertFalse(scope.swift_tests([]))
        # Without a diff the plan fails closed.
        self.assertTrue(scope.swift_tests(None))

    def test_swift_test_inputs_cover_every_crate_the_helper_links(self):
        root = Path(__file__).resolve().parents[1]
        pending, linked = [root / "crates/mon-capture-ffi"], set()
        while pending:
            crate = pending.pop()
            if crate in linked:
                continue
            linked.add(crate)
            manifest = tomllib.loads((crate / "Cargo.toml").read_text(encoding="utf8"))
            for table in ("dependencies", "build-dependencies"):
                pending.extend((crate / value["path"]).resolve() for value in manifest.get(table, {}).values()
                               if isinstance(value, dict) and "path" in value)
        self.assertGreater(len(linked), 1)
        for crate in linked:
            self.assertTrue(scope.swift_tests([f"{crate.relative_to(root).as_posix()}/src/lib.rs"]), crate)

    def test_scope_program_writes_the_swift_tests_output(self):
        def output(names, **environment):
            with tempfile.TemporaryDirectory() as temporary:
                target = Path(temporary) / "output.txt"
                values = {"MON_BASE": SHA, "MON_FULL": "false", "MON_MAIN": "false", "MON_DESKTOP": "true",
                          "MON_DESKTOP_PR": "true", "MON_SECURITY_PR": "false", "GITHUB_OUTPUT": str(target),
                          "GITHUB_STEP_SUMMARY": str(Path(temporary) / "summary"), **environment}
                changes = None if names is None else [("M", name) for name in names]
                with patch.dict(os.environ, values), patch.object(scope, "pr_changes", return_value=changes):
                    scope.main()
                return json.loads(dict(line.split("=", 1) for line in target.read_text().splitlines())["swift_tests"])
        unrelated = ["crates/mon-processing/src/generation.rs"]
        self.assertTrue(output(["crates/mon-core/src/capture/wav.rs"]))
        self.assertFalse(output(unrelated))
        self.assertTrue(output(None))
        self.assertTrue(output(unrelated, MON_FULL="true"))

    def test_scope_program_writes_the_capture_integration_output_for_pull_requests_and_runs(self):
        def outputs(changes, **environment):
            with tempfile.TemporaryDirectory() as temporary, chdir(temporary):
                root = Path(temporary)
                values = {"MON_BASE": SHA, "MON_FULL": "false", "MON_MAIN": "false", "MON_DESKTOP": "true",
                          "MON_DESKTOP_PR": "true", "MON_SECURITY_PR": "false",
                          "GITHUB_OUTPUT": str(root / "output.txt"), "GITHUB_STEP_SUMMARY": str(root / "summary"),
                          **environment}
                with patch.dict(os.environ, values), patch.object(scope, "pr_changes", return_value=changes), \
                        patch.object(scope, "changed_paths", return_value=None if changes is None else
                                     [path for _, path in changes]), redirect_stdout(io.StringIO()):
                    scope.main()
                result = dict(line.split("=", 1) for line in (root / "output.txt").read_text().splitlines())
                return json.loads(result["capture_integration"]), (root / "summary").read_text(encoding="utf-8")
        recording = [("M", "crates/mon-core/src/capture/wav.rs"), ("M", "docs/guides/testing.md")]
        unrelated = [("M", "crates/mon-processing/src/generation.rs")]
        flag, summary = outputs(recording)
        self.assertTrue(flag)
        self.assertIn("Windows recording helper integration tests: True", summary)
        self.assertFalse(outputs(unrelated)[0])
        self.assertFalse(outputs([("M", "docs/guides/testing.md")])[0])
        self.assertTrue(outputs(None)[0])
        # Main pushes decide from the pushed paths in the same way; a full or manual run always asks for them.
        self.assertTrue(outputs(recording, MON_DESKTOP_PR="false", MON_MAIN="true")[0])
        self.assertFalse(outputs(unrelated, MON_DESKTOP_PR="false", MON_MAIN="true")[0])
        self.assertTrue(outputs(unrelated, MON_FULL="true")[0])

    def test_rust_source_regressions_and_other_native_inputs_select_frontend(self):
        paths = (
            'app/src-tauri/src/storage/backup/scratch.rs',
            'app/src-tauri/src/generation.rs',
            'crates/mon-admission/src/data_maintenance.rs',
            'crates/mon-model-download/src/model_download.rs',
            'crates/mon-history/src/migration.rs',
            'crates/mon-integration-tests/src/storage_integration_tests/real_admission.rs',
            'app/src-tauri/release-entitlements/Info.plist',
            'app/src-tauri/release-entitlements/main.plist',
            'probes/macos-capture/Package.swift',
            'probes/macos-capture/build-bundle.sh',
            'probes/macos-capture/Sources/MONMacOSCapture/App.swift',
            'probes/macos-capture/Sources/MONMacOSCaptureCLI/App.swift',
        )
        for path in paths:
            with self.subTest(path=path):
                result = scope.select([path])
                self.assertEqual({key for key in scope.CHECKS if result[key]}, {'frontend', 'native'})
        for path in ('probes/macos-capture/build-bundle.sh.bak', 'app/src-tauri/release-entitlements/other.plist'):
            self.assertFalse(scope.select([path])['frontend'], path)

    def test_browser_covers_frontend_tests_for_mixed_pr_changes(self):
        result = scope.select(['app/src-tauri/src/generation.rs', 'app/src/main.tsx'])
        self.assertEqual({key for key in scope.CHECKS if result[key]}, {'browser', 'native'})

    def test_full_and_main_plans_run_the_frontend_unit_tests_only_in_the_browser_job(self):
        for result in (scope.select([], full=True), scope.select(['app/src/main.ts'], main=True),
                       scope.select(['.github/workflows/security.yml'])):
            self.assertEqual((result['browser'], result['frontend']), (True, False))
        workflow = yaml.safe_load((release.ROOT / '.github/workflows/desktop-platform-build.yml').read_text(encoding='utf8'))
        browser = {step.get('name'): step for step in workflow['jobs']['browser']['steps']}
        self.assertIn('npm test', browser['Frontend lint, tests and build']['run'])

    def test_desktop_pr_selects_only_reviewed_subsets(self):
        css = 'app/src/transcript-groups.css'
        updater = scope.UPDATER_SOURCE
        win = 'probes/windows-capture/live_wav_tests.cpp'
        mac = 'probes/macos-capture/Tests/MONMacOSCaptureTests/CaptureClockFixtureTests.swift'
        both = {os: 'desktop' for os in scope.NATIVE_OS}
        with patch.object(scope, 'updater_has_no_rust_dependents', return_value=True):
            cases = [
                ([('M', css)], {}, True),
                ([('M', css), ('A', 'docs/new.md')], {}, True),
                ([('M', css), ('M', 'app/src/style.css')], {}, False),
                ([('M', updater)], {os: 'updater' for os in scope.NATIVE_OS}, False),
                ([('M', win)], {'windows-2022': 'capture'}, False),
                ([('M', mac), ('M', win)], {os: 'capture' for os in scope.NATIVE_OS}, False),
                ([('D', win), ('A', 'app/tests/moved.cpp')], both, False),
                ([('M', 'crates/mon-media/src/clock.rs')], both, False),
                ([('A', 'crates/mon-media/src/wave.rs')], both, False),
                ([('D', 'crates/mon-media/src/wave.rs')], both, False),
                ([('M', 'crates/mon-models/src/recipe.rs')], both, False),
                ([('A', 'crates/mon-models/src/license.rs')], both, False),
                ([('D', 'crates/mon-models/src/license.rs')], both, False),
                ([('M', css), ('M', 'app/package-lock.json')], both, False),
                ([('M', updater), ('M', '.github/workflows/security.yml')], both, False),
            ]
            for changes, native, focused in cases:
                with self.subTest(changes=changes):
                    checks = scope.select([path for _, path in changes])
                    plan, _ = scope.desktop_plan(checks, changes)
                    self.assertEqual({job['os']: job['scope'] for job in plan['native_matrix']['include']}, native)
                    self.assertEqual(bool(plan['browser_suites']), focused)
                    if focused:
                        self.assertEqual(set(plan['browser_suites']),
                                         set(scope.BROWSER_SMOKE) | set(scope.FOCUSED_BROWSER[css]))
        with patch.object(scope, 'updater_has_no_rust_dependents', return_value=False):
            plan, _ = scope.desktop_plan(scope.select([updater]), [('M', updater)])
            self.assertTrue(all(job['scope'] == 'desktop' for job in plan['native_matrix']['include']))

    def test_desktop_pr_diff_keeps_additions_and_deletions_and_falls_back_on_error(self):
        rows = [('A', 'docs/moved.md'), ('D', 'app/src/style.css')]
        with patch.object(scope.subprocess, 'run', return_value=subprocess.CompletedProcess(
                [], 0, b'A\0docs/moved.md\0D\0app/src/style.css\0')):
            self.assertEqual(scope.pr_changes(SHA), rows)
        with patch.object(scope.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, b'')):
            self.assertEqual(scope.pr_changes(SHA), [])
        for exit_code, stdout in [(1, b''), (0, b'M\0'), (0, b'M\0\xff\0')]:
            with self.subTest(exit_code=exit_code, stdout=stdout):
                with patch.object(scope.subprocess, 'run', return_value=subprocess.CompletedProcess([], exit_code, stdout)):
                    self.assertIsNone(scope.pr_changes(SHA))

    def test_pr_codeql_skips_only_reviewed_presentation_styles(self):
        css = 'app/src/transcript-groups.css'
        samples = [
            ('.item { color: var(--text); }', False),
            ('@import "theme.css";', True),
            ('.item { background: URL(image.png); }', True),
            (r'.item { background: u\72l(image.png); }', True),
            ('.item { background: image-set("image.png"); }', True),
        ]
        for content, expected in samples:
            with self.subTest(content=content), patch.object(Path, 'read_text', return_value=content):
                values = scope.select([css])
                scope.security_pr_plan(values, [('M', css), ('A', 'docs/changed.md')])
                self.assertEqual(values['has_codeql'], expected)
                self.assertTrue(values['browser'])
        with patch.object(Path, 'read_text', side_effect=OSError):
            values = scope.select([css])
            scope.security_pr_plan(values, [('M', css)])
            self.assertTrue(values['has_codeql'])
        for status in ('A', 'D', 'T'):
            values = scope.select([css])
            scope.security_pr_plan(values, [(status, css)])
            self.assertTrue(values['has_codeql'])

    def test_pr_codeql_runs_boundary_languages_except_rust_and_swift(self):
        every_pr_language = {"actions", "javascript-typescript", "python", "c-cpp"}
        cases = {
            "app/src/ipc.ts": {"javascript-typescript"},
            "app/src-tauri/permissions/application.toml": {"javascript-typescript"},
            "app/src-tauri/src/voice/commands.rs": {"javascript-typescript"},
            "app/src-tauri/src/storage/analysis.rs": set(),
            "crates/mon-update-verify/src/main.rs": set(),
            "probes/windows-capture/wav_mixer_tests.cpp": {"c-cpp"},
            "probes/macos-capture/Sources/MONMacOSCapture/App.swift": set(),
            "crates/mon-capture-ffi/src/lib.rs": {"javascript-typescript", "c-cpp"},
            "Cargo.lock": {"javascript-typescript", "c-cpp"},
            "app/package-lock.json": every_pr_language,
            ".github/workflows/security.yml": every_pr_language,
            "unclassified/path": every_pr_language,
        }
        for path, expected in cases.items():
            with self.subTest(path=path):
                values = scope.select([path])
                dependencies_before = values['dependencies']
                scope.security_pr_plan(values, [('M', path)])
                self.assertEqual({job['language'] for job in values['codeql']['include']}, expected)
                self.assertEqual(values['has_codeql'], bool(expected))
                self.assertEqual(values['dependencies'], dependencies_before)

    def run_security_scope(self, changes, *, event='pull_request', full=False, source_ref=''):
        """Run the scope program with the environment that security.yml gives this event."""
        workflow = yaml.safe_load((release.ROOT / '.github/workflows/security.yml').read_text(encoding='utf-8'))
        classifier = next(step for step in workflow['jobs']['changes']['steps'] if step.get('id') == 'scope')
        context = {'inputs.full': full, 'inputs.source_ref': source_ref, 'github.event_name': event,
                   'github.ref': 'refs/pull/1/merge' if event == 'pull_request' else 'refs/heads/main'}
        environment = {
            key: str(DesktopWorkflowTests.expression(classifier['env'][key], context)).lower()
            for key in ('MON_FULL', 'MON_MAIN', 'MON_SECURITY_PR')
        }
        with tempfile.TemporaryDirectory() as temporary:
            output, summary = Path(temporary) / 'output', Path(temporary) / 'summary'
            environment.update(MON_BASE=SHA, MON_DESKTOP='false', MON_DESKTOP_PR='false',
                               GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY=str(summary))
            names = None if changes is None else [path for _, path in changes]
            with patch.dict(os.environ, environment), \
                    patch.object(scope, 'pr_changes', return_value=changes), \
                    patch.object(scope, 'changed_paths', return_value=names):
                scope.main()
            values = {key: json.loads(value) for key, value in
                      (line.split('=', 1) for line in output.read_text().splitlines())}
            text = summary.read_text(encoding='utf-8') if summary.is_file() else ''
        return values, {job['language'] for job in values['codeql']['include']}, text

    def test_pr_summary_names_omitted_languages_and_the_gate_accepts_the_plan(self):
        workflow = yaml.safe_load((release.ROOT / '.github/workflows/security.yml').read_text(encoding='utf-8'))
        script = '\n'.join(workflow['jobs']['gate']['steps'][0]['run'].splitlines()[1:-1])
        cases = (
            ('crates/mon-processing/src/generation.rs', set(), 'rust'),
            ('probes/macos-capture/Sources/MONMacOSCapture/App.swift', set(), 'rust, swift'),
            ('app/src/ipc.ts', {'javascript-typescript'}, 'rust'),
            ('.github/workflows/security.yml',
             {'actions', 'javascript-typescript', 'python', 'c-cpp'}, 'rust, swift'),
            ('app/src/style.css', {'javascript-typescript'}, None),
            ('tools/mon_release.py', {'python'}, None),
        )
        for path, expected, omitted in cases:
            with self.subTest(path=path):
                values, languages, summary = self.run_security_scope([('M', path)])
                self.assertEqual(languages, expected)
                self.assertEqual(values['has_codeql'], bool(expected))
                if omitted:
                    self.assertIn(f'{omitted} omitted on PRs (analyzed by main pushes, nightly and manual runs)',
                                  summary)
                    self.assertNotIn('No code changes', summary)
                else:
                    self.assertNotIn('omitted on PRs', summary)
                results = {'MON_CHANGES': 'success', 'MON_POLICY': 'success', 'MON_DOCS': 'success',
                           'MON_CODEQL': 'success' if expected else 'skipped',
                           'MON_HAS_CODEQL': str(values['has_codeql']).lower(), 'MON_PRIVATE': 'false'}
                with patch.dict(os.environ, results):
                    exec(compile(script, 'security-gate', 'exec'), {})

    def test_pr_without_a_diff_selects_every_pr_language(self):
        values, languages, summary = self.run_security_scope(None)
        self.assertEqual(languages, {'actions', 'javascript-typescript', 'python', 'c-cpp'})
        self.assertTrue(values['dependencies'])
        self.assertIn('Diff unavailable: all PR CodeQL languages selected', summary)
        self.assertIn('rust, swift omitted on PRs', summary)

    def test_main_nightly_and_manual_security_runs_keep_all_six_languages(self):
        every_language = {'actions', 'javascript-typescript', 'python', 'rust', 'c-cpp', 'swift'}
        runs = (
            ('main push', {'event': 'push', 'source_ref': SHA}),
            ('nightly', {'event': 'schedule', 'full': True, 'source_ref': SHA}),
            ('manual', {'event': 'workflow_dispatch'}),
            ('release candidate', {'event': 'workflow_dispatch', 'full': True, 'source_ref': SHA}),
        )
        paths = (
            'crates/mon-processing/src/generation.rs',
            'probes/macos-capture/Sources/MONMacOSCapture/App.swift',
            'app/src/ipc.ts', 'app/src/style.css', '.github/workflows/security.yml',
        )
        for run, arguments in runs:
            for path in paths:
                with self.subTest(run=run, path=path):
                    values, languages, summary = self.run_security_scope([('M', path)], **arguments)
                    self.assertEqual(languages, every_language)
                    self.assertTrue(values['has_codeql'])
                    self.assertNotIn('omitted on PRs', summary)

    def test_security_workflow_uses_pr_selection_and_exact_sha_for_sarif_upload(self):
        workflow = yaml.safe_load((release.ROOT / '.github/workflows/security.yml').read_text(encoding='utf-8'))
        classifier = next(step for step in workflow['jobs']['changes']['steps'] if step.get('id') == 'scope')
        self.assertIn("github.event_name == 'pull_request'", classifier['env']['MON_SECURITY_PR'])
        self.assertIn("github.event_name == 'schedule'", classifier['env']['MON_FULL'])
        analyze = next(step for step in workflow['jobs']['codeql']['steps']
                       if step.get('uses', '').startswith('github/codeql-action/analyze@'))
        self.assertEqual(analyze['with']['upload'], "${{ inputs.source_ref == '' || inputs.source_ref == github.sha }}")

    def test_desktop_browser_selection_names_real_suites_and_greps_exactly_them(self):
        # Playwright's --grep silently ignores an alternative that matches no test.
        names = json.loads(subprocess.run(
            ["node", "--input-type=module", "-e",
             "import { browserSuites } from './app/tests/browser-suites.mjs';"
             "console.log(JSON.stringify(browserSuites.map(([name]) => name)))"],
            cwd=release.ROOT, capture_output=True, check=True, encoding="utf-8").stdout)
        listed = {*scope.BROWSER_SMOKE, *(suite for suites in scope.FOCUSED_BROWSER.values() for suite in suites)}
        self.assertEqual(listed - set(names), set())
        for path in scope.FOCUSED_BROWSER:
            with self.subTest(path=path):
                plan, _ = scope.desktop_plan(scope.select([path]), [("M", path)])
                # Playwright matches --grep against "<project> <file> <title>".
                selected = {name for name in names
                            if re.search(plan["browser_grep"], f"chromium regression.spec.mjs {name}")}
                self.assertEqual(selected, set(plan["browser_suites"]))

    def test_desktop_full_does_not_use_pr_subset(self):
        checks = scope.select([], full=True)
        plan, _ = scope.desktop_plan(checks, None)
        self.assertEqual((plan['browser_suites'], plan['browser_grep']), ((), '.*'))
        self.assertEqual(plan['native_matrix']['include'],
                         [{'os': os, 'scope': 'desktop'} for os in scope.NATIVE_OS])

    def test_desktop_pr_missing_diff_writes_full_plan_for_the_gate(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "output"
            summary = Path(temporary) / "summary"
            with patch.dict(os.environ, {
                "MON_BASE": "unavailable", "MON_FULL": "false", "MON_DESKTOP": "true",
                "MON_DESKTOP_PR": "true", "GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(summary),
            }):
                scope.main()
            values = dict(line.split("=", 1) for line in output.read_text().splitlines())
            self.assertEqual({key for key in scope.CHECKS if values[key] == "true"}, EVERY_CHECK)
            self.assertEqual(json.loads(values["native_matrix"])["include"],
                             [{"os": os, "scope": "desktop"} for os in scope.NATIVE_OS])
            self.assertEqual(json.loads(values["browser_suites"]), [])
            self.assertIn("Diff unavailable", summary.read_text())


class RustPullRequestScopeTests(unittest.TestCase):
    def run_scope(self, changes, **environment):
        with tempfile.TemporaryDirectory() as temporary, chdir(temporary):
            root = Path(temporary)
            values = {"MON_BASE": SHA, "MON_FULL": "false", "MON_MAIN": "false", "MON_DESKTOP": "true",
                      "MON_DESKTOP_PR": "true", "MON_SECURITY_PR": "false",
                      "GITHUB_OUTPUT": str(root / "output.txt"), "GITHUB_STEP_SUMMARY": str(root / "summary"),
                      **environment}
            with patch.dict(os.environ, values), patch.object(scope, "pr_changes", return_value=changes), \
                    patch.object(scope, "changed_paths", return_value=None), redirect_stdout(io.StringIO()):
                scope.main()
            outputs = dict(line.split("=", 1) for line in (root / "output.txt").read_text().splitlines())
            outputs = {key: json.loads(value) for key, value in outputs.items()}
            summary = root / "summary"
            return outputs, summary.read_text(encoding="utf-8") if summary.is_file() else ""

    def test_pr_rust_sources_also_run_the_tests_that_read_them(self):
        change = [("M", "crates/mon-processing/src/generation.rs"), ("M", "docs/guides/testing.md")]
        outputs, _ = self.run_scope(change)
        self.assertEqual(outputs["native_matrix"]["include"],
                         [{"os": label, "scope": "desktop"} for label in scope.NATIVE_OS])
        # Tests outside Cargo's graph read Rust sources.
        self.assertEqual((outputs["python"], outputs["frontend"], outputs["browser"]), (True, True, False))

    def test_prs_keep_checks_for_inputs_outside_the_cargo_graph(self):
        for name in ("app/tests/fixtures/model-license-llama-b11960-macos.json",
                     "tests/contracts/model-recipes.json", "tests/fixtures/audio-import/manifest.json"):
            with self.subTest(name=name):
                self.assertTrue((release.ROOT / name).parent.is_dir())
                outputs, _ = self.run_scope([("M", name)])
                self.assertTrue(outputs["native"])
                self.assertEqual(len(outputs["native_matrix"]["include"]), 2)
        # Their reviewed guidance file stays a documentation change.
        outputs, _ = self.run_scope([("M", "tests/fixtures/audio-import/README.md")])
        self.assertFalse(outputs["native"])
        for name in ("Cargo.lock", ".cargo/config.toml", "rust-toolchain.toml"):
            with self.subTest(name=name):
                outputs, _ = self.run_scope([("M", name)])
                self.assertEqual((outputs["native"], outputs["python"], outputs["browser"]), (True, True, True))
                self.assertEqual(outputs["browser_suites"], [])
        outputs, _ = self.run_scope([("M", "app/src/main.ts")])
        self.assertFalse(outputs["native"])

    def test_workflow_runs_every_workspace_library_and_keeps_the_gate(self):
        jobs = yaml.safe_load((release.ROOT / ".github/workflows/desktop-platform-build.yml")
                              .read_text(encoding="utf-8"))["jobs"]
        native = jobs["native"]
        # Every workspace library is built and run by the native entry, once per job.
        self.assertFalse([step for step in native["steps"] if "cargo test" in step.get("run", "")])
        from mon_ci_native_tests import selection_arguments
        self.assertIn("--workspace", selection_arguments(release.ROOT, False))
        self.assertEqual(jobs["gate"]["needs"], ["changes", "python", "frontend", "browser", "native"])


class SecurityToolPinTests(unittest.TestCase):
    """Scanners come from standard, pinned sources; the checks and stop conditions stay."""

    def setUp(self):
        self.workflows = {path.name: yaml.safe_load(path.read_text(encoding="utf-8"))
                          for path in (release.ROOT / ".github/workflows").glob("*.yml")}
        self.policy = self.workflows["security.yml"]["jobs"]["policy"]
        self.steps = {step.get("name"): step for step in self.policy["steps"]}

    def scans(self, base):
        selected = []
        for name in ("Redacted secret scan of the PR commits", "Redacted secret scan of the full history"):
            condition = self.steps[name]["if"].removeprefix("${{ ").removesuffix(" }}")
            self.assertIn(condition, ("github.event.pull_request.base.sha",
                                      "!github.event.pull_request.base.sha"))
            if bool(base) != condition.startswith("!"):
                selected.append(self.steps[name])
        return selected

    def test_container_actions_are_digest_pinned_and_only_run_on_linux_runners(self):
        images = []
        for workflow, definition in self.workflows.items():
            for job in definition["jobs"].values():
                for step in job.get("steps", []):
                    uses = step.get("uses", "")
                    if uses.startswith("docker://"):
                        with self.subTest(workflow=workflow, image=uses):
                            self.assertEqual(job["runs-on"], "ubuntu-24.04")
                            self.assertRegex(uses, r"\Adocker://[a-z0-9./-]+:v?\d+\.\d+\.\d+@sha256:[0-9a-f]{64}\Z")
                        images.append(uses.removeprefix("docker://").split(":")[0])
        self.assertEqual(sorted(images), ["ghcr.io/gitleaks/gitleaks", "ghcr.io/gitleaks/gitleaks",
                                          "rhysd/actionlint"])

    def test_actionlint_keeps_the_checks_of_the_previous_runner_install(self):
        step = self.steps["Workflow validation"]
        self.assertTrue(step["uses"].startswith("docker://rhysd/actionlint:"))
        # shellcheck stays off; the image's pyflakes was not available to the previous binary.
        self.assertEqual(step["with"], {"args": "-shellcheck= -pyflakes="})
        self.assertNotIn("if", step)
        self.assertEqual(self.steps["Exception policy validation"]["run"], "python tools/mon_security.py exceptions")

    def test_gitleaks_scans_pr_commits_or_the_full_history_with_the_same_arguments(self):
        checkout = self.policy["steps"][0]
        self.assertEqual(checkout["with"]["fetch-depth"], 0)
        base = "github.event.pull_request.base.sha"
        pull, = self.scans(base=SHA)
        full, = self.scans(base=None)
        arguments = "git --redact=100 --config .gitleaks.toml"
        self.assertEqual(full["with"], {"args": arguments})
        self.assertEqual(pull["with"], {"args": arguments + f" --log-opts=${{{{ {base} }}}}..${{{{ github.event.pull_request.head.sha }}}}"})
        for step in (pull, full):
            # The container runs as root over the runner's checkout; Git must trust it.
            self.assertEqual(step["env"], {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "safe.directory",
                                           "GIT_CONFIG_VALUE_0": "/github/workspace"})
        self.assertEqual(pull["uses"], full["uses"])

    def test_osv_scanner_comes_from_the_pinned_action_before_the_unchanged_gate(self):
        names = [step.get("name") for step in self.policy["steps"]]
        install = self.steps["Install pinned OSV-Scanner"]
        scan = self.steps["Dependency and native-engine vulnerabilities"]
        self.assertRegex(install["uses"], r"\Ataiki-e/install-action@[0-9a-f]{40}\Z")
        self.assertEqual(install["with"]["fallback"], "none")
        self.assertRegex(install["with"]["tool"], r"\Aosv-scanner@\d+\.\d+\.\d+\Z")
        self.assertEqual(install["if"], scan["if"])
        self.assertEqual(scan["run"], "python tools/mon_security.py scan")
        self.assertLess(names.index("Install pinned OSV-Scanner"),
                        names.index("Dependency and native-engine vulnerabilities"))

    def test_the_custom_downloader_is_gone(self):
        self.assertFalse((release.ROOT / "tools/mon_ci_tools.py").exists())
        self.assertFalse((release.ROOT / "tools/security-tools.json").exists())
        for path in [release.ROOT / "Makefile", *(release.ROOT / ".github/workflows").glob("*.yml")]:
            with self.subTest(path=path.name):
                text = path.read_text(encoding="utf-8")
                self.assertNotIn("mon_ci_tools", text)
                self.assertNotIn(".cache/security-tools", text)

    def test_local_check_requires_the_pinned_versions_before_scanning(self):
        makefile = (release.ROOT / "Makefile").read_text(encoding="utf-8")
        recipe = makefile.split("\ncheck-security:\n", 1)[1].split("\n\n", 1)[0]
        self.assertEqual([line.strip() for line in recipe.splitlines()], [
            "python3 tools/mon_security.py tools",
            "actionlint -shellcheck=''",
            "gitleaks git --redact=100 --config .gitleaks.toml",
            "python3 tools/mon_security.py scan",
        ])
        pinned = security.pinned_versions()
        self.assertEqual(set(pinned), {"actionlint", "gitleaks", "osv-scanner"})
        outputs = {"actionlint": f"{pinned['actionlint']}\ninstalled by downloading from release page\n",
                   "gitleaks": f"{pinned['gitleaks']}\n",
                   "osv-scanner": f"osv-scanner version: {pinned['osv-scanner']}\nosv-scalibr version: 0.0.1\n"}

        def answer(command, **_):
            return subprocess.CompletedProcess(command, 0, outputs[command[0]])
        with patch.object(security.subprocess, "run", side_effect=answer):
            self.assertEqual(security.check_tools(), pinned)
        outputs["gitleaks"] = "8.0.0\n"
        del outputs["actionlint"]

        def missing(command, **options):
            if command[0] not in outputs:
                raise FileNotFoundError(command[0])
            return answer(command, **options)
        with patch.object(security.subprocess, "run", side_effect=missing):
            with self.assertRaises(ValueError) as raised:
                security.check_tools()
        message = str(raised.exception)
        self.assertIn(f"gitleaks {pinned['gitleaks']} is required (found 8.0.0)", message)
        self.assertIn(f"https://github.com/gitleaks/gitleaks/releases/tag/v{pinned['gitleaks']}", message)
        self.assertIn(f"actionlint {pinned['actionlint']} is required (not found on PATH)", message)
        self.assertNotIn("osv-scanner", message)

    def test_dependency_scan_uses_the_scanner_on_the_search_path(self):
        with tempfile.TemporaryDirectory() as temporary, patch.object(
                security.subprocess, "run", return_value=subprocess.CompletedProcess([], 127)) as run:
            with self.assertRaisesRegex(ValueError, "OSV scanner failed"):
                security.scan(Path(temporary) / "output", root=Path(temporary))
        self.assertEqual(run.call_args.args[0][:2], ["osv-scanner", "scan"])


class DocumentationTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        (self.root / "docs").mkdir()
        (self.root / "README.md").write_text("[Docs](docs/index.md)\n")
        (self.root / "docs/index.md").write_text('---\nokf_version: "0.2"\n---\n[Guide](guide.md)\n')
        self.guide = self.root / "docs/guide.md"
        self.guide.write_text('---\ntype: Guide\ntitle: Test\ndescription: Test\ntags: [test]\nstatus: stable\nsources:\n  - resource: https://example.com/spec\n---\n# 日本語の見出し\n\n[Self](#日本語の見出し)\n')

    def test_valid_bundle_or_orphan(self):
        self.assertEqual(docs.validate(self.root), [])
        (self.root / "docs/orphan.md").write_text(self.guide.read_text())
        self.assertEqual(len(docs.validate(self.root)), 1)
        self.assertTrue(any("unreachable" in error for error in docs.validate(self.root)))

    def test_pages_are_reachable_through_directory_and_anchor_links(self):
        (self.root / "docs/area").mkdir()
        (self.root / "docs/area/index.md").write_text("# Area\n\n[Page](page.md#日本語の見出し)\n")
        (self.root / "docs/area/page.md").write_text(self.guide.read_text())
        self.guide.write_text(self.guide.read_text() + "\n[Area](area/)\n")
        self.assertEqual(docs.validate(self.root), [])

    def test_link_targets_and_anchors_are_left_to_lychee(self):
        self.guide.write_text(self.guide.read_text() + "\n[Bad](#does-not-exist)\n[Missing](missing.rs)\n")
        self.assertEqual(docs.validate(self.root), [])

    def test_invalid_yaml_type_is_rejected(self):
        self.guide.write_text(self.guide.read_text().replace("type: Guide", "type: ''"))
        self.assertTrue(any("type" in error for error in docs.validate(self.root)))

    def test_historical_sources_checked_at_commit_not_current_path(self):
        subprocess.run(["git", "init", "-q", str(self.root)], check=True)
        old = self.root / "historical.rs"
        old.write_text("old source")
        subprocess.run(["git", "add", "."], cwd=self.root, check=True)
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "fixture"], cwd=self.root, check=True)
        commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=self.root).decode().strip()
        old.unlink()
        self.guide.write_text(self.guide.read_text().replace("https://example.com/spec", f"https://github.com/s-kodani/minuteson/blob/{commit}/historical.rs"))
        self.assertEqual(docs.validate(self.root), [])
        self.guide.write_text(self.guide.read_text().replace("historical.rs", "missing.rs"))
        self.assertTrue(any("source does not exist" in error for error in docs.validate(self.root)))

    def test_html_diagram_code_facts_must_match_the_implementation(self):
        (self.root / "src").mkdir()
        source = self.root / "src/limits.rs"
        source.write_text("pub const LIMIT: u64 = 120;\n")
        (self.root / "docs/diagrams").mkdir()
        page = self.root / "docs/diagrams/flow.html"
        fact = {"label": "上限", "file": "src/limits.rs", "pattern": r"LIMIT: u64 = ([0-9]+);", "expect": "120"}
        page.write_text('<script type="application/json" id="code-facts">' + json.dumps({"facts": [fact]}) + "</script>")
        self.assertEqual(docs.validate(self.root), [])
        source.write_text("pub const LIMIT: u64 = 60;\n")
        self.assertTrue(any("code fact changed (上限)" in error for error in docs.validate(self.root)))
        source.unlink()
        self.assertTrue(any("code fact file is missing" in error for error in docs.validate(self.root)))
        page.write_text("<p>no facts</p>")
        self.assertTrue(any("missing code-facts" in error for error in docs.validate(self.root)))


class DocumentationLinkCheckTests(unittest.TestCase):
    """CI and make check-docs run the same offline lychee check of local links and anchors."""
    def test_ci_uses_the_commit_pinned_action_and_version_on_the_same_files_as_make(self):
        workflow = yaml.safe_load((release.ROOT / ".github/workflows/security.yml").read_text(encoding="utf-8"))
        steps = workflow["jobs"]["docs"]["steps"]
        step = next(item for item in steps if item.get("uses", "").startswith("lycheeverse/lychee-action@"))
        self.assertRegex(step["uses"], r"\Alycheeverse/lychee-action@[0-9a-f]{40}\Z")
        self.assertRegex(step["with"]["lycheeVersion"], r"\Av\d+\.\d+\.\d+\Z")
        self.assertNotIn("if", step)
        self.assertNotIn("fail", step["with"])
        makefile = (release.ROOT / "Makefile").read_text(encoding="utf-8")
        recipe = re.search(r"^check-docs:\n((?:\t.*\n)+)", makefile, re.M)[1].splitlines()
        self.assertEqual(recipe, ["\tpython3 tools/mon_docs.py", "\tlychee " + step["with"]["args"]])
        guide = (release.ROOT / "docs/guides/devsecops.md").read_text(encoding="utf-8")
        self.assertIn(step["with"]["lycheeVersion"].removeprefix("v"), guide)

    def test_standard_configuration_checks_only_local_links_with_anchors(self):
        config = tomllib.loads((release.ROOT / "lychee.toml").read_text(encoding="utf-8"))
        self.assertEqual(config, {"offline": True, "include_fragments": "anchor-only",
                                  "index_files": ["index.md", "."], "no_progress": True})


class ReleaseTests(unittest.TestCase):
    def test_github_client_compares_a_resolved_commit_to_main(self):
        api = release.GitHub(repository="owner/repo", token="test-token")
        with patch.object(release.urllib.request, "urlopen") as urlopen:
            urlopen.return_value.__enter__.return_value.read.return_value = b'{"status":"identical"}'
            self.assertEqual(api.call(f"/compare/{SHA}...main"), {"status": "identical"})
            request = urlopen.call_args.args[0]
            self.assertEqual(request.full_url, f"https://api.github.com/repos/owner/repo/compare/{SHA}...main")
            with self.assertRaisesRegex(ValueError, "invalid GitHub endpoint"):
                api.call("/compare/not-a-commit...main")
            urlopen.assert_called_once()

    def test_draft_state_patch_keeps_the_release_tag(self):
        api = release.GitHub(repository="owner/repo", token="test-token")
        draft = Provider().value
        with patch.object(api, "call") as call:
            api.save_state(draft, {"status": "claimed"}, target_commitish=SHA)
            endpoint, payload, method = call.call_args.args
            self.assertEqual((endpoint, method), ("/releases/123", "PATCH"))
            self.assertEqual(payload["tag_name"], "v1.2.3")
            self.assertEqual(payload["target_commitish"], SHA)
            api.save_state(draft, {"status": "claimed"})
            self.assertEqual(call.call_args.args[1]["tag_name"], "v1.2.3")

    @staticmethod
    def candidate_files(root):
        (root / 'app.dmg').write_bytes(b'verified binary')
        expected = artifacts.digest(root / 'app.dmg')
        manifest = {'schemaVersion': 2, 'sourceSha': SHA, 'tag': 'v1.2.3',
                    'producer': {'kind': 'main-build', 'runId': 42, 'runAttempt': 1, 'event': 'push'},
                    'publicFiles': {'app.dmg': expected}}
        (root / 'release-manifest.json').write_text(json.dumps(manifest))
        hashes = {'app.dmg': expected, 'release-manifest.json': artifacts.digest(root / 'release-manifest.json')}
        (root / 'SHA256SUMS').write_text(''.join(f'{value}  {name}\n' for name, value in sorted(hashes.items())))
        (root / 'provenance.json').write_text('{}')

    def test_draft_without_checkbox_attaches_idempotently_and_never_publishes(self):
        api = Provider()
        saved = {'artifactId': 7, 'runId': 42, 'sourceSha': SHA}
        def download(argv, **kwargs):
            self.candidate_files(Path(argv[argv.index('--dir') + 1]))
        with patch.dict(os.environ, {'GITHUB_REF': 'refs/heads/main'}), \
                patch.object(main_build, 'find_candidate', return_value=saved), \
                patch.object(release.subprocess, 'run', side_effect=download) as run, \
                patch.object(provenance, 'verify_manifest', return_value=({}, 42)):
            release.discover(api)
            api.value['body'] += '\nEdited release notes'
            release.discover(api)
        self.assertEqual(api.value['target_commitish'], SHA)
        self.assertTrue(api.value['draft'])
        self.assertEqual(release.state(api.value)['status'], 'attached')
        self.assertEqual(len(api.uploads), 4)
        self.assertEqual(api.dispatches, [])
        run.assert_called_once()

    def test_partial_attachment_resumes_but_conflicting_or_unexpected_assets_stop(self):
        saved = {'artifactId': 7, 'runId': 42, 'sourceSha': SHA}
        with tempfile.TemporaryDirectory() as temporary, patch.object(provenance, 'verify_manifest', return_value=({}, 42)):
            root = Path(temporary)
            self.candidate_files(root)
            api = Provider()
            api.value['target_commitish'] = SHA
            expected = release.asset_metadata({'app.dmg': root / 'app.dmg'})
            api.value['assets'] = [{'name': 'app.dmg', **expected['app.dmg']}]
            release.attach(api, 123, SHA, saved, root)
            self.assertEqual(len(api.uploads), 3)
            self.assertTrue(api.value['draft'])
            for changes in ({'name': 'unknown.exe'}, {'digest': 'sha256:bad'}, {'size': 0}):
                api = Provider()
                api.value['target_commitish'] = SHA
                api.value['assets'] = [{'name': 'app.dmg', **expected['app.dmg'], **changes}]
                with self.assertRaises(ValueError): release.attach(api, 123, SHA, saved, root)
                self.assertEqual(api.uploads, [])

    def test_missing_candidate_or_changed_source_never_dispatches_a_rebuild(self):
        api = Provider()
        with patch.dict(os.environ, {'GITHUB_REF': 'refs/heads/main'}), patch.object(main_build, 'find_candidate', return_value=None):
            with self.assertRaises(ValueError): release.discover(api)
        self.assertEqual(api.dispatches, [])
        self.assertEqual(api.uploads, [])
        api.compare_status = 'diverged'
        with self.assertRaises(ValueError): release.candidate(api, api.value)
        with patch.dict(os.environ, {'GITHUB_REF': 'refs/heads/feature'}):
            with self.assertRaises(ValueError): release.discover(api)

    def test_changed_bytes_and_published_release_are_rejected_before_upload(self):
        api = Provider()
        api.value['target_commitish'] = SHA
        saved = {'artifactId': 7, 'runId': 42, 'sourceSha': SHA}
        with tempfile.TemporaryDirectory() as temporary, patch.object(provenance, 'verify_manifest', return_value=({}, 42)):
            root = Path(temporary)
            self.candidate_files(root)
            (root / 'app.dmg').write_bytes(b'tampered')
            with self.assertRaises(ValueError): release.attach(api, 123, SHA, saved, root)
            self.candidate_files(root)
            api.value['draft'] = False
            with self.assertRaises(ValueError): release.attach(api, 123, SHA, saved, root)
        self.assertEqual(api.uploads, [])

    def test_version_and_draft_validation_reject_untrusted_values(self):
        release.validate_versions('v1.2.3', versions)
        for tag in ('v1.2.4', 'v01.2.3', 'v1.2.3-beta', '$(false)', '../v1.2.3'):
            with self.assertRaises(ValueError): release.validate_versions(tag, versions)
        api = Provider()
        for change in ({'target_commitish': 'feature'}, {'draft': False}, {'prerelease': True}):
            with self.assertRaises(ValueError): release.validate_draft({**api.value, **change})

    def test_artifact_assembly_rejects_wrong_commit_and_changed_payload(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "macos-receipt.json").write_text(json.dumps({"sourceSha": "2" * 40, "flavor": "macos"}))
            with patch.object(release, "validate_versions"):
                with self.assertRaises(ValueError):
                    artifacts.assemble(root, root / "public", SHA, "v1.2.3")

    def test_main_assembly_binds_all_flavors_to_one_run_and_keeps_msix_private(self):
        with tempfile.TemporaryDirectory() as temporary, patch.dict(os.environ, {
            'MON_MAIN_CANDIDATE': 'true', 'GITHUB_RUN_ID': '42', 'GITHUB_RUN_ATTEMPT': '2', 'GITHUB_EVENT_NAME': 'push',
        }):
            root = Path(temporary)
            for flavor, suffix, status in (('macos', 'dmg', 'developer_id_signed_and_notarized'),
                                           ('windows', 'exe', 'unsigned_verified'),
                                           ('store', 'msix', 'store_payload_verified_unsigned')):
                binary, bom = root / ('app.' + suffix), root / (flavor + '.cdx.json')
                binary.write_bytes(b'inert fixture')
                bom.write_text('{}')
                (root / (flavor + '-receipt.json')).write_text(json.dumps({
                    'schemaVersion': 1, 'sourceSha': SHA, 'flavor': flavor, 'verification': status,
                    'binary': binary.name, 'sha256': artifacts.digest(binary), 'bytes': binary.stat().st_size,
                    'sbom': bom.name, 'sbomSha256': artifacts.digest(bom),
                }))
            tag = 'v' + json.loads((artifacts.ROOT / 'app/package.json').read_text())['version']
            version = tag[1:]
            name = f"MinutesOn_{version}_aarch64.app.tar.gz"
            (root / name).write_bytes(b"synthetic update archive")
            (root / (name + ".sig")).write_text("synthetic signature")
            (root / "latest.json").write_text(json.dumps({"version": version, "platforms": {"darwin-aarch64": {
                "signature": "synthetic signature", "url": f"https://github.com/s-kodani/minuteson/releases/download/{tag}/{name}"
            }}}))
            record = json.loads((root / "macos-receipt.json").read_text())
            record["updaterFiles"] = {n: artifacts.digest(root / n) for n in (name, name + ".sig", "latest.json")}
            (root / "macos-receipt.json").write_text(json.dumps(record))
            artifacts.assemble(root, root / 'public', SHA, tag)
            manifest = json.loads((root / 'public/release-manifest.json').read_text())
            self.assertEqual(manifest['schemaVersion'], 2)
            self.assertEqual(manifest['producer'], {'kind': 'main-build', 'runId': 42, 'runAttempt': 2, 'event': 'push'})
            self.assertFalse((root / 'public/app.msix').exists())
            self.assertIn('store.cdx.json', manifest['publicFiles'])
            self.assertIn('latest.json', manifest['publicFiles'])
            self.assertIn(name, manifest['publicFiles'])
            (root / name).write_bytes(b"tampered archive")
            with self.assertRaises(ValueError):
                artifacts.assemble(root, root / "tampered", SHA, tag)
            (root / "latest.json").unlink()
            with self.assertRaises(FileNotFoundError):
                artifacts.assemble(root, root / "missing", SHA, tag)
            self.assertEqual(manifest['artifacts'][2]['sha256'], artifacts.digest(root / 'app.msix'))


class HandoffTests(unittest.TestCase):
    def test_prepare_fetches_locked_dependencies_before_offline_build_hook(self):
        registry_ready = False

        def command(argv, **kwargs):
            nonlocal registry_ready
            if Path(argv[0]).name == "cargo":
                self.assertEqual(argv, ["cargo", "fetch", "--locked"])
                self.assertEqual(kwargs["cwd"], mac.REPOSITORY / "app/src-tauri")
                self.assertNotIn("APPLE_SIGNING_IDENTITY", kwargs["env"])
                registry_ready = True
            elif Path(argv[0]).name == "tauri":
                # This models the real beforeBuildCommand's offline metadata
                # lookup on a fresh runner, rather than assuming a warm cache.
                if not registry_ready:
                    raise ValueError("offline notice collection: no matching package named base64")
                built = Path(kwargs["env"]["CARGO_TARGET_DIR"]) / "release/bundle/macos/MinutesOn.app"
                built.mkdir(parents=True)
                (built / "source").write_bytes(b"synthetic application")
            elif Path(argv[0]).name == "ditto":
                with zipfile.ZipFile(argv[-1], "w") as output:
                    output.write(Path(argv[-2]) / "source", "MinutesOn.app/source")
            else:
                self.fail(f"unexpected preparation command: {argv[0]}")
            return b"", b""

        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary).resolve() / "prepared"
            with patch.object(mac.sys, "platform", "darwin"), patch.object(mac, "command", side_effect=command), \
                    patch.object(mac, "layout"), patch.object(mac, "verify_notices", return_value={"state": "collected_not_reviewed"}), \
                    patch.object(mac, "verify_inference_runtime"):
                key = base64.b64encode(b"untrusted comment: test\n" + base64.b64encode(b"Ed" + bytes(40)) + b"\n").decode()
                result = mac.prepare(output, {"APPLE_SIGNING_IDENTITY": "must not reach dependency fetch", "TAURI_UPDATER_PUBLIC_KEY": key})
                self.assertEqual(result["updaterPublicKey"], key)
            self.assertEqual(result["archiveSha256"], artifacts.digest(output / "prepared-app.zip"))
            self.assertFalse((output / "build-cache").exists())

    def test_prepared_archive_rejects_traversal_and_escaping_links(self):
        commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=mac.REPOSITORY).decode().strip()
        config = mac.release_configuration()
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            for member, target in [("../escape", None), ("MinutesOn.app/Contents/link", "/tmp/escape"), ("MinutesOn.app/Contents/../escape", None)]:
                archive = root / "prepared-app.zip"
                with zipfile.ZipFile(archive, "w") as output:
                    if target:
                        info = zipfile.ZipInfo(member)
                        info.external_attr = (stat.S_IFLNK | 0o777) << 16
                        output.writestr(info, target)
                    else:
                        output.writestr(member, b"data")
                (root / "prepared-app.json").write_text(json.dumps({"commit": commit, "version": config["version"], "productName": config["productName"], "archiveSha256": artifacts.digest(archive), "notices": {}}))
                with self.assertRaises(ValueError):
                    mac.prepared_receipt(root)


class StoreTests(unittest.TestCase):
    def test_store_approval_waits_on_read_only_preview_and_receives_preview_hash(self):
        workflow = Path(__file__).resolve().parents[1] / ".github/workflows/store-submission.yml"
        definition = yaml.safe_load(workflow.read_text(encoding="utf-8"))
        preview, submit = (definition["jobs"][name] for name in ("preview", "submit"))
        self.assertEqual(definition["permissions"], {"contents": "read"})
        self.assertNotIn("permissions", preview)
        self.assertNotIn("environment", preview)
        self.assertEqual(preview["outputs"]["notes_sha256"], "${{ steps.notes.outputs.notes_sha256 }}")
        self.assertEqual(submit["needs"], "preview")
        self.assertEqual(submit["environment"], "release-store")
        self.assertEqual(submit["steps"][-1]["env"]["MON_STORE_NOTES_SHA256"], "${{ needs.preview.outputs.notes_sha256 }}")
        self.assertEqual(preview["outputs"]["listing_sha256"], "${{ steps.notes.outputs.listing_sha256 }}")
        self.assertEqual(submit["steps"][-1]["env"]["MON_STORE_LISTING_SHA256"], "${{ needs.preview.outputs.listing_sha256 }}")

    def test_release_notes_update_preserves_every_other_listing_and_market_field(self):
        submission = {
            "id": "S1",
            "listings": {
                "ja-JP": {"baseListing": {"title": "MinutesOn", "description": "説明", "releaseNotes": "以前の更新",
                                          "features": ["録音"], "images": [{"id": "image"}]},
                          "platformOverrides": {"Windows81": {"releaseNotes": "以前の設定"}}},
                "en-us": {"baseListing": {"title": "MinutesOn", "keywords": ["meetings"]}},
            },
            "pricing": {"priceId": "Free", "marketSpecificPricings": {"JP": "Free"}},
            "markets": ["JP", "US"],
        }
        original = deepcopy(submission)
        expected = deepcopy(submission["listings"])
        expected["ja-JP"]["baseListing"]["releaseNotes"] = "録音を改善しました。"
        expected["en-us"]["baseListing"]["releaseNotes"] = "Improved recording."
        notes = {"ja-jp": "録音を改善しました。", "en-us": "Improved recording."}
        updated = store.update_submission(submission, "new.msix", notes)
        self.assertEqual(updated["listings"], expected)
        for field in ("pricing", "markets"):
            self.assertEqual(updated[field], original[field])
        self.assertEqual(submission, original)
        self.assertEqual(store.update_submission(updated, "new.msix", notes), updated)

    def test_update_preserves_listings_and_pricing_and_replaces_packages_only(self):
        submission = {"id": "S1", "listings": {"ja-jp": {"title": "MinutesOn"}}, "pricing": {"priceId": "Free"},
                      "applicationPackages": [{"fileName": "old.msix", "fileStatus": "Published"}]}
        original = deepcopy(submission)
        changed = store.update_submission(submission, "new.msix")
        self.assertEqual(changed["listings"], original["listings"])
        self.assertEqual(changed["pricing"], original["pricing"])
        self.assertEqual(changed["applicationPackages"][0]["fileStatus"], "PendingDelete")
        self.assertEqual(changed["applicationPackages"][1]["fileStatus"], "PendingUpload")
        self.assertEqual(submission, original)

    def test_package_update_is_idempotent_and_preserves_target_metadata(self):
        for status in ("PendingUpload", "Uploaded"):
            with self.subTest(status=status):
                submission = {"id": "S1", "applicationPackages": [
                    {"fileName": "old.msix", "fileStatus": "PendingDelete", "id": "old-package"},
                    {"fileName": "new.msix", "fileStatus": status, "id": "new-package", "version": "1.2.3.0"},
                ]}
                original = deepcopy(submission)
                first = store.update_submission(submission, "new.msix")
                self.assertEqual(store.update_submission(first, "new.msix"), first)
                self.assertEqual(first["applicationPackages"][1], original["applicationPackages"][1])
                self.assertEqual(len(first["applicationPackages"]), 2)
                self.assertEqual(submission, original)

    def test_ambiguous_or_deleted_target_package_is_not_rewritten(self):
        package = {"fileName": "new.msix", "fileStatus": "PendingUpload"}
        for packages in ([package, deepcopy(package)], [{**package, "fileStatus": "PendingDelete"}]):
            with self.assertRaises(ValueError):
                store.update_submission({"applicationPackages": packages}, "new.msix")

    def test_existing_submission_is_polled_without_creating_another_or_downloading(self):
        api = Provider()
        api.value["draft"] = False
        record = {"status": "published", "storeSubmissionId": "S1", "store": "Certification", "sourceSha": SHA}
        api.save_state(api.value, record)
        provider = unittest.mock.Mock()
        provider.call.return_value = {"status": "Published"}
        with patch.object(store.subprocess, "run") as run:
            store.resume(api, provider, api.release(123), Path("unused"), SHA, {})
            run.assert_not_called()
        provider.call.assert_called_once_with("/submissions/S1/status")
        self.assertEqual(release.state(api.value)["store"], "Published")

    def test_azure_upload_cannot_send_packages_to_an_arbitrary_host(self):
        provider = object.__new__(store.Store)
        provider.read_only = False
        with self.assertRaises(ValueError):
            provider.upload("https://attacker.example/upload", Path("unused"), {})

    def test_interrupted_upload_resumes_same_submission_id(self):
        api = Provider()
        api.value['draft'] = False
        api.value['body'] += '\n\n<!-- mon-store-notes:ja-jp\n録音を改善しました。\n-->'
        api.save_state(api.value, {'status': 'published', 'store': 'pending', 'sourceSha': SHA, 'buildRunId': '42'})
        package_bytes = b'synthetic inert MSIX'
        receipt = {'sourceSha': SHA, 'flavor': 'store', 'binary': 'test.msix', 'sha256': hashlib.sha256(package_bytes).hexdigest(), 'bytes': len(package_bytes)}
        manifest = {'sourceSha': SHA, 'tag': 'v1.2.3', 'artifacts': [receipt]}
        def download(argv, **kwargs):
            directory = Path(argv[argv.index('--dir') + 1])
            if 'release' in argv:
                (directory / 'release-manifest.json').write_text(json.dumps(manifest))
            else:
                (directory / 'test.msix').write_bytes(package_bytes)
        submission = {'id': 'S1', 'applicationPackages': [{'id': 'old-package', 'fileName': 'old.msix', 'fileStatus': 'Uploaded'}],
                      'listings': {'ja-jp': {'baseListing': {'releaseNotes': '以前の更新'}}},
                      'fileUploadUrl': 'https://example.blob.core.windows.net/upload'}
        provider = unittest.mock.Mock()
        calls = []
        updates = []
        def call(suffix='', data=None, method=None):
            nonlocal submission
            calls.append((suffix, method))
            if suffix == '':
                return {'lastPublishedApplicationSubmission': {'id': 'old'}}
            if suffix == '/submissions/S1' and method == 'PUT':
                names = [item['fileName'] for item in data['applicationPackages']]
                self.assertEqual(len(names), len(set(names)))
                submission = deepcopy(data)
                # Persist the PUT as the real API does, including a package ID
                # that must survive the GET and subsequent retry.
                for item in submission['applicationPackages']:
                    if item['fileName'] == 'test.msix':
                        item.setdefault('id', 'new-package')
                updates.append(deepcopy(submission))
                return None
            if suffix in ('/submissions/old', '/submissions', '/submissions/S1'):
                return deepcopy(submission)
            if suffix.endswith('/status'):
                return {'status': 'PendingCommit'}
            return None
        provider.call.side_effect = call
        provider.upload.side_effect = OSError('interrupted')
        listings = {'ja-jp': {'features': ['録音'], 'screenshots': [
            {'file': 'one.png', 'fileName': 'ja-jp-1.png', 'caption': '録音の準備', 'path': Path('one.png')}]}}
        with patch.object(store.subprocess, 'run', side_effect=download), patch.object(store, 'verify_manifest', return_value=(receipt, 42)):
            with tempfile.TemporaryDirectory() as temporary:
                with self.assertRaises(OSError):
                    store.resume(api, provider, api.release(123), Path(temporary), SHA, listings)
            self.assertEqual(release.state(api.value)['storeSubmissionId'], 'S1')
            self.assertEqual(release.state(api.value)['storeReleaseNotesSha256'],
                             store.release_notes_digest({'ja-jp': '録音を改善しました。'}))
            provider.upload.side_effect = None
            with tempfile.TemporaryDirectory() as temporary:
                store.resume(api, provider, api.release(123), Path(temporary), SHA, listings)
        self.assertEqual(calls.count(('/submissions', 'POST')), 1)
        self.assertEqual(calls.count(('/submissions/S1/commit', 'POST')), 1)
        self.assertEqual(updates[0], updates[1])
        self.assertEqual(updates[1]['listings']['ja-jp']['baseListing']['releaseNotes'], '録音を改善しました。')
        self.assertEqual(updates[1]['listings']['ja-jp']['baseListing']['features'], ['録音'])
        self.assertEqual(release.state(api.value)['storeListingSha256'], store.listings_digest(listings))
        # 再開でも、送り終えていない画像をもう一度送る。
        self.assertEqual([call.args[2] for call in provider.upload.call_args_list], [{'ja-jp-1.png': Path('one.png')}] * 2)
        target = next(item for item in updates[1]['applicationPackages'] if item['fileName'] == 'test.msix')
        self.assertEqual(target['id'], 'new-package')
        self.assertEqual(target['fileStatus'], 'PendingUpload')


if __name__ == "__main__":
    unittest.main()
