#!/usr/bin/env python3
"""Rerun the failed jobs of a nightly full validation once when a job never got a runner.

A hosted macOS runner is sometimes not acquired in 15 minutes. GitHub then cancels the job
before its first step, and the night ends without that result. Test failures are not rerun.
"""
import json
import os
import subprocess
import sys

# Failures that are not tests: the gates only report other jobs, and the policy job checks the
# workflows, secrets and dependencies. Every other job counts as a test.
NOT_TEST_JOBS = frozenset({"validate / CI gate", "security / Security gate", "security / policy"})


def unacquired(job):
    """Cancelled before its first step. A job cancelled midway, as by its timeout, lists steps."""
    return job["conclusion"] == "cancelled" and job["steps"] == []


def decide(run, listing):
    """(rerun?, reason) from a run and its first attempt's jobs; ValueError for unreadable data."""
    if not (isinstance(run, dict) and type(run.get("run_attempt")) is int
            and all(isinstance(run.get(key), str) for key in ("event", "head_branch", "conclusion"))):
        raise ValueError("unexpected workflow run data")
    jobs = listing.get("jobs") if isinstance(listing, dict) else None
    if not (isinstance(jobs, list) and jobs and listing.get("total_count") == len(jobs)
            and all(isinstance(job, dict) and isinstance(job.get("steps"), list)
                    and isinstance(job.get("name"), str) and isinstance(job.get("conclusion"), str)
                    for job in jobs)):
        raise ValueError("unexpected or incomplete job list")
    if (run["event"], run["head_branch"], run["run_attempt"], run["conclusion"]) != (
            "schedule", "main", 1, "failure"):
        return False, "not the first attempt of a failed scheduled run on main"
    missed = [job["name"] for job in jobs if unacquired(job)]
    if not missed:
        return False, "every job got a runner"
    # `gh run rerun --failed` would run these again too.
    failed = [job["name"] for job in jobs
              if job["conclusion"] not in ("success", "skipped") and not unacquired(job)
              and job["name"] not in NOT_TEST_JOBS]
    if failed:
        return False, f"tests failed: {', '.join(failed)}"
    return True, f"no runner was acquired for: {', '.join(missed)}"


def api(path):
    result = subprocess.run(["gh", "api", path], stdout=subprocess.PIPE, check=True, timeout=60)
    return json.loads(result.stdout)


def main():
    try:
        repository, run_id = os.environ["GITHUB_REPOSITORY"], os.environ["MON_RUN_ID"]
        if not run_id.isdecimal():
            raise ValueError("the run ID is not a number")
        path = f"repos/{repository}/actions/runs/{run_id}"
        rerun, reason = decide(api(path), api(f"{path}/attempts/1/jobs?per_page=100"))
        if rerun:
            subprocess.run(["gh", "run", "rerun", run_id, "--failed", "--repo", repository],
                           check=True, timeout=60)
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        print(f"Cannot rerun the nightly validation: {error}", file=sys.stderr)
        return 1
    message = f"{'Rerunning the failed jobs' if rerun else 'Not rerunning'}: {reason}"
    print(message)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as stream:
            stream.write(message + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
