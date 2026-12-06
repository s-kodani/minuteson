"""Observe Cargo test artifacts and libtest or nextest results without using them to select tests."""
from collections import Counter
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import threading
import tomllib
from xml.etree import ElementTree


WORK = Path("output/rust-shadow")
RESULTS = Path("output/rust-tests/shadow.json")
SHARED_SKIP = "recording_segments::tests::four_hour_raw_prefix_exceeds_legacy_chunk_count_without_unbounded_descriptors"
TEST_RESULT = re.compile(r"test (.+?)(?: - should panic)? \.\.\. (ok|FAILED|ignored)(?:, .*)?")
RUNNING = re.compile(r"\s*Running unittests .* \((.+)\)\s*")
# A parent test may let an ignored child share its stream, so a later line never
# clears an exclusion or a failure.
PRECEDENCE = {"not-run": 0, "passed": 1, "failed": 2, "ignored": 3, "heavy": 3}
STATUSES = ("passed", "failed", "ignored", "heavy", "not-run")
EMIT = threading.Lock()


def warn(message):
    print(f"[rust-shadow] {message}", file=sys.stderr, flush=True)


def enabled():
    # The plan is generated in the changes job. It is data only.
    return bool(os.environ.get("MON_RUST_SHADOW_PLAN"))


def artifact(message):
    if (message.get("reason") != "compiler-artifact" or not message.get("executable")
            or message.get("profile", {}).get("test") is not True):
        return None
    target = message["target"]
    with Path(message["manifest_path"]).open("rb") as stream:
        package = tomllib.load(stream)["package"]["name"]
    return {
        "packageId": message["package_id"], "package": package,
        "target": target["name"], "kind": sorted(target["kind"]),
        "features": sorted(message["features"]), "executable": Path(message["executable"]).name,
        "tests": {},
    }


def observe_artifact(message, records):
    try:
        record = artifact(message)
        if record is not None:
            records[Path(message["executable"]).resolve()] = record
    except (OSError, AttributeError, KeyError, TypeError, ValueError) as error:
        warn(f"Cannot identify Cargo test artifact: {error}")


def record_test_line(line, tests):
    if match := TEST_RESULT.fullmatch(line.strip()):
        name, status = match.groups()
        status = {"ok": "passed", "FAILED": "failed", "ignored": "ignored"}[status]
        if PRECEDENCE[status] > PRECEDENCE.get(tests.get(name), -1):
            tests[name] = status


def emit(raw):
    """Forward a child's bytes unchanged, one whole line at a time."""
    with EMIT:
        buffer = getattr(sys.stdout, "buffer", None)
        if buffer is None:
            sys.stdout.write(raw.decode("utf-8", errors="replace"))
        else:
            sys.stdout.flush()
            buffer.write(raw)
        sys.stdout.flush()


def relay(command, handle, *, grace=30, **options):
    """Run a command, passing each output line to `handle`, and return its exit code."""
    child = subprocess.Popen(command, stdout=subprocess.PIPE, **options)

    def forward():
        for raw in child.stdout:
            try:
                handle(raw)
            except Exception as error:  # Observation must never stall or fail the tests.
                warn(f"Cannot record test output: {error}")

    reader = threading.Thread(target=forward, daemon=True)
    reader.start()
    code = child.wait()
    # Do not wait forever for a leftover descendant that still holds the stream.
    reader.join(grace)
    if reader.is_alive():
        warn("Test output stream stayed open after the process exited")
    else:
        child.stdout.close()
    return code


def suites_module():
    try:
        from tools import mon_rust_suites
    except ModuleNotFoundError:
        import mon_rust_suites
    return mon_rust_suites


def observe_inventory(records, listing):
    """Record each quick target's tests from nextest's inventory before anything runs."""
    try:
        suites = suites_module()
        rules = suites.heavy_rules()
        for target in listing["rust-suites"].values():
            record = records.get(Path(target["binary-path"]).resolve())
            if record is None:
                warn(f"No Cargo artifact for nextest target {target['binary-id']}")
                continue
            record["binaryId"] = target["binary-id"]
            names = list(target["testcases"])
            quick = set(suites.select_tests(names, "quick", rules)) if target["kind"] == "lib" else set(names)
            record["heavy"] = {}
            for name in names:
                if name not in quick:
                    status = "heavy"
                    record["heavy"][name] = next(
                        (rule.get("prefix", rule.get("name")) for rule in rules
                         if (name.startswith(rule["prefix"]) if "prefix" in rule else name == rule["name"])), None)
                else:
                    status = "ignored" if target["testcases"][name]["ignored"] else "not-run"
                record["tests"][name] = status
    except (OSError, AttributeError, KeyError, TypeError, ValueError) as error:
        warn(f"Cannot record test inventory: {error}")


def junit_results(path):
    results = {}
    for suite in ElementTree.parse(path).getroot().iter("testsuite"):
        for case in suite.iter("testcase"):
            if case.find("skipped") is None:
                failed = case.find("failure") is not None or case.find("error") is not None
                results.setdefault(suite.get("name"), {})[case.get("name")] = "failed" if failed else "passed"
    return results


def observe_results(records, path, code):
    """Apply one nextest run's JUnit report; tests it does not mention stay unrun."""
    try:
        results = junit_results(path)
    except (OSError, ElementTree.ParseError) as error:
        warn(f"Cannot read test results: {error}")
        results = {}
    for record in records.values():
        if "binaryId" not in record:
            continue
        tests = record["tests"]
        tests.update((name, status) for name, status in results.get(record["binaryId"], {}).items()
                     if name in tests)
        record["completed"] = "not-run" not in tests.values()
        record["exitCode"] = code if "failed" in tests.values() or not record["completed"] else 0


