"""Select affected PR checks; unknown paths and main code changes fail closed."""
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess

LANGUAGES = {
    "actions": ("ubuntu-24.04", "none"),
    "javascript-typescript": ("ubuntu-24.04", "none"),
    "python": ("ubuntu-24.04", "none"),
    "rust": ("macos-15", "none"),
    "c-cpp": ("windows-2022", "none"),
    "swift": ("macos-15-intel", "manual"),
}
# Pull requests do not wait for these; main pushes, nightly and manual runs analyze them.
PR_OMITTED_LANGUAGES = ("rust", "swift")
CHECKS = ("python", "frontend", "browser", "native", "dependencies")
NATIVE_OS = ("macos-15", "windows-2022")
BROWSER_SMOKE = (
    "startup-window-layout", "compact-navigation", "recording-recovery",
    "recognition-review", "meeting-deletion-scope", "audio-deletion-simple",
    "input-journal-save", "startup-attention", "close", "plain-minutes-production",
    "canonical-playback", "simple-models",
)
FOCUSED_BROWSER = {
    "app/src/transcript-groups.css": (
        "simple-transcript", "transcript-consolidation", "speaker-assignment",
        "speaker-assignment-scroll", "detail-tabs", "transcript-tab-performance",
    ),
}
CAPTURE_TEST_PATHS = {
    "macos-15": r"probes/macos-capture/Tests/MONMacOSCaptureTests/[^/]+\.swift",
    "windows-2022": r"probes/windows-capture/[^/]+_tests\.cpp",
}
UPDATER_SOURCE = "crates/mon-update-verify/src/main.rs"
# A pull request that changes one of these builds the Windows recording helper, runs its CTest
# and the heavy tests that need only that helper (`--suite helper` in tools/mon_ci_native_tests.py).
# Prefixes also match the same-named file, so `recording_segments` covers the module file and
# its directory.
CAPTURE_INTEGRATION_INPUTS = (
    # The Windows recording helper, the capture core it shares with macOS and their foreign-function boundary.
    "probes/windows-capture/",
    "crates/mon-core/src/capture/", "crates/mon-core/src/media/", "crates/mon-capture-ffi/",
    # Everything else probes/windows-capture/CMakeLists.txt builds or its CTest reads.
    "crates/mon-core/src/hash.rs", "crates/mon-core/src/lib.rs", "crates/mon-core/Cargo.toml",
    "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/",
    "tools/mon_windows_capture_dependencies.py", "tools/mon_windows_parity_assets.py",
    "tests/fixtures/audio-import/",
    # Saving and recovering recordings: the tests start the helper and then finalize, recover,
    # play back and back up what it wrote.
    "crates/mon-recording/", "crates/mon-media/src/",
    "crates/mon-storage/src/storage/recordings", "crates/mon-storage/src/storage/recording_generations.rs",
    "crates/mon-storage/src/storage/meeting_audio", "crates/mon-storage/src/audio_finalization.rs",
    "crates/mon-storage/src/recording_recovery.rs",
    "app/src-tauri/src/recording_", "app/src-tauri/src/recorder.rs", "app/src-tauri/src/recorder/",
    "app/src-tauri/src/input_status", "app/src-tauri/src/input_levels.rs",
    "app/src-tauri/src/capture_inputs", "app/src-tauri/src/capture_test",
    "app/src-tauri/src/audio_import", "app/src-tauri/src/windows_files",
    "app/src-tauri/src/windows_integration_tests.rs",
    # This mechanism itself.
    "tools/rust-test-suites.json", "tools/mon_rust_suites.py", "tools/mon_ci_scope.py",
    "tools/mon_ci_native_tests.py", ".github/workflows/desktop-platform-build.yml",
)
# A pull request that changes one of these runs the inference worker's CTest and the diarization
# helper's check in the macOS native job. Neither needs a model, llama.cpp or sherpa-onnx.
WORKER_TEST_INPUTS = (
    "probes/inference-worker/", "probes/diarization-helper/",
    "tests/check_worker_log_paths.py", "tests/check_transducer_segments.py",
    # The pinned headers the CTest compiles with, and the compiler of the helper.
    "tools/mon_inference_runtime.py", "tools/mon_windows_capture_dependencies.py",
    "tools/mon_windows_parity_assets.py", "rust-toolchain.toml",
    # This mechanism itself.
    "tools/mon_ci_scope.py", ".github/workflows/desktop-platform-build.yml",
)
# A pull request that changes one of these builds the macOS recording helper and runs its Swift tests.
# The Swift format and plist lint does not depend on this list.
SWIFT_TEST_INPUTS = (
    "probes/macos-capture/",
    # The static library the helper links (build-core.sh) and its path dependencies.
    "crates/mon-capture-ffi/", "crates/mon-core/", "crates/mon-contracts/",
    "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/",
    # Read by AudioImportTests.swift.
    "tests/fixtures/audio-import/",
    "tools/select-xcode.sh",
    # This mechanism itself.
    "tools/mon_ci_scope.py", ".github/workflows/desktop-platform-build.yml",
)
SHARED_RUST_INPUTS = ("Cargo.toml", "Cargo.lock", "rust-toolchain", "rust-toolchain.toml")
# Rust tests include or read these files from outside their packages.
RUST_TEST_INPUT_ROOTS = ("app/tests/fixtures/", "tests/contracts/", "tests/fixtures/")
PRESENTATION_STYLES = frozenset({
    "app/src/credits.css", "app/src/settings-footer.css", "app/src/transcript-groups.css",
})
FRONTEND_TEST_INPUTS = {
    "app/src-tauri/release-entitlements/Info.plist",
    "app/src-tauri/release-entitlements/main.plist",
    "probes/macos-capture/Package.swift",
    "probes/macos-capture/build-bundle.sh",
    "probes/macos-capture/Sources/MONMacOSCapture/App.swift",
    "probes/macos-capture/Sources/MONMacOSCaptureCLI/App.swift",
}
NATIVE_TOOLS = ("mon_ci_", "mon_rust_", "mon_contracts", "mon_model_catalog",
                "mon_inference_", "mon_llama_", "mon_native_", "mon_windows_",
                "mon_macos_", "mon_owned_engine", "mon_minutes_models_native",
                # Run by the inference worker's CTest in the native job.
                "check_worker_log_paths", "check_transducer_segments")
