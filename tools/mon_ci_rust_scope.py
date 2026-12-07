"""Compute the workspace Rust test plan of a desktop PR: which packages' quick tests it must run."""
from collections import defaultdict
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess


KNOWN_NON_LIBRARY = {
    "mon-desktop": {("mon-desktop", "bin"), ("build-script-build", "custom-build")},
    "mon-contracts": {("export-schema", "bin")},
    "mon-capture-ffi": {("build-script-build", "custom-build")},
    "mon-update-verify": {("mon-update-verify", "bin")},
    # The fake worker that tests install; its library holds the installer and the steps.
    "mon-test-worker": {("mon-test-worker", "bin")},
}
LIBRARY_KINDS = {"lib", "rlib", "staticlib", "cdylib"}
VENDORED = "third-party/vendor/flacenc-0.5.1/Cargo.toml"
REFERENCE = re.compile(
    r"""(?:\binclude(?:_str|_bytes)?\s*!|#\s*\[\s*path\s*=|CARGO_MANIFEST_DIR|"""
    r"""\brerun-if-changed|\b(?:include|concat|env)\s*!)\s*[^;\n]*|"""
    r"""["'](?:[^"'\n]*[/\\])?(?:\.\.(?=[/\\"'])|(?:crates|src-tauri)(?=[/\\]))[^"'\n]*["']"""
)


class UncertainPlan(ValueError):
    """The changed inputs or their entire Cargo graph could not be classified."""


def cargo_metadata(root, *options):
    result = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1", *options],
        cwd=root, capture_output=True, check=True, timeout=120,
    )
    return json.loads(result.stdout)


def relative_path(value, root):
    path = Path(value)
    if not path.is_absolute():
        raise UncertainPlan("Cargo reported a relative manifest or dependency path")
    # Do not turn a symlink or case-only mismatch into an ownership match.
    if path.resolve() != path:
        raise UncertainPlan("Cargo path contains an indirect directory")
    return "/".join(path.relative_to(root).parts)


def workspace_graph(metadata, root):
    packages = {package["id"]: package for package in metadata["packages"]}
    members = set(metadata["workspace_members"])
    if not members or members != packages.keys():
        raise UncertainPlan("Incomplete workspace membership")
    roots = {}
    packages_by_name = {}
    libraries = {}
    for package_id, package in packages.items():
        manifest = PurePosixPath(relative_path(package["manifest_path"], root))
        crate = manifest.parent
        name = package["name"]
        if manifest.name != "Cargo.toml" or not re.fullmatch(r"[A-Za-z0-9_-]+", name):
            raise UncertainPlan("Unrecognized workspace package")
        if crate in roots or name in packages_by_name or package["source"] is not None:
            raise UncertainPlan("Ambiguous workspace package")
        roots[crate] = package_id
        packages_by_name[name] = package_id
        other = set()
        library_targets = []
        for target in package["targets"]:
            kinds = set(target["kind"])
            src = PurePosixPath(relative_path(target["src_path"], root))
            if not src.is_relative_to(crate):
                raise UncertainPlan("Cargo target source outside its package")
            if kinds and kinds <= LIBRARY_KINDS and target["test"]:
                library_targets.append({
                    "packageId": package_id, "package": name, "target": target["name"],
                    "kind": sorted(kinds), "doctest": target["doctest"],
                })
            elif len(kinds) == 1:
                other.add((target["name"], next(iter(kinds))))
            else:
                raise UncertainPlan("Unrecognized Cargo target")
        has_library = name != "mon-update-verify"
        if len(library_targets) != int(has_library) or other != KNOWN_NON_LIBRARY.get(name, set()):
            raise UncertainPlan("New or changed Cargo target needs coverage review")
        if library_targets:
            libraries[package_id] = library_targets[0]
    edges = {}
    for package_id, package in packages.items():
        dependencies = set()
        for dependency in package["dependencies"]:
            if dependency.get("path") is not None:
                path = PurePosixPath(relative_path(dependency["path"], root))
                dep_id = roots.get(path)
                if dep_id is None or packages_by_name.get(dependency["name"]) != dep_id:
                    raise UncertainPlan("Unresolved local Cargo dependency")
                # Keep normal, dev, build, optional and every target cfg.
                dependencies.add(dep_id)
        edges[package_id] = dependencies
    return roots, libraries, edges