def write_report(path, report):
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    except OSError as error:
        warn(f"Cannot write diagnostics: {error}")


def cargo_message(text):
    try:
        message = json.loads(text)
    except ValueError:
        return None
    # Tests may print JSON of their own; only Cargo's messages are consumed.
    return message if isinstance(message, dict) and isinstance(message.get("reason"), str) else None


def run_shared(command):
    if not enabled():
        return subprocess.call(command)
    separator = command.index("--") if "--" in command else len(command)
    command = [*command[:separator], "--message-format=json", "--color=never", *command[separator:]]
    records = {}
    current = None

    def handle(raw):
        nonlocal current
        text = raw.decode("utf-8", errors="replace").rstrip("\r\n")
        message = cargo_message(text)
        if message is not None:
            observe_artifact(message, records)
            if message["reason"] == "compiler-message":
                diagnostic = message["message"]
                emit(((diagnostic.get("rendered") or diagnostic.get("message") or "").rstrip() + "\n").encode())
            return
        emit(raw)
        if match := RUNNING.fullmatch(text):
            current = records.get(Path(match[1]).resolve())
            if current is not None:
                current["started"] = True
        elif current is not None:
            record_test_line(text, current["tests"])
            if text.startswith("test result:"):
                current["completed"] = True

    # Cargo announces each executable on stderr; one stream keeps the order.
    code = relay(command, handle, stderr=subprocess.STDOUT)
    for record in records.values():
        if record["package"] == "mon-media" and SHARED_SKIP in command:
            record["tests"][SHARED_SKIP] = "heavy"
        if code and record.get("started") and not record.get("completed"):
            record["exitCode"] = code
    write_report(WORK / "shared.json", {"exitCode": code, "targets": list(records.values())})
    return code


def combined_report(plan, phases, source_sha, runner_os):
    report = {**plan, "executedSha": source_sha, "os": runner_os, "phases": phases}
    targets = [target for phase in phases.values() if phase for target in phase["targets"]]
    candidates = plan.get("candidatePackages", [])
    selected = plan.get("selection") == "candidates"
    failures = []
    for target in targets:
        target["candidate"] = target["package"] in candidates if selected else None
        target["counts"] = dict(Counter(target["tests"].values()))
        if target["candidate"] is False:
            names = [name for name, result in target["tests"].items() if result == "failed"]
            if not names and target.get("exitCode"):
                names = [None]
            failures.extend({"package": target["package"], "target": target["target"], "test": name}
                            for name in names)
    report["outsideCandidateFailures"] = failures
    report["comparable"] = False
    if selected:
        expected = {(entry["package"], entry["target"], tuple(entry["kind"]))
                    for entry in plan["quickTargets"]}
        identities = [(entry["package"], entry["target"], tuple(entry["kind"])) for entry in targets]
        observed = set(identities)
        report["missingTargets"] = sorted(expected - observed)
        report["unexpectedTargets"] = sorted(observed - expected)
        report["comparable"] = (
            plan["sourceSha"] == source_sha and observed == expected and len(observed) == len(identities)
            and all(target.get("completed") is True for target in targets)
            and all(phase is not None for phase in phases.values())
        )
    return report


def summary_text(report):
    targets = [target for phase in report["phases"].values() if phase for target in phase["targets"]]
    failures = report["outsideCandidateFailures"]
    lines = [
        f"### Rust quick shadow — {report['os']}", "",
        f"- Selection: {report['selection']}. {report['reason']}",
        f"- Candidates: {', '.join(report['candidatePackages']) or 'every package (no narrower selection)'}",
        ("- Every planned target ran its quick tests." if report["comparable"]
         else "- Not usable as a complete comparison (see `shadow.json`)."),
        f"- Failures outside the candidates: {len(failures)}.",
        *(f"  - Possible missed regression: `{item['package']}` `{item['test'] or 'process failure'}`"
          for item in failures[:50]),
        "", "| Package | Candidate | Passed | Failed | Ignored | Heavy | Not run |",
        "| --- | --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for target in sorted(targets, key=lambda item: item["package"]):
        candidate = {True: "yes", False: "no", None: "-"}[target["candidate"]]
        counts = " | ".join(str(target["counts"].get(status, 0)) for status in STATUSES)
        lines.append(f"| {target['package']} | {candidate} | {counts} |")
    lines.extend(("", "Test names, features and outcomes are in `shadow.json` of the Rust diagnostics artifact. "
                  "No test was skipped because of this selection.", ""))
    return "\n".join(lines) + "\n"


def finish():
    if not enabled():
        return
    try:
        plan = json.loads(os.environ["MON_RUST_SHADOW_PLAN"])
        phases = {}
        for phase in ("shared", "quick"):
            source = WORK / f"{phase}.json"
            phases[phase] = json.loads(source.read_text(encoding="utf-8")) if source.is_file() else None
        source_sha = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True, timeout=10).strip()
        report = combined_report(plan, phases, source_sha, os.environ.get("RUNNER_OS"))
        write_report(RESULTS, report)
        if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(summary, "a", encoding="utf-8") as stream:
                stream.write(summary_text(report))
    except (OSError, subprocess.SubprocessError, AttributeError, KeyError, TypeError, ValueError) as error:
        warn(f"Cannot assemble diagnostics: {error}")


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if argv[:1] == ["shared"] and len(argv) > 1:
        # Everything after the phase is the command, including its own "--".
        return run_shared(argv[1:])
    if argv == ["finish"]:
        finish()
        return 0
    print("usage: mon_ci_rust_shadow.py shared COMMAND... | finish", file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