# The source of the agent skills and the copies that apm deploys for each agent.
SKILL_ROOTS = (".apm/skills/", ".agents/skills/", ".claude/skills/")
DOCUMENTATION_FILES = {
    "README.md", "SECURITY.md", "AGENTS.md", ".github/pull_request_template.md",
    ".github/ISSUE_TEMPLATE/01-bug-report.yml",
    ".github/ISSUE_TEMPLATE/02-feature-request.yml",
    ".github/ISSUE_TEMPLATE/03-task.yml", ".github/ISSUE_TEMPLATE/config.yml",
    "tests/fixtures/audio-import/README.md",
    "third-party/model-licenses/README.md", "third-party/notices/README.md",
    "third-party/runtime-notices/README.md", "evaluation/runs/.gitkeep",
    # Local worktree setup only; neither CI nor the app reads these files.
    "orca.yaml", ".worktreeinclude",
    "tools/orca-worktree-setup.mjs", "tools/orca-worktree-setup.sh",
    # Agent skill deployment; the docs job of the security workflow checks it.
    "apm.yml", "apm.lock.yaml",
}


def documentation(name):
    # Only reviewed guidance and agent display metadata skip application checks.
    # App Markdown, license texts and notice indexes remain runtime inputs.
    path = PurePosixPath(name)
    if name in DOCUMENTATION_FILES or name.startswith(("docs/", "assets/readme/")):
        return True
    if name.startswith("evaluation/") and path.suffix == ".md":
        return True
    if name.startswith(SKILL_ROOTS):
        return path.suffix == ".md" or (
            len(path.parts) == 5 and path.parts[3:] == ("agents", "openai.yaml"))
    return False


def codeql_matrix(languages):
    return {"include": [
        {"language": language, "os": runner, "mode": mode}
        for language, (runner, mode) in LANGUAGES.items() if language in languages
    ]}