def audit_resolve(metadata, edges, root):
    packages = {package["id"]: package for package in metadata["packages"]}
    resolved = {node["id"]: {entry["pkg"] for entry in node["deps"]}
                for node in metadata["resolve"]["nodes"]}
    members = set(edges)
    if (set(metadata["workspace_members"]) != members or not members <= resolved.keys()
            or any(dep not in resolved for deps in resolved.values() for dep in deps)):
        raise UncertainPlan("Incomplete resolved Cargo dependency graph")
    for package_id in resolved.keys() - members:
        package = packages[package_id]
        if package["source"] is None and relative_path(package["manifest_path"], root) != VENDORED:
            raise UncertainPlan("Unreviewed local Cargo patch or external package")
        # Any external-to-workspace path must eventually have such an edge.
        if resolved[package_id] & members:
            raise UncertainPlan("External package depends on a workspace package")
    for package_id, dependencies in edges.items():
        if (resolved[package_id] & members) - dependencies:
            raise UncertainPlan("Resolved Cargo graph contains an unknown workspace edge")


def reverse_closure(edges, changed):
    reverse = defaultdict(set)
    for package, dependencies in edges.items():
        for dependency in dependencies:
            reverse[dependency].add(package)
    selected = set(changed)
    pending = list(changed)
    while pending:
        for dependent in reverse[pending.pop()] - selected:
            selected.add(dependent)
            pending.append(dependent)
    return selected


def safe_diff_paths(changes):
    seen = set()
    for status, name in changes:
        path = PurePosixPath(name)
        lower = name.casefold()
        if (status not in {"A", "D", "M"} or lower in seen or path.is_absolute()
                or path.as_posix() != name or ".." in path.parts
                or not re.fullmatch(r"[A-Za-z0-9_./-]+", name)):
            raise UncertainPlan("Ambiguous path or unsupported status in Git diff")
        seen.add(lower)


def references(root, revision, name):
    source = subprocess.run(["git", "show", f"{revision}:{name}"], cwd=root,
                            capture_output=True, check=True, timeout=10).stdout.decode("utf-8")
    if "\0" in source:
        raise UncertainPlan("Rust input contains binary data")
    return sorted(REFERENCE.findall(source))


def calculate(changes, base, root, *, metadata=cargo_metadata, read_references=references):
    """Only ordinary source edits qualify; every uncertain input leaves all quick tests eligible."""
    if changes is None:
        raise UncertainPlan("Git diff unavailable")
    safe_diff_paths(changes)
    if not changes:
        raise UncertainPlan("No Rust source changes")
    if any(PurePosixPath(name).suffix != ".rs" for _, name in changes):
        raise UncertainPlan("Shared configuration, resource or unclassified input changed")
    roots, libraries, edges = workspace_graph(metadata(root, "--no-deps"), root)
    changed = set()
    for status, name in changes:
        path = PurePosixPath(name)
        crate = next((parent for parent in path.parents if parent in roots), None)
        if crate is None or not path.is_relative_to(crate / "src") or path == crate / "src":
            raise UncertainPlan("Input is outside a workspace package's ordinary Rust source")
        candidate = root / name
        if status != "D" and (not candidate.is_file() or candidate.is_symlink() or candidate.resolve() != candidate):
            raise UncertainPlan("Rust input is missing or indirect")
        if path.is_relative_to(crate / "src/bin") or path == crate / "src/main.rs":
            raise UncertainPlan("Binary target requires separate coverage review")
        old = [] if status == "A" else read_references(root, base, name)
        new = [] if status == "D" else read_references(root, "HEAD", name)
        if old != new:
            raise UncertainPlan("Rust file references changed outside the Cargo dependency graph")
        changed.add(roots[crate])
    audit_resolve(metadata(root, "--all-features"), edges, root)
    selected = reverse_closure(edges, changed)
    if not selected <= libraries.keys():
        raise UncertainPlan("Selected package has no quick library target")
    targets = sorted((libraries[package] for package in libraries), key=lambda entry: entry["package"])
    return {
        "selection": "candidates",
        "reason": "Changed Rust packages and their transitive reverse dependencies",
        "changedPackages": sorted(libraries[package]["package"] for package in changed),
        "candidatePackages": sorted(libraries[package]["package"] for package in selected),
        "quickTargets": targets,
        "dependencyGraph": {
            entry["package"]: sorted(libraries[dependency]["package"]
                                     for dependency in edges[entry["packageId"]] if dependency in libraries)
            for entry in targets
        },
    }


def plan(changes, base, native_matrix, root):
    report = {"schemaVersion": 1, "baseSha": base,
              "sourceSha": os.environ.get("GITHUB_SHA"), "changes": changes,
              "nativeMatrix": native_matrix, "selection": "all", "candidatePackages": []}
    if not any(job["scope"] == "desktop" for job in native_matrix):
        report.update(selection="not-applicable", reason="No desktop native quick job planned")
        return report
    try:
        report["sourceSha"] = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=root, capture_output=True, check=True, timeout=10,
        ).stdout.decode("ascii").strip()
        report.update(calculate(changes, base, root))
    except UncertainPlan as error:
        report["reason"] = str(error)
    except (OSError, subprocess.SubprocessError, AttributeError, KeyError, TypeError, ValueError):
        report["reason"] = "Git input or Cargo metadata unavailable or inconsistent"
    return report
