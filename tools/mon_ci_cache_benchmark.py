"""Capture comparable Rust target sizes around the benchmark cache action."""
import argparse
import json
import os
from pathlib import Path


def target_sizes(target):
    sizes = {"totalBytes": 0, "incrementalBytes": 0, "files": 0}
    for path in target.rglob("*"):
        if path.is_symlink() or not path.is_file():
            continue
        size = path.stat().st_size
        sizes["totalBytes"] += size
        sizes["files"] += 1
        if "incremental" in path.relative_to(target).parts[:-1]:
            sizes["incrementalBytes"] += size
    return sizes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("restored", "built"))
    args = parser.parse_args()
    hit = os.environ["MON_CI_RUST_CACHE_HIT"]
    cold = os.environ["MON_CACHE_COLD"] == "true"
    report = {
        "sourceSha": os.environ["GITHUB_SHA"],
        "runnerOs": os.environ["RUNNER_OS"],
        "runnerArchitecture": os.environ["RUNNER_ARCH"],
        "imageVersion": os.environ.get("ImageVersion"),
        "phase": args.phase,
        "cold": cold,
        "workspaceCrates": os.environ["MON_CACHE_WORKSPACE"] == "true",
        "requestedIncremental": os.environ["MON_CACHE_INCREMENTAL"],
        "effectiveIncremental": os.environ.get("CARGO_INCREMENTAL"),
        "exactCacheHit": hit,
        **target_sizes(Path("app/src-tauri/target")),
    }
    output = Path("output/cache-benchmark") / f"{args.phase}.json"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if args.phase == "restored" and hit != ("false" if cold else "true"):
        raise SystemExit("Unexpected cache hit/miss; this cell cannot be used as a paired measurement")


if __name__ == "__main__":
    main()