def select(names, *, full=False, main=False):
    checks, languages = set(), set()
    frontend_inputs_changed = False
    for name in filter(None, names):
        path = PurePosixPath(name)
        if documentation(name):
            continue
        if name.startswith(("tools/", "tests/")) and path.suffix in (".py", ".json"):
            checks.add("python")
            languages.add("python")
            stem = path.stem.removeprefix("test_")
            if stem.startswith(NATIVE_TOOLS) or name == "tools/rust-test-suites.json":
                checks |= {"native", "browser"}
                languages |= {"rust", "c-cpp", "swift"}
            if "security" in stem or name == "tools/security-exceptions.json":
                checks.add("dependencies")
        elif name.startswith("store/listings/"):
            # Store listing text and images; only the Python checks read them.
            checks.add("python")
        elif name.startswith(("app/src/", "app/tests/", "app/scripts/")) or name in (
                "app/index.html", "app/tsconfig.json", "app/vite.config.ts", "app/playwright.config.mjs"):
            checks.add("browser")
            languages.add("javascript-typescript")
            if "contract" in name or name.startswith("app/src/generated/"):
                checks.add("native")
                languages.add("rust")
        elif name.startswith(("app/src-tauri/", "crates/", "probes/", ".cargo/")) or name in ("Cargo.toml", "Cargo.lock"):
            checks.add("native")
            languages.add("rust")
            if name.startswith(("app/src-tauri/src/", "crates/mon-storage/src/", "crates/mon-recording/src/",
                                "crates/mon-startup/src/", "crates/mon-processing/src/",
                                "crates/mon-admission/src/", "crates/mon-history/src/", "crates/mon-model-download/src/",
                                "crates/mon-data-operations/src/",
                                "crates/mon-integration-tests/src/")) or name in FRONTEND_TEST_INPUTS:
                frontend_inputs_changed = True
            if path.suffix == ".swift" or name.startswith("probes/macos-"):
                languages.add("swift")
            if path.suffix in (".c", ".cpp", ".h", ".hpp") or name.startswith("probes/windows-"):
                languages.add("c-cpp")
            if (path.name in ("lib.rs", "build.rs", "Cargo.toml", "Cargo.lock") or
                    name.startswith(("app/src-tauri/capabilities/", "crates/mon-contracts/")) or
                    "contract" in name or path.suffix == ".json"):
                checks.add("browser")
                languages.add("javascript-typescript")
            if path.name in ("Cargo.toml", "Cargo.lock"):
                checks.add("dependencies")
        else:
            # Includes workflows, build scripts, dependency/license assets, and
            # newly introduced directories until an explicit scope is reviewed.
            checks.update(CHECKS)
            languages.update(LANGUAGES)
    # browser でも同じ単体テストを実行するので、browser を実行するときは frontend を足さない。
    if frontend_inputs_changed and "browser" not in checks:
        checks.add("frontend")
    code = bool(checks)
    if full or (main and code):
        checks.update(CHECKS)
        languages.update(LANGUAGES)
    if "browser" in checks:
        checks.discard("frontend")
    return {**{key: key in checks for key in CHECKS}, "code": code or full,
            "has_codeql": bool(languages),
            "codeql": codeql_matrix(languages)}


def changed_paths(base):
    if not re.fullmatch(r"[0-9a-f]{40}", base or "") or base == "0" * 40:
        return None
    # Renames are delete+add so moving code into docs never hides its deletion.
    try:
        result = subprocess.run(["git", "diff", "--no-renames", "--name-only", "-z", base, "HEAD"],
                                capture_output=True, check=True)
        return result.stdout.decode("utf8").split("\0")
    except (OSError, subprocess.SubprocessError, UnicodeError):
        return None


def pr_changes(base):
    if not re.fullmatch(r"[0-9a-f]{40}", base or "") or base == "0" * 40:
        return None
    # Keep deleted/added paths visible, including moves across component boundaries.
    try:
        result = subprocess.run(
            ["git", "diff", "--no-renames", "--name-status", "-z", base, "HEAD"],
            capture_output=True,
        )
        fields = result.stdout.decode("utf8").split("\0")
    except (OSError, UnicodeDecodeError):
        return None
    if result.returncode or fields[-1] or len(fields) % 2 != 1:
        return None
    changes = list(zip(fields[:-1:2], fields[1:-1:2]))
    if any(not re.fullmatch("[ADMTUXB]", status) or not path for status, path in changes):
        return None
    return changes


