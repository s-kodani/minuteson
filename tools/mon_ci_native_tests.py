#!/usr/bin/env python3
"""Build native tests once with Cargo; run quick, heavy, helper or full with cargo-nextest.

A pull request may narrow the quick run to the packages its plan names. The build
stays whole, so dependency features and cached artifacts match the main build.

`helper` runs the heavy tests that need only the built Windows recording helper. The
pull request job runs it after quick and the helper's CMake build, with the same
environment, so Cargo reuses the quick run's test binaries.
"""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import time
import tomllib

ROOT = Path(__file__).resolve().parents[1]
DESKTOP_PACKAGE = "mon-desktop"
# The whole workspace is built and run here. A run without these libraries'
# test targets stops.
DEDICATED_PACKAGES = ("mon-storage", "mon-startup", "mon-processing", "mon-history",
                      "mon-model-download", "mon-data-operations", "mon-recording",
                      "mon-integration-tests", "mon-test-worker")
# The fake workers that tests install under the names the product launches. The
# libraries' test build does not build binaries, so the runner builds this one.
FAKE_WORKER_PACKAGE = "mon-test-worker"
NEXTEST_CONFIG = Path(".config/nextest.toml")
# The changes job writes the plan as data; the runner never runs anything from it.
SELECTION_ENVIRONMENT = "MON_RUST_SELECTION"
PROFILE = "ci"
SWIFT_PACKAGE = "mon-storage"
SWIFT_FIXTURES = (
    "storage::swift_capture::"
    "swift_generated_pc_only_capture_publishes_wave_without_inventing_microphone_audio",
    "storage::swift_capture::"
    "swift_generated_single_wav_fixture_can_be_published_and_reopened",
)


def suites_module():
    try:
        from tools import mon_rust_suites
    except ModuleNotFoundError:
        import mon_rust_suites
    return mon_rust_suites


def require_nextest(repository):
    """Fail before a long build when the cargo-nextest subcommand is unavailable."""
    probe = subprocess.run(["cargo", "nextest", "--version"], cwd=repository, capture_output=True, check=False)
    if probe.returncode:
        raise ValueError("cargo-nextest is not installed; see docs/guides/testing.md")


def required_packages(repository):
    return [DESKTOP_PACKAGE, *(name for name in DEDICATED_PACKAGES
                               if (repository / "crates" / name / "Cargo.toml").is_file())]


def selection_arguments(repository, all_targets):
    """One package and target selection for both Cargo and nextest, so nothing rebuilds."""
    return ["--manifest-path", str(repository / "Cargo.toml"), "--locked", "--workspace",
            *([] if all_targets else ["--lib"])]


def build_tests(repository, selection):
    """Compile every selected test target in one Cargo invocation."""
    command = ["cargo", "test", *selection, "--timings", "--no-run", "--message-format=json"]
    executables = []
    with subprocess.Popen(command, cwd=repository, stdout=subprocess.PIPE,
                          text=True, encoding="utf-8", errors="replace") as child:
        for line in child.stdout:
            try:
                message = json.loads(line)
            except json.JSONDecodeError:
                print(line, end="", flush=True)
                continue
            if not isinstance(message, dict):
                continue
            if message.get("reason") == "compiler-message":
                diagnostic = message.get("message", {})
                rendered = (diagnostic.get("rendered") or diagnostic.get("message")) \
                    if isinstance(diagnostic, dict) else None
                if isinstance(rendered, str):
                    print(rendered, end="" if rendered.endswith("\n") else "\n",
                          file=sys.stderr, flush=True)
            profile = message.get("profile")
            if (message.get("reason") == "compiler-artifact"
                    and isinstance(profile, dict) and profile.get("test") is True
                    and isinstance(message.get("executable"), str) and message["executable"]):
                executables.append(Path(message["executable"]))
        return child.wait(), executables


def build_fake_worker(repository):
    """Build the fake worker executable that the tests copy; `cargo test --lib` leaves binaries out."""
    if not (repository / "crates" / FAKE_WORKER_PACKAGE / "Cargo.toml").is_file():
        return 0
    command = ["cargo", "build", "--manifest-path", str(repository / "Cargo.toml"), "--locked",
               "-p", FAKE_WORKER_PACKAGE]
    return subprocess.run(command, cwd=repository, check=False).returncode


