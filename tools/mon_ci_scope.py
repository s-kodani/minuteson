"""Select affected PR checks; unknown paths and main code changes fail closed."""
import json
import os
from pathlib import PurePosixPath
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
FRONTEND_TEST_INPUTS = {
    "app/src-tauri/release-entitlements/Info.plist",
    "app/src-tauri/release-entitlements/main.plist",
    "probes/macos-capture/Package.swift",
    "probes/macos-capture/build-bundle.sh",
    "probes/macos-capture/Sources/MONMacOSCapture/App.swift",
    "probes/macos-capture/Sources/MONMacOSCapture/CaptureApplications.swift",
    "probes/macos-capture/Sources/MONMacOSCaptureCLI/App.swift",
}
NATIVE_TOOLS = ("mon_ci_", "mon_rust_", "mon_contracts", "mon_model_catalog",
                "mon_inference_", "mon_llama_", "mon_whisper_", "mon_windows_",
                "mon_macos_", "mon_owned_engine", "mon_minutes_models_native")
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
}


def documentation(name):
    # Only reviewed guidance and agent display metadata skip application checks.
    # App Markdown, license texts and notice indexes remain runtime inputs.
    path = PurePosixPath(name)
    if name in DOCUMENTATION_FILES or name.startswith(("docs/", "assets/readme/")):
        return True
    if name.startswith("evaluation/") and path.suffix == ".md":
        return True
    if name.startswith(".agents/skills/"):
        return path.suffix == ".md" or (
            len(path.parts) == 5 and path.parts[3:] == ("agents", "openai.yaml"))
    return False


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
            if name.startswith("app/src-tauri/src/") or name in FRONTEND_TEST_INPUTS:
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
    # browser でも同じ単体テストを実行する。
    if frontend_inputs_changed and "browser" not in checks:
        checks.add("frontend")
    code = bool(checks)
    if full or (main and code):
        checks.update(CHECKS)
        languages.update(LANGUAGES)
    return {**{key: key in checks for key in CHECKS}, "code": code or full,
            "has_codeql": bool(languages),
            "codeql": {"include": [{"language": key, "os": LANGUAGES[key][0], "mode": LANGUAGES[key][1]}
                                    for key in LANGUAGES if key in languages]}}


def changed_paths(base):
    if not re.fullmatch(r"[0-9a-f]{40}", base or "") or base == "0" * 40:
        return None
    # Renames are delete+add so moving code into docs never hides its deletion.
    result = subprocess.run(["git", "diff", "--no-renames", "--name-only", "-z", base, "HEAD"],
                            capture_output=True, check=True)
    return result.stdout.decode("utf8").split("\0")


def desktop_pr_changes(base):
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
    }, reason


def main():
    full = os.environ.get("MON_FULL") == "true"
    base = os.environ.get("MON_BASE", "")
    desktop = os.environ.get("MON_DESKTOP") == "true"
    pr = desktop and os.environ.get("MON_DESKTOP_PR") == "true" and not full
    changes = None
    if full:
        names = []
    elif pr:
        changes = desktop_pr_changes(base)
        names = None if changes is None else [path for _, path in changes]
    else:
        names = changed_paths(base)
    values = select(names or [], full=full or names is None,
                    main=os.environ.get("MON_MAIN") == "true")
    if desktop:
        plan, reason = desktop_plan(values, changes)
        values.update(plan)
        if names is None:
            reason = "Diff unavailable: full component coverage"
        if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(summary, "a", encoding="utf-8") as stream:
                stream.write(
                    f"### Desktop validation scope\n\n{reason}\n\n"
                    f"- Native: {json.dumps(plan['native_matrix']['include'])}\n"
                    f"- Browser: {', '.join(plan['browser_suites']) or ('all' if values['browser'] else 'none')}\n"
                    f"- Python: {values['python']}, separate frontend tests: {values['frontend']}\n"
                )
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf8") as stream:
        for key, value in values.items():
            stream.write(f"{key}={json.dumps(value, separators=(',', ':'))}\n")


if __name__ == "__main__":
    main()