def presentation_styles_only(changes):
    if not changes:
        return False
    for status, path in changes:
        if status != "M" or path not in PRESENTATION_STYLES:
            return False
        try:
            css = Path(path).read_text(encoding="utf-8")
        except (OSError, UnicodeError):
            return False
        # Reviewed stylesheets use local declarations. Scan the language if
        # the file introduces directives, escapes, or resource functions.
        if re.search(r"[@\\]|(?:url|src|image|image-set|-webkit-image-set)\s*\(", css, re.I):
            return False
    return True


def security_pr_plan(values, changes):
    code = [(status, name) for status, name in changes or [] if not documentation(name)]
    if presentation_styles_only(code):
        values.update(has_codeql=False, codeql=codeql_matrix(()))
        return "Reviewed presentation styles; CodeQL omitted for this PR"

    languages = {entry["language"] for entry in values["codeql"]["include"]}
    for _, name in code:
        path = PurePosixPath(name)
        if (name in ("app/src/ipc.ts", "app/src-tauri/app_commands.rs",
                     "app/src-tauri/command_registry.json", "app/src-tauri/src/command_handler.rs")
                or name.startswith(("app/src/generated/", "app/src-tauri/capabilities/",
                                    "app/src-tauri/permissions/", "crates/mon-contracts/"))
                or (name.startswith("app/src-tauri/src/") and path.name == "commands.rs")
                or (name.startswith("app/src-tauri/") and "tauri.conf" in path.name)):
            languages.update(("javascript-typescript", "rust"))
        if name.startswith("probes/macos-capture/"):
            languages.update(("rust", "swift"))
        if name.startswith("probes/windows-capture/"):
            languages.update(("rust", "c-cpp"))
        if name.startswith("crates/mon-capture-ffi/") or path.name in ("Cargo.toml", "Cargo.lock"):
            languages.update(("rust", "c-cpp", "swift"))
    if changes is None:
        reason = "Diff unavailable: all PR CodeQL languages selected"
    else:
        reason = "Boundary or unclassified change" if languages else "No code changes"
    # Omit only after collecting the boundaries, so the reason names what this change touches.
    if omitted := [language for language in PR_OMITTED_LANGUAGES if language in languages]:
        reason += f"; {', '.join(omitted)} omitted on PRs (analyzed by main pushes, nightly and manual runs)"
    languages.difference_update(PR_OMITTED_LANGUAGES)
    values["codeql"] = codeql_matrix(languages)
    values["has_codeql"] = bool(languages)
    return reason


def updater_has_no_rust_dependents():
    try:
        result = subprocess.run(
            # The classification job uses the hosted stable toolchain to read Cargo metadata.
            ["cargo", "+stable", "metadata", "--locked", "--no-deps", "--format-version", "1"],
            capture_output=True, check=True, timeout=30,
        )
        packages = json.loads(result.stdout)["packages"]
        updater, = [package for package in packages if package["name"] == "mon-update-verify"]
        root = PurePosixPath(updater["manifest_path"].replace("\\", "/")).parent
        return not any(
            dependency.get("path") and
            PurePosixPath(dependency["path"].replace("\\", "/")) == root
            for package in packages for dependency in package["dependencies"]
        )
    except (OSError, subprocess.SubprocessError, AttributeError, KeyError, TypeError, ValueError):
        return False


def desktop_plan(checks, changes):
    native = {label: "desktop" for label in NATIVE_OS} if checks["native"] else {}
    browser = ()
    reason = "Standard component coverage"
    code = [(status, name) for status, name in changes or [] if not documentation(name)]
    if code and all(status == "M" for status, _ in code):
        paths = {name for _, name in code}
        if paths <= FOCUSED_BROWSER.keys() and checks["browser"] and not checks["native"]:
            browser = tuple(dict.fromkeys((
                *BROWSER_SMOKE, *(suite for name in sorted(paths) for suite in FOCUSED_BROWSER[name]),
            )))
            reason = "Reviewed frontend paths: browser smoke and affected suites"
        elif paths == {UPDATER_SOURCE} and checks["native"] and updater_has_no_rust_dependents():
            native = {label: "updater" for label in NATIVE_OS}
            reason = "Updater verifier has no Rust reverse dependencies"
        elif checks["native"] and all(
            any(re.fullmatch(pattern, path) for pattern in CAPTURE_TEST_PATHS.values()) for path in paths
        ):
            native = {
                label: "capture" for label, pattern in CAPTURE_TEST_PATHS.items()
                if any(re.fullmatch(pattern, path) for path in paths)
            }
            reason = "Platform-specific capture test sources"
    return {
        "native_matrix": {"include": [{"os": label, "scope": scope} for label, scope in native.items()]},
        "browser_suites": browser,
        # Playwright --grep: test titles are suite names and end the matched string.
        "browser_grep": f" ({'|'.join(browser)})$" if browser else ".*",
    }, reason