def nextest_command(action, selection, *options):
    return ["cargo", "nextest", action, *selection, "--profile", PROFILE, *options]


def list_tests(repository, selection, *options):
    """nextest's own view of every test and whether the filterset selects it."""
    command = nextest_command("list", selection, "--message-format", "json", *options)
    result = subprocess.run(command, cwd=repository, stdout=subprocess.PIPE, check=True,
                            text=True, encoding="utf-8", errors="replace")
    return json.loads(result.stdout)


def matched_tests(suite):
    return {name for name, case in suite["testcases"].items()
            if case["filter-match"]["status"] == "matches"}


def check_selection(listing, packages, suite, only=None):
    """Refuse to run unless nextest selects exactly the declared quick, heavy or full tests.

    `only` names the packages a plan restricts the run to; every other package selects nothing.
    """
    suites = suites_module()
    rules = suites.heavy_rules()
    targets = list(listing["rust-suites"].values())
    for package in packages:
        libraries = [item for item in targets if item["package-name"] == package and item["kind"] == "lib"]
        if len(libraries) != 1:
            raise ValueError(f"expected one {package} library test target, found {len(libraries)}")
    counts = {}
    for item in sorted(targets, key=lambda value: value["binary-id"]):
        names = list(item["testcases"])
        ignored = {name for name, case in item["testcases"].items() if case["ignored"]}
        # Only libraries are classified. Other targets stay whole and out of the heavy suites.
        if item["kind"] == "lib":
            selected = set(suites.select_tests(names, suite, rules))
        else:
            selected = set() if suite in ("heavy", "helper") else set(names)
        if only is not None and item["package-name"] not in only:
            selected = set()
        differences = matched_tests(item) ^ (selected - ignored)
        if differences:
            raise ValueError(f"nextest selection differs from the declared {suite} suite in "
                             f"{item['binary-id']}: {', '.join(sorted(differences)[:5])}")
        counts[item["binary-id"]] = {"inventoried": len(names), "selected": len(selected),
                                     "ignored": len(ignored), "heavy": len(names) - len(selected)
                                     if suite == "quick" else 0}
        print(f"[rust-tests] suite={suite}: {len(selected)} of {len(names)} inventoried tests in "
              f"{item['binary-id']} (ignored tests retain libtest policy)", flush=True)
        if suite == "helper":
            for name in sorted(selected - ignored):
                print(f"[rust-tests] helper test: {item['binary-id']} {name}", flush=True)
    if suite == "helper":
        check_helper_rules(targets, rules, suites)
    return counts


def check_helper_rules(targets, rules, suites):
    """A renamed or removed helper-only test must not silently leave the pull request run."""
    inventory = [name for item in targets if item["kind"] == "lib" for name in item["testcases"]]
    missing = [rule["name"] for rule in suites.helper_rules(rules)
               if "name" in rule and rule["name"] not in inventory]
    if missing:
        raise ValueError(f"helper-only rules match no test on this platform: {', '.join(missing[:5])}")


def head_sha(repository):
    try:
        query = subprocess.run(["git", "-C", str(repository), "rev-parse", "HEAD"], capture_output=True,
                               text=True, encoding="utf-8", errors="replace", timeout=10, check=False)
    except (OSError, subprocess.SubprocessError):
        return None
    return query.stdout.strip() if query.returncode == 0 else None


def planned_packages(repository, listing, suite):
    """The packages a PR plan restricts the quick run to, or None; with the reason it was not used."""
    raw = os.environ.get(SELECTION_ENVIRONMENT, "")
    if suite != "quick" or not raw:
        return None, None
    try:
        plan = json.loads(raw)
    except ValueError:
        return None, "the plan is not valid JSON"
    if not isinstance(plan, dict):
        return None, "the plan is not an object"
    if plan.get("selection") != "candidates":
        return None, f"the plan has no narrower selection ({plan.get('reason') or plan.get('selection')})"
    candidates = plan.get("candidatePackages")
    if not (isinstance(candidates, list) and candidates and all(isinstance(name, str) for name in candidates)):
        return None, "the plan names no candidate packages"
    if plan.get("sourceSha") != head_sha(repository):
        return None, "the plan was made for another commit"
    libraries = {item["package-name"] for item in listing["rust-suites"].values() if item["kind"] == "lib"}
    if unknown := sorted(set(candidates) - libraries):
        return None, f"candidate packages are not workspace libraries: {', '.join(unknown)}"
    return sorted(set(candidates)), plan.get("reason")


