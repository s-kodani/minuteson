"""The one automatic rerun of a nightly run whose jobs got no runner."""
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

import yaml

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("mon_nightly_rerun", ROOT / "tools/mon_nightly_rerun.py")
nightly = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(nightly)

RUN = {"event": "schedule", "head_branch": "main", "run_attempt": 1, "conclusion": "failure"}
STEPS = [{"name": "Set up job", "status": "completed", "conclusion": "success", "number": 1}]


def job(name, conclusion="success", steps=None):
    """The fields the jobs API returns that matter; an unacquired job is cancelled with no steps."""
    if steps is None:
        steps = [] if conclusion in ("cancelled", "skipped") else STEPS
    return {"name": name, "status": "completed", "conclusion": conclusion, "steps": steps}


def listing(*jobs):
    return {"total_count": len(jobs), "jobs": list(jobs)}


PASSED = (job("validate / changes"), job("validate / native (windows-2022)"),
          job("security / codeql (swift, macos-15-intel, manual)"))
# Runs 52863578253, 52638592057 and 52013786142, cut to the jobs that did not pass.
RECORDED = {
    "52863578253": listing(
        *PASSED, job("validate / native (macos-15)", "cancelled"), job("validate / browser (macos-15)", "cancelled"),
        job("security / policy", "failure"), job("security / codeql (rust, macos-15, none)", "cancelled"),
        job("security / Security gate", "failure"), job("validate / CI gate", "failure"),
        job("windows-runtime-cache", "skipped")),
    "52638592057": listing(
        *PASSED, job("validate / browser (macos-15)", "cancelled"), job("validate / native (macos-15)", "cancelled"),
        job("security / policy"), job("security / codeql (rust, macos-15, none)", "cancelled"),
        job("security / Security gate", "failure"), job("validate / CI gate", "failure"),
        job("windows-runtime-cache", "skipped")),
    "52013786142": listing(
        *PASSED, job("security / policy", "failure"), job("security / codeql (rust, macos-15, none)", "cancelled"),
        job("security / Security gate", "failure"), job("validate / CI gate"),
        job("windows-runtime-cache / publish")),
}
UNACQUIRED = job("validate / native (macos-15)", "cancelled")


class DecisionTests(unittest.TestCase):
    def test_the_recorded_nights_without_a_runner_are_rerun(self):
        for run, jobs in RECORDED.items():
            with self.subTest(run=run):
                rerun, reason = nightly.decide(RUN, jobs)
                self.assertTrue(rerun, reason)
                self.assertIn("codeql (rust, macos-15, none)", reason)

    def test_a_failed_test_is_never_rerun_even_beside_a_job_without_a_runner(self):
        for failed in (job("validate / native (windows-2022)", "failure"),
                       job("validate / browser (windows-2022, shard 1/2)", "failure"),
                       job("security / codeql (python, ubuntu-24.04, none)", "failure"),
                       job("security / docs", "failure"),
                       # A job that its timeout cancels has run steps: a hung test, not a missing runner.
                       job("validate / native (windows-2022)", "cancelled", STEPS),
                       job("validate / native (windows-2022)", "timed_out")):
            with self.subTest(name=failed["name"], conclusion=failed["conclusion"]):
                rerun, reason = nightly.decide(RUN, listing(UNACQUIRED, failed, job("validate / CI gate", "failure")))
                self.assertFalse(rerun)
                self.assertIn(failed["name"], reason)

    def test_failures_without_a_job_that_got_no_runner_are_not_rerun(self):
        for jobs in (listing(job("validate / native (macos-15)", "failure"), job("validate / CI gate", "failure")),
                     listing(*PASSED, job("security / policy", "failure"), job("security / Security gate", "failure")),
                     listing(job("validate / native (macos-15)", "cancelled", STEPS))):
            with self.subTest(jobs=[item["name"] for item in jobs["jobs"]]):
                self.assertFalse(nightly.decide(RUN, jobs)[0])

    def test_only_the_first_attempt_of_a_failed_scheduled_run_on_main_is_rerun(self):
        jobs = RECORDED["52638592057"]
        for key, value in (("event", "workflow_dispatch"), ("head_branch", "feature"), ("run_attempt", 2),
                           # Someone cancelled the whole run.
                           ("conclusion", "cancelled"), ("conclusion", "success")):
            with self.subTest(key=key, value=value):
                self.assertFalse(nightly.decide({**RUN, key: value}, jobs)[0])

    def test_data_it_cannot_read_is_an_error_and_not_a_decision(self):
        jobs = RECORDED["52638592057"]
        without_steps = {key: value for key, value in UNACQUIRED.items() if key != "steps"}
        for run, value in ((None, jobs), ({**RUN, "head_branch": None}, jobs), ({**RUN, "run_attempt": "1"}, jobs),
                           (RUN, None), (RUN, {}), (RUN, listing()), (RUN, {**jobs, "total_count": 101}),
                           (RUN, listing(without_steps)), (RUN, listing({**UNACQUIRED, "conclusion": None}))):
            with self.subTest(run=run, jobs=str(value)[:80]), self.assertRaises(ValueError):
                nightly.decide(run, value)