def touches(names, inputs):
    if names is None:
        return True  # Diff unavailable: fail closed.
    return any(name.startswith(inputs) and not documentation(name)
               and PurePosixPath(name).suffix != ".md" for name in names)


def capture_integration(names):
    """Whether this change must run the recording helper's integration tests in the PR."""
    return touches(names, CAPTURE_INTEGRATION_INPUTS)


def worker_tests(names):
    """Whether this change must run the inference worker and diarization helper tests in the PR."""
    return touches(names, WORKER_TEST_INPUTS)


def swift_tests(names):
    """Whether this change must build the macOS recording helper and run its Swift tests in the PR."""
    return touches(names, SWIFT_TEST_INPUTS)


def widen_for_rust_readers(values, names):
    """JavaScript and Python tests read Rust sources outside Cargo's dependency graph."""
    if not any(job["scope"] == "desktop" for job in values["native_matrix"]["include"]):
        return
    code = [name for name in names if not documentation(name)]
    if any(name in SHARED_RUST_INPUTS or name.startswith(".cargo/") for name in code):
        # Shared build inputs take the existing whole-component path; browser covers npm test.
        values.update(python=True, frontend=False, browser=True)
    elif any(name.endswith(".rs") for name in code):
        values.update(python=True, frontend=not values["browser"])


def main():
    full = os.environ.get("MON_FULL") == "true"
    base = os.environ.get("MON_BASE", "")
    desktop = os.environ.get("MON_DESKTOP") == "true"
    pr = desktop and os.environ.get("MON_DESKTOP_PR") == "true" and not full
    security_pr = os.environ.get("MON_SECURITY_PR") == "true" and not full
    changes = None
    if full:
        names = []
    elif pr or security_pr:
        changes = pr_changes(base)
        names = None if changes is None else [path for _, path in changes]
    else:
        names = changed_paths(base)
    values = select(names or [], full=full or names is None,
                    main=os.environ.get("MON_MAIN") == "true")
    if security_pr:
        reason = security_pr_plan(values, changes)
        if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(summary, "a", encoding="utf-8") as stream:
                languages = ", ".join(entry["language"] for entry in values["codeql"]["include"])
                stream.write(f"### Security validation scope\n\n{reason}\n\n- CodeQL: {languages or 'none'}\n")
    if desktop:
        if pr and any(name.startswith(RUST_TEST_INPUT_ROOTS) and not documentation(name)
                      for name in names or []):
            values["native"] = True
        plan, reason = desktop_plan(values, changes)
        values.update(plan)
        # A manual run is "full" for the plan but may still choose the quick suite; run the helper tests there.
        values["capture_integration"] = full or capture_integration(names)
        values["worker_tests"] = full or worker_tests(names)
        values["swift_tests"] = full or swift_tests(names)
        if pr:
            widen_for_rust_readers(values, names or [])
        if names is None:
            reason = "Diff unavailable: full component coverage"
        if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(summary, "a", encoding="utf-8") as stream:
                stream.write(
                    f"### Desktop validation scope\n\n{reason}\n\n"
                    f"- Native: {json.dumps(plan['native_matrix']['include'])}\n"
                    f"- Browser: {', '.join(plan['browser_suites']) or ('all' if values['browser'] else 'none')}\n"
                    f"- Windows recording helper integration tests: {values['capture_integration']}\n"
                    f"- Inference worker and diarization helper tests: {values['worker_tests']}\n"
                    f"- macOS recording helper Swift build and tests: {values['swift_tests']}\n"
                    f"- Python: {values['python']}, separate frontend tests: {values['frontend']}\n"
                )
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf8") as stream:
        for key, value in values.items():
            stream.write(f"{key}={json.dumps(value, separators=(',', ':'))}\n")


if __name__ == "__main__":
    main()