def report_selection(metrics, packages, reason):
    narrowed = packages is not None
    metrics["rustSelection"] = {"narrowed": narrowed, "packages": packages or [], "reason": reason}
    if reason is None and not narrowed:
        return
    if narrowed:
        print(f"[rust-tests] Running only the plan's packages: {', '.join(packages)} ({reason})", flush=True)
    else:
        print(f"[rust-tests] Running every package: {reason}", flush=True)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        lines = [f"### Rust quick tests — {os.environ.get('RUNNER_OS', platform.system())}", ""]
        if narrowed:
            lines += ["- Ran the tests of: " + ", ".join(f"`{name}`" for name in packages) + f" ({reason}).",
                      "- The other libraries run on the main push, where every package runs."]
        else:
            lines += [f"- Ran every package: {reason}."]
        try:
            with open(summary, "a", encoding="utf-8") as stream:
                stream.write("\n".join(lines) + "\n\n")
        except OSError as error:
            print(f"[rust-tests] Cannot write the summary: {error}", file=sys.stderr)


def junit_report(repository):
    with (repository / NEXTEST_CONFIG).open("rb") as stream:
        config = tomllib.load(stream)
    return repository / config["store"]["dir"] / PROFILE / config["profile"][PROFILE]["junit"]["path"]


def run_tests(repository, selection, options, *, report, destination, metrics):
    """Run one nextest selection and keep only the JUnit report that this run wrote."""
    report.unlink(missing_ok=True)
    try:
        return subprocess.run(nextest_command("run", selection, *options),
                              cwd=repository, check=False).returncode
    finally:
        if destination is not None:
            try:
                if report.is_file():
                    destination.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(report, destination)
                    metrics["junitReports"].append(
                        destination.relative_to(destination.parents[1]).as_posix())
            except OSError as error:
                print(f"[rust-tests] Cannot stage the JUnit report: {error}", file=sys.stderr)


def modification_times(paths):
    return {path: path.stat().st_mtime_ns if path.is_file() else None for path in paths}


def report_rebuilds(built, metrics):
    """nextest builds again before it lists or runs; say so if that rewrote a test binary."""
    changed = modification_times(built)
    metrics["rebuiltAfterBuild"] = sorted(path.name for path in built if changed[path] != built[path])
    if metrics["rebuiltAfterBuild"]:
        print("::warning::[rust-tests] Rebuilt after the build step: "
              f"{', '.join(metrics['rebuiltAfterBuild'])}. See docs/guides/testing.md.", flush=True)


@contextmanager
def measured_phase(metrics, name):
    started = time.monotonic()
    try:
        yield
    finally:
        metrics["phaseSeconds"][name] += time.monotonic() - started


def diagnostic_context(repository):
    """Capture only build-related context, never the complete environment."""
    keys = ("RUNNER_OS", "RUNNER_ARCH", "RUNNER_ENVIRONMENT", "ImageOS", "ImageVersion",
            "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_TARGET_DIR", "CARGO_BUILD_JOBS",
            "MON_CI_RUST_CACHE_HIT", "MON_CI_NATIVE_CACHE_HIT", "MON_CI_FULL")
    context = {"pythonVersion": platform.python_version(),
               "environment": {key: os.environ[key] for key in keys if key in os.environ}}
    if "TAURI_CONFIG" in os.environ:
        context["tauriConfigSha256"] = hashlib.sha256(os.environ["TAURI_CONFIG"].encode()).hexdigest()
    try:
        query = subprocess.run([os.environ.get("RUSTC", "rustc"), "-vV"], cwd=repository,
                               capture_output=True, text=True, encoding="utf-8", errors="replace",
                               timeout=30, check=False)
        context["rustc"] = query.stdout.strip() if query.returncode == 0 else None
    except (OSError, subprocess.SubprocessError):
        context["rustc"] = None
    # Reusable/release workflows may check out source_ref instead of GITHUB_SHA.
    # Bind measurements to the actual checkout, without recording diff content.
    context["sourceSha"] = None
    try:
        query = subprocess.run(["git", "-C", str(repository), "rev-parse", "HEAD"],
                               capture_output=True, text=True, encoding="utf-8", errors="replace",
                               timeout=10, check=False)
        sha = query.stdout.strip()
        if query.returncode == 0 and len(sha) in (40, 64) and all(c in "0123456789abcdef" for c in sha):
            context["sourceSha"] = sha
    except (OSError, subprocess.SubprocessError):
        pass
    return context