class ProgramTests(unittest.TestCase):
    def main(self, responses, run_id="52638592057"):
        calls = []

        def run(command, **options):
            calls.append(command)
            if command[1] == "api":
                response = responses.pop(0)
                if isinstance(response, Exception):
                    raise response
                return subprocess.CompletedProcess(command, 0, json.dumps(response).encode())
            return subprocess.CompletedProcess(command, 0)

        environment = {"GITHUB_REPOSITORY": "owner/repository", "MON_RUN_ID": run_id}
        with patch.dict(os.environ, environment), patch.object(nightly.subprocess, "run", side_effect=run), \
                redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            os.environ.pop("GITHUB_STEP_SUMMARY", None)
            code = nightly.main()
        return code, calls

    def test_reruns_the_failed_jobs_once_after_reading_the_first_attempt(self):
        code, calls = self.main([RUN, RECORDED["52638592057"]])
        self.assertEqual(code, 0)
        base = "repos/owner/repository/actions/runs/52638592057"
        self.assertEqual(calls, [
            ["gh", "api", base], ["gh", "api", f"{base}/attempts/1/jobs?per_page=100"],
            ["gh", "run", "rerun", "52638592057", "--failed", "--repo", "owner/repository"],
        ])

    def test_does_not_rerun_and_fails_when_it_cannot_decide(self):
        for responses in ([subprocess.CalledProcessError(1, "gh")], [RUN, subprocess.TimeoutExpired("gh", 60)],
                          [RUN, {"message": "Not Found"}]):
            with self.subTest(responses=str(responses)[:80]):
                code, calls = self.main(list(responses))
                self.assertEqual(code, 1)
                self.assertNotIn("rerun", [command[2] for command in calls])
        self.assertEqual(self.main([], run_id="1; true"), (1, []))

    def test_a_test_failure_ends_successfully_without_a_rerun(self):
        code, calls = self.main([RUN, listing(UNACQUIRED, job("validate / python", "failure"))])
        self.assertEqual((code, len(calls)), (0, 2))


class WorkflowTests(unittest.TestCase):
    def setUp(self):
        self.workflows = {path.name: yaml.safe_load(path.read_text(encoding="utf-8"))
                          for path in (ROOT / ".github/workflows").glob("*.yml")}
        self.workflow = self.workflows["desktop-daily-rerun.yml"]
        self.job = self.workflow["jobs"]["rerun"]

    def test_follows_only_the_scheduled_nightly_run_of_main(self):
        events = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(events, {"workflow_run": {
            "workflows": [self.workflows["desktop-daily.yml"]["name"]],
            "types": ["completed"], "branches": ["main"]}})
        self.assertEqual(" ".join(self.job["if"].split()),
                         "github.event.workflow_run.event == 'schedule' && "
                         "github.event.workflow_run.head_branch == 'main' && "
                         "github.event.workflow_run.run_attempt == 1 && "
                         "github.event.workflow_run.conclusion == 'failure'")

    def test_gives_the_write_permission_to_this_job_only_and_runs_main_code(self):
        self.assertEqual(self.workflow["permissions"], {})
        self.assertEqual(self.job["permissions"], {"actions": "write", "contents": "read"})
        writers = [(name, identifier) for name, workflow in self.workflows.items()
                   for identifier, definition in [("", workflow), *workflow["jobs"].items()]
                   if (definition.get("permissions") or {}).get("actions") == "write"]
        # The other writer dispatches the Store submission after a release is published.
        self.assertEqual(sorted(writers), [("desktop-daily-rerun.yml", "rerun"), ("store-submission.yml", "request")])
        checkout, decide = self.job["steps"]
        self.assertEqual(checkout["with"], {"ref": "main", "persist-credentials": False})
        # Values reach the program as environment variables, never as part of the command.
        self.assertEqual(decide["run"], "python3 tools/mon_nightly_rerun.py")


if __name__ == "__main__":
    unittest.main()
