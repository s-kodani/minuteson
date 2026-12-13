"""Collect installed dependency notices offline; this is NOT a license clearance.

The selected target graph conservatively includes build dependencies, not
development or unreachable/platform-only packages. Package-provided texts are copied verbatim;
missing texts and source/license obligations remain explicit review work.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib

REPOSITORY = Path(__file__).resolve().parents[1]
NOTICE_NAME = re.compile(r"^(licen[sc]e|copying|notice|copyright)(?:$|[._-])", re.I)
NOTICE_DIRECTORY = re.compile(r"^(licen[sc]es?|notices?)$", re.I)
SOURCE_SUFFIXES = {".rs", ".py", ".c", ".cpp", ".cc", ".h", ".hpp", ".m", ".mm",
                   ".swift", ".js", ".ts", ".go", ".rb", ".java", ".sh"}
MAX_TEXT_BYTES = 1024 * 1024
MAX_TOTAL_BYTES = 16 * 1024 * 1024
OUTPUTS = ("THIRD_PARTY_NOTICES.txt", "third-party-inventory.json")
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def cargo_packages(metadata):
    graph = metadata["resolve"]
    nodes = {node["id"]: node for node in graph["nodes"]}
    root = graph["root"]
    if not root or root not in nodes:
        raise ValueError("Cargo metadata must have a resolved root package")
    reached, pending = set(), [root]
    while pending:
        package = pending.pop()
        if package in reached:
            continue
        reached.add(package)
        for dependency in nodes[package]["deps"]:
            if any(kind["kind"] in (None, "build") for kind in dependency["dep_kinds"]):
                pending.append(dependency["pkg"])
    packages = {package["id"]: package for package in metadata["packages"]}
    return [packages[key] for key in sorted(reached - set(metadata.get("workspace_members", [root])))]


def cargo_provenance(repository, package, locked):
    """Identify upstream archives separately from locally modified vendor files."""
    vendor = ((package.get("metadata") or {}).get("minuteson") or {}).get("vendor")
    if vendor is None:
        return (({"url": f"https://static.crates.io/crates/{package['name']}/{package['name']}-{package['version']}.crate",
                  "sha256": locked[(package["name"], package["version"], REGISTRY)]["checksum"],
                  "state": "source_reference_not_download_verified"}
                 if package.get("source") == REGISTRY else None), None)
    base = Path(package["manifest_path"]).parent
    archive_url = f"https://static.crates.io/crates/{package['name']}/{package['name']}-{package['version']}.crate"
    if (not isinstance(vendor, dict) or package.get("source") is not None
            or not base.is_relative_to(repository / "third-party/vendor")
            or base.is_symlink() or base.resolve() != base
            or vendor.get("archiveUrl") != archive_url
            or not isinstance(vendor.get("archiveSha256"), str)
            or not re.fullmatch(r"[0-9a-f]{64}", vendor["archiveSha256"])
            or not isinstance(vendor.get("vcsCommit"), str)
            or not re.fullmatch(r"[0-9a-f]{40}", vendor["vcsCommit"])):
        raise ValueError("modified vendor origin must identify its exact upstream crate and commit")
    modifications, files = vendor.get("modifications"), vendor.get("modifiedFiles")
    if (not isinstance(modifications, list) or not modifications
            or not all(isinstance(item, str) and item.strip() for item in modifications)
            or not isinstance(files, list) or not files
            or not all(isinstance(item, str) and item.strip() for item in files)
            or len(files) != len(set(files))):
        raise ValueError("modified vendor must describe its changes and modified files")
    modified = []
    for name in files:
        relative = Path(name)
        path = base / relative
        if (relative.is_absolute() or ".." in relative.parts or "\\" in name
                or path.is_symlink() or path.resolve() != path or not path.is_file()):
            raise ValueError("modified vendor file is missing, linked or outside its package")
        data = path.read_bytes()
        modified.append({"path": relative.as_posix(), "bytes": len(data), "sha256": sha(data)})
    return ({"url": archive_url, "sha256": vendor["archiveSha256"],
             "state": "upstream_source_reference_for_modified_vendor"},
            {"path": base.relative_to(repository).as_posix(), "upstreamCommit": vendor["vcsCommit"],
             "modifications": modifications, "modifiedFiles": modified})


def notice_files(base, declared=None):
    """Never follow package symlinks, including an explicit license-file."""
    if base.is_symlink() or not base.is_dir() or base.resolve() != base:
        raise ValueError("dependency directory is missing or linked")
    result = set()
    if declared:
        path = Path(declared)
        path = path if path.is_absolute() else base / path
        if not path.resolve().is_relative_to(base):
            raise ValueError("declared license file escapes its dependency")
        if path.is_file():
            result.add(path)
    for parent, directories, files in os.walk(base, followlinks=False):
        directories[:] = sorted(name for name in directories
                                if name not in (".git", "target", "node_modules")
                                and not (Path(parent) / name).is_symlink())
        for name in files:
            relative_parent = Path(parent).relative_to(base)
            in_notices = any(NOTICE_DIRECTORY.fullmatch(part) for part in relative_parent.parts)
            if (NOTICE_NAME.match(name) or in_notices) and Path(name).suffix.lower() not in SOURCE_SUFFIXES:
                result.add(Path(parent) / name)
    texts = []
    for path in sorted(result):
        if path.is_symlink() or path.resolve() != path or not path.is_file():
            raise ValueError("notice file is linked or not a regular file")
        if path.stat().st_size > MAX_TEXT_BYTES:
            raise ValueError("dependency notice exceeds the size limit")
        data = path.read_bytes()
        data.decode("utf8")  # Do not silently omit or replace invalid text.
        if data.strip():
            texts.append((str(path.relative_to(base)), data))
    return texts


def supplemental_files(repository, package, index, locked):
    matched = [entry for entry in index["packages"]
               if (entry["name"], entry["version"]) == (package["name"], package["version"])]
    if len(matched) > 1:
        raise ValueError("duplicate supplemental package")
    if not matched:
        return []
    entry = matched[0]
    base = Path(package["manifest_path"]).parent
    vcs_path = base / ".cargo_vcs_info.json"
    if vcs_path.is_symlink() or vcs_path.resolve() != vcs_path or vcs_path.stat().st_size > 65536:
        raise ValueError("crate VCS metadata is linked or oversized")
    vcs = json.loads(vcs_path.read_text(encoding="utf8"))
    if (package.get("source") != REGISTRY or package.get("license") != entry["declaredLicense"]
            or locked[(package["name"], package["version"], REGISTRY)]["checksum"] != entry["crateChecksum"]
            or vcs.get("git", {}).get("sha1") != entry["vcsCommit"]
            or vcs.get("path_in_vcs") != entry["vcsPath"]):
        raise ValueError("supplemental notice differs from the exact crate/commit/license")
    directory = repository / "third-party/notices"
    files = {record["path"]: record for record in index["files"]}
    result = []
    for name in entry["files"]:
        record = files[name]
        path = directory / name
        if (Path(name).is_absolute() or ".." in Path(name).parts or path.is_symlink()
                or path.resolve() != path or not path.is_file() or path.stat().st_size > MAX_TEXT_BYTES):
            raise ValueError("supplemental notice path is invalid, linked or oversized")
        data = path.read_bytes()
        data.decode("utf8")
        if (not data.strip() or sha(data) != record["sha256"] or len(data) != record["bytes"]
                or record["kind"] not in ("license_text", "upstream_license_reference", "license_template")
                or not record["sourceUrl"].startswith("https://")):
            raise ValueError("supplemental notice content/provenance changed")
        result.append((record, data))
    return result


def collect(repository, metadata, lock, target="aarch64-apple-darwin"):
    if target not in ("aarch64-apple-darwin", "x86_64-pc-windows-msvc"):
        raise ValueError("unsupported notice target")
    if lock.get("lockfileVersion") != 3:
        raise ValueError("npm lockfile version 3 is required")
    index_path = repository / "third-party/notices/index.json"
    if index_path.is_symlink() or index_path.resolve() != index_path or index_path.stat().st_size > MAX_TEXT_BYTES:
        raise ValueError("supplemental notice index is linked or oversized")
    index_bytes = index_path.read_bytes()
    index = json.loads(index_bytes)
    if index["schemaVersion"] != 1:
        raise ValueError("unsupported supplemental notice index")
    cargo_lock = tomllib.loads((repository / "Cargo.lock").read_text(encoding="utf8"))
    locked = {(entry["name"], entry["version"], entry.get("source")): entry for entry in cargo_lock.get("package", [])}
    dependencies = []
    for package in cargo_packages(metadata):
        base = Path(package["manifest_path"]).parent
        source, vendor = cargo_provenance(repository, package, locked)
        dependencies.append(("cargo", package["name"], package["version"],
                             package.get("license"), package.get("repository"),
                             notice_files(base, package.get("license_file")),
                             supplemental_files(repository, package, index, locked),
                             source, vendor))
    for location, package in sorted(lock["packages"].items()):
        if not location or package.get("dev") is True:
            continue
        parts = Path(location).parts
        if (len(parts) < 2 or parts[0] != "node_modules" or ".." in parts
                or Path(location).is_absolute() or package.get("link")):
            raise ValueError("npm dependency location is invalid or linked")
        base = repository / "app" / location
        installed = json.loads((base / "package.json").read_text(encoding="utf8"))
        expected_name = "/".join(parts[len(parts) - 1 - int(parts[-2].startswith("@")):])
        if installed["version"] != package["version"] or installed["name"] != expected_name:
            raise ValueError("installed npm name/version differs from the lockfile")
        dependencies.append(("npm", installed["name"], package["version"],
                             package.get("license"), None, notice_files(base), [], None, None))
    dependencies.sort(key=lambda item: item[:3])
    inventory = {"schemaVersion": 1, "target": target,
                 "scope": "resolved Cargo normal/build dependencies and npm production dependencies",
                 "licenseReview": "not_verified", "distributionReady": False,
                 "excluded": ["MinutesOn-owned code", "Rust standard library/toolchain", ("Apple SDK/system frameworks" if target == "aarch64-apple-darwin" else "Microsoft Windows SDK/system libraries"),
                              "separately obtained AI engines/models/runtime libraries"],
                 "lockHashes": {name: sha((repository / relative).read_bytes()) for name, relative in
                                (("cargo", "Cargo.lock"), ("npm", "app/package-lock.json"))},
                 "supplementManifestSha256": sha(index_bytes),
                 "packages": [], "missingNoticeTexts": [], "referenceOnlyPackages": [],
                 "unresolvedNoticeReviews": []}
    chunks = [b"MinutesOn third-party dependency notices\n\n"
              b"Collected package-provided texts, NOT a license clearance.\n"
              b"See third-party-inventory.json for scope, missing texts and exact versions.\n"
              b"Source availability, additional notices and model/engine licenses need review.\n\n"]
    total = 0
    for ecosystem, name, version, license_id, repository_url, texts, supplements, source, vendor in dependencies:
        key = f"{ecosystem}:{name}@{version}"
        entry = {"ecosystem": ecosystem, "name": name, "version": version,
                 "declaredLicense": license_id, "repository": repository_url, "noticeFiles": [],
                 "supplementalFiles": [record for record, _ in supplements], "sourceArchive": source}
        if vendor:
            entry["modifiedVendor"] = vendor
        supplement = next((p for p in index["packages"]
                           if ecosystem == "cargo" and (p["name"], p["version"]) == (name, version)), {})
        selected = supplement.get("selectedLicense")
        if selected:
            if selected not in (license_id or "").split(" OR "):
                raise ValueError("selected supplemental license is not declared by the package")
            entry["selectedLicense"] = selected
        review = supplement.get("noticeReview")
        if review:
            if (review.get("state") != "not_verified" or not review.get("reasons")
                    or not all(isinstance(reason, str) and reason.strip() for reason in review["reasons"])
                    or not review.get("sourceUrl", "").startswith("https://")):
                raise ValueError("supplemental notice review must retain its unresolved reasons")
            entry["noticeReview"] = review
            inventory["unresolvedNoticeReviews"].append({"package": key, **review})
        if not texts and not any(record["kind"] == "license_text" for record, _ in supplements):
            inventory["missingNoticeTexts"].append(key)
            if supplements:
                inventory["referenceOnlyPackages"].append(key)
        chunks.append(f"{'=' * 72}\n{key}\nDeclared license: {license_id or 'not supplied'}\n\n".encode())
        if vendor:
            chunks.append((f"Modified vendored dependency: {vendor['path']}\n"
                           f"Upstream archive before local modifications: {source['url']}\n"
                           f"Upstream archive SHA-256: {source['sha256']}\n"
                           f"Upstream VCS commit: {vendor['upstreamCommit']}\n"
                           + "Local modifications:\n" + "\n".join(vendor["modifications"])
                           + "\nModified file SHA-256 values:\n"
                           + "\n".join(f"{item['path']}: {item['sha256']}" for item in vendor["modifiedFiles"])
                           + "\n\n").encode())
        if selected:
            chunks.append(f"Selected license: {selected}\n".encode())
        if review:
            chunks.append(("Notice review remains open:\n" + "\n".join(review["reasons"])
                           + f"\nReview source: {review['sourceUrl']}\n\n").encode())
        for relative, data in texts:
            total += len(data)
            if total > MAX_TOTAL_BYTES:
                raise ValueError("dependency notices exceed the total size limit")
            entry["noticeFiles"].append({"path": relative, "bytes": len(data), "sha256": sha(data)})
            chunks.extend([f"--- {relative} ---\n".encode(), data, b"\n\n"])
        for record, data in supplements:
            total += len(data)
            if total > MAX_TOTAL_BYTES:
                raise ValueError("dependency notices exceed the total size limit")
            if record["kind"] == "license_template":
                chunks.append(b"Standard license template only; NOT a package-specific copyright notice.\n")
            chunks.extend([f"--- Supplemental {record['kind']}: {record['path']} ---\nSource: {record['sourceUrl']}\n".encode(),
                           data, b"\n\n"])
        if source and license_id and "MPL-2.0" in license_id:
            chunks.append(f"MPL source reference (retrieval not verified): {source['url']}\n"
                          f"Expected source archive SHA-256: {source['sha256']}\n\n".encode())
        inventory["packages"].append(entry)
    notices = b"".join(chunks)
    inventory["noticesSha256"] = sha(notices)
    inventory["noticesBytes"] = len(notices)
    return notices, inventory


def require_complete_notice_texts(inventory):
    """Refuse to publish an inventory that lists a package without its license text.

    collect() only records the gap so the inventory stays honest; the command
    that produces the files for a distributed app must not succeed with it.
    """
    missing = inventory["missingNoticeTexts"]
    if missing:
        raise ValueError(
            "license text is missing for " + ", ".join(missing)
            + "; add the upstream text and its record to third-party/notices/index.json")


def write_outputs(output, notices, inventory):
    if not output.is_absolute() or output.is_symlink() or output.resolve() != output:
        raise ValueError("generated notice directory must be an absolute non-linked path")
    output.mkdir(parents=True, exist_ok=True)
    for name in OUTPUTS:
        path = output / name
        if path.is_symlink() or (path.exists() and not path.is_file()):
            raise ValueError("generated notice output is linked or not a file")
    for name, data in zip(OUTPUTS, (notices, (json.dumps(inventory, ensure_ascii=False, indent=2) + "\n").encode())):
        temporary = None
        try:
            with tempfile.NamedTemporaryFile(dir=output, prefix=".notice-", delete=False) as stream:
                temporary = Path(stream.name)
                if os.name != "nt":
                    os.fchmod(stream.fileno(), 0o644)
                stream.write(data)
                stream.flush()
                os.fsync(stream.fileno())
            # Windows cannot replace or delete a still-open temporary file.
            os.replace(temporary, output / name)
        finally:
            if temporary is not None:
                temporary.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path)
    parser.add_argument("--target", choices=("aarch64-apple-darwin", "x86_64-pc-windows-msvc"),
                        default="aarch64-apple-darwin")
    args = parser.parse_args()
    output = args.output_dir or (REPOSITORY / ".cache" /
                                 ("windows-third-party-notices" if args.target == "x86_64-pc-windows-msvc"
                                  else "third-party-notices"))
    try:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--offline", "--locked", "--format-version", "1",
             "--filter-platform", args.target], cwd=REPOSITORY / "app/src-tauri", timeout=120))
        lock = json.loads((REPOSITORY / "app/package-lock.json").read_text(encoding="utf8"))
        notices, inventory = collect(REPOSITORY, metadata, lock, args.target)
        require_complete_notice_texts(inventory)
        write_outputs(output, notices, inventory)
        print(json.dumps({"packages": len(inventory["packages"]), "bytes": len(notices),
                          "missingNoticeTexts": inventory["missingNoticeTexts"], "licenseReview": "not_verified"}))
        return 0
    except (ValueError, OSError, KeyError, subprocess.SubprocessError) as error:
        parser.exit(1, f"Notice collection failed: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