def collect_cargo_timings(repository, executables, destination, phase, since_ns):
    """Stage this Cargo invocation's HTML beside the uploaded JSON diagnostics."""
    roots = {repository / "app/src-tauri/target", repository / "target"}
    if os.environ.get("CARGO_TARGET_DIR"):
        configured = Path(os.environ["CARGO_TARGET_DIR"])
        roots.add(configured if configured.is_absolute() else repository / configured)
    for executable in executables:
        # Also cover an explicit --target triple below the Cargo target root.
        root = executable.parent.parent.parent
        roots.update((root, root.parent))
    reports = []
    seen = set()
    for root in sorted(roots):
        timing_root = root.resolve() / "cargo-timings"
        if timing_root in seen:
            continue
        seen.add(timing_root)
        for source in sorted(timing_root.glob("cargo-timing*.html")):
            if source.is_symlink() or not source.is_file() or source.stat().st_mtime_ns < since_ns:
                continue
            # Different target directories must not overwrite one another.
            folder = hashlib.sha256(str(timing_root).encode()).hexdigest()[:12]
            target = destination / phase / folder / source.name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, target)
            reports.append(target.relative_to(destination.parent).as_posix())
    return reports


def _run_native_tests(repository, swift_fixture, suite, all_targets, threads, metrics, diagnostics=None):
    selection = selection_arguments(repository, all_targets)
    report = junit_report(repository)
    executables = []
    def collect(phase, since_ns):
        if diagnostics is not None:
            try:
                metrics["cargoTimingReports"].extend(collect_cargo_timings(
                    repository, executables, diagnostics / "cargo-timings", phase, since_ns))
            except OSError as error:
                # Diagnostics must not turn a test failure into a copy error or
                # discard the legacy JSON report when a filesystem is full.
                print(f"[rust-tests] Cannot stage Cargo timings: {error}", file=sys.stderr)
    def junit(name):
        return None if diagnostics is None else diagnostics / "junit" / f"{name}.xml"
    started = time.monotonic()
    timing_started_ns = time.time_ns()
    try:
        code, executables = build_tests(repository, selection)
        if not code:
            code = build_fake_worker(repository)
    finally:
        metrics["buildSeconds"] = time.monotonic() - started
        collect("build", timing_started_ns)
    if code:
        return code
    built = modification_times(executables)
    started = time.monotonic()
    try:
        filterset = suites_module().filterset(suite)
        selected = [] if filterset is None else ["--filterset", filterset]
        required = required_packages(repository)
        no_tests = []
        with measured_phase(metrics, "inventory"):
            listing = list_tests(repository, selection, *selected)
            metrics["inventory"] = check_selection(listing, required, suite)
            packages, reason = planned_packages(repository, listing, suite)
            if packages is not None:
                terms = " | ".join(f"package(={name})" for name in packages)
                selected = ["--filterset", f"({filterset}) & ({terms})"]
                listing = list_tests(repository, selection, *selected)
                metrics["inventory"] = check_selection(listing, required, suite, only=set(packages))
                # A plan may name only packages that have no quick tests.
                no_tests = ["--no-tests", "pass"]
            report_selection(metrics, packages, reason)
        concurrency = [] if threads is None else ["--test-threads", str(threads)]
        with measured_phase(metrics, "tests"):
            code = run_tests(repository, selection, [*concurrency, *selected, *no_tests],
                             report=report, destination=junit("tests"), metrics=metrics)
        if code:
            return code
        if swift_fixture:
            names = " | ".join(f"test(={name})" for name in SWIFT_FIXTURES)
            ignored = ["--run-ignored", "only", "--filterset", f"package({SWIFT_PACKAGE}) & ({names})"]
            with measured_phase(metrics, "swiftFixture"):
                listing = list_tests(repository, selection, *ignored)
                found = {(item["package-name"], name) for item in listing["rust-suites"].values()
                         for name in matched_tests(item)}
                if found != {(SWIFT_PACKAGE, name) for name in SWIFT_FIXTURES}:
                    raise ValueError("Swift fixture filters do not match the expected storage tests")
                code = run_tests(repository, selection, [*concurrency, *ignored],
                                 report=report, destination=junit("swift"), metrics=metrics)
            if code:
                return code
        if all_targets and suite not in ("heavy", "helper"):
            # nextest does not run doc tests. Keep this inside executionSeconds,
            # but expose its whole cost.
            timing_started_ns = time.time_ns()
            try:
                with measured_phase(metrics, "docTests"):
                    return subprocess.run(["cargo", "test", "--manifest-path", str(repository / "Cargo.toml"),
                                           "--locked", "--timings", "--doc", "-p", DESKTOP_PACKAGE],
                                          cwd=repository, check=False).returncode
            finally:
                collect("doc", timing_started_ns)
        return 0
    finally:
        metrics["executionSeconds"] = time.monotonic() - started
        report_rebuilds(built, metrics)


def run_native_tests(root=None, swift_fixture=False, *, suite="full", all_targets=False,
                     threads=None, timings_json=None):
    if suite not in ("quick", "heavy", "full", "helper"):
        raise ValueError("unknown Rust test suite")
    if swift_fixture and suite in ("quick", "helper"):
        raise ValueError("the Swift integration fixture requires the heavy or full suite")
    if threads is not None and not 1 <= threads <= 64:
        raise ValueError("test threads must be between 1 and 64")
    repository = (ROOT if root is None else Path(root)).resolve()
    require_nextest(repository)
    host = platform.uname()
    metrics = {"schemaVersion": 2, "suite": suite,
               "platform": f"{host.system}-{host.release}-{host.machine}",
               "cpuCount": os.cpu_count(), "allTargets": all_targets, "threads": threads,
               "buildSeconds": 0, "rebuiltAfterBuild": [],
               "phaseSeconds": {name: 0 for name in ("diagnosticContext", "inventory", "tests",
                                                     "swiftFixture", "docTests")},
               "executionSeconds": 0, "exitCode": 1}
    diagnostics = None if timings_json is None else Path(timings_json).parent
    if diagnostics is not None:
        metrics["cargoTimingReports"] = []
        metrics["junitReports"] = []
    started = time.monotonic()
    try:
        if diagnostics is not None:
            with measured_phase(metrics, "diagnosticContext"):
                metrics["context"] = diagnostic_context(repository)
        metrics["exitCode"] = _run_native_tests(
            repository, swift_fixture, suite, all_targets, threads, metrics, diagnostics)
        return metrics["exitCode"]
    finally:
        metrics["totalSeconds"] = time.monotonic() - started
        print(f"[rust-tests] Suite {suite}; build {metrics['buildSeconds']:.2f}s; "
              f"execution {metrics['executionSeconds']:.2f}s; "
              f"total {metrics['totalSeconds']:.2f}s; exit {metrics['exitCode']}", flush=True)
        print("[rust-tests] Phases: " + "; ".join(
            f"{name} {seconds:.2f}s" for name, seconds in metrics["phaseSeconds"].items()), flush=True)
        if timings_json is not None:
            path = Path(timings_json)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(metrics, indent=2) + "\n", encoding="utf-8")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--swift-fixture", action="store_true",
                        help="also run the ignored Swift capture fixtures from the same build")
    parser.add_argument("--suite", choices=("quick", "heavy", "full", "helper"), default="full",
                        help="helper: the heavy tests that need only the built Windows recording helper")
    parser.add_argument("--all-targets", action="store_true",
                        help="also build and run workspace binary/integration targets and desktop doc tests")
    parser.add_argument("--threads", type=int, choices=range(1, 65),
                        help="tests run at once across all targets; defaults to the CPU count")
    parser.add_argument("--timings-json", type=Path)
    args = parser.parse_args(argv)
    try:
        return run_native_tests(swift_fixture=args.swift_fixture, suite=args.suite,
                                all_targets=args.all_targets, threads=args.threads,
                                timings_json=args.timings_json)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"Native CI tests failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
