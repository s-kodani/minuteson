"""提出IDでMSIX・リリースノート・掲載内容の更新を再開し、掲載情報の他の項目や価格・市場を保持する。SAS URLは出力しない。"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from textwrap import indent
from urllib.parse import urlencode, urlsplit
import urllib.error
import urllib.request
import zipfile

from mon_release import GitHub, TAG, state
from mon_release_artifacts import digest
from mon_store_listing import ROOT, ListingError, apply_listing, listings_digest, pending_images, release_listings
from mon_store_provenance import verify_manifest

TERMINAL = {"Published", "Canceled", "CommitFailed", "PublishFailed", "PreProcessingFailed", "CertificationFailed", "ReleaseFailed"}
LOCALE = r"[A-Za-z]{2,8}(?:-[A-Za-z0-9]{1,8})*"
NOTES_MARKER = re.compile(r"<!--[ \t]*mon-store-notes\b")
NOTES_BLOCK = re.compile(rf"^<!-- mon-store-notes:({LOCALE})\n(.*?)^-->[ \t]*$", re.MULTILINE | re.DOTALL)
NOTES_LIMIT = 1500


class ReleaseNotesError(ValueError):
    """入力の本文やStoreの応答を含まない、運用担当者向けのエラー。"""


def release_notes_digest(notes):
    return hashlib.sha256(json.dumps(notes, ensure_ascii=False, sort_keys=True).encode("utf-8")).hexdigest()


def release_notes(release):
    record = state(release) or {}
    # 導入前の提出IDでは、元のパッケージだけを更新する。
    if record.get("storeSubmissionId") and "storeReleaseNotesSha256" not in record:
        return {}
    body = (release.get("body") or "").replace("\r\n", "\n").replace("\r", "\n")
    blocks = list(NOTES_BLOCK.finditer(body))
    if len(blocks) != len(NOTES_MARKER.findall(body)):
        raise ReleaseNotesError("Invalid Store release notes block; use a separate mon-store-notes comment per locale")
    notes = {}
    for block in blocks:
        locale, note = block.group(1).lower(), block.group(2).strip()
        if locale in notes:
            raise ReleaseNotesError(f"Duplicate Store release notes for {locale}")
        if not note or "<!--" in note or "-->" in note:
            raise ReleaseNotesError(f"Empty or invalid Store release notes for {locale}")
        if len(note) > NOTES_LIMIT:
            raise ReleaseNotesError(f"Store release notes for {locale} exceed {NOTES_LIMIT} characters")
        notes[locale] = note
    if not notes:
        raise ReleaseNotesError("Store release notes are required for a new submission")
    if record.get("storeSubmissionId") and record["storeReleaseNotesSha256"] != release_notes_digest(notes):
        raise ReleaseNotesError("Store release notes differ from the existing submission; restore the original text")
    return notes


def managed_listings(release, listings):
    """提出に使う掲載内容。導入前の提出IDは、作成したときの掲載内容のまま再開する。"""
    record = state(release) or {}
    if record.get("storeSubmissionId"):
        if "storeListingSha256" not in record:
            return {}
        if record["storeListingSha256"] != listings_digest(listings):
            raise ListingError("Store listing differs from the existing submission")
    return listings


def listing_languages(submission, notes, managed=()):
    listings = submission.get("listings")
    if not isinstance(listings, dict) or not listings:
        raise ReleaseNotesError("Store returned no listing languages")
    languages = {}
    for key, listing in listings.items():
        if not isinstance(key, str) or not re.fullmatch(LOCALE, key):
            raise ReleaseNotesError("Store returned an invalid listing language")
        locale = key.lower()
        if locale in languages or not isinstance(listing, dict) or not isinstance(listing.get("baseListing"), dict):
            raise ReleaseNotesError(f"Store returned a duplicate or invalid listing for {locale}")
        languages[locale] = key
    unlisted = sorted(set(managed) - languages.keys())
    if unlisted:
        raise ListingError(f"{ROOT} has no matching Store listing for " + ", ".join(unlisted))
    missing = sorted(languages.keys() - notes.keys())
    unexpected = sorted(notes.keys() - languages.keys())
    if missing or unexpected:
        details = []
        if missing:
            details.append("missing Store release notes for " + ", ".join(missing))
        if unexpected:
            details.append("no Store listing for " + ", ".join(unexpected))
        raise ReleaseNotesError("Listing languages do not match: " + "; ".join(details))
    return languages


def preview_release_notes(release, notes, summary_path, output_path):
    with summary_path.open("a", encoding="utf-8") as summary:
        summary.write(f"## Microsoft Store release notes · {release['tag_name']} (release ID {release['id']})\n\n")
        if not notes:
            summary.write("This existing submission predates release notes and will resume with its original listing text.\n")
        for locale, note in sorted(notes.items()):
            summary.write(f"### {locale} ({len(note)}/{NOTES_LIMIT})\n\n{indent(note, '    ')}\n\n")
    with output_path.open("a", encoding="utf-8") as output:
        output.write(f"notes_sha256={release_notes_digest(notes)}\n")


def preview_listings(repository, commit, listings, summary_path, output_path):
    with summary_path.open("a", encoding="utf-8") as summary:
        summary.write("## Microsoft Store listing\n\n")
        if not listings:
            summary.write("説明文・機能一覧・スクリーンショットは、Storeの今の内容を変えません。\n\n")
        for locale, listing in sorted(listings.items()):
            summary.write(f"### {locale}\n\n")
            unchanged = [label for key, label in (("description", "説明文"), ("features", "機能一覧"), ("screenshots", "スクリーンショット")) if key not in listing]
            if unchanged:
                summary.write(f"Storeの今の内容を変えない項目：{'、'.join(unchanged)}\n\n")
            if "description" in listing:
                summary.write(f"#### 説明文（{len(listing['description'])}文字）\n\n{indent(listing['description'], '    ')}\n\n")
            if "features" in listing:
                summary.write(f"#### 機能一覧（{len(listing['features'])}件）\n\n{indent(chr(10).join(listing['features']), '    ')}\n\n")
            for number, item in enumerate(listing.get("screenshots", ()), 1):
                url = f"https://raw.githubusercontent.com/{repository}/{commit}/{ROOT}/{locale}/screenshots/{item['file']}"
                summary.write(f"#### スクリーンショット{number}：`{item['file']}`\n\n{indent(item['caption'], '    ')}\n\n![{item['file']}]({url})\n\n")
    with output_path.open("a", encoding="utf-8") as output:
        output.write(f"listing_sha256={listings_digest(listings)}\n")


def http(url, data=None, method=None, headers=None):
    try:
        request = urllib.request.Request(url, data, headers or {}, method=method)
        with urllib.request.urlopen(request, timeout=120) as response:
            raw = response.read(32 * 1024 * 1024 + 1)
        if len(raw) > 32 * 1024 * 1024:
            raise ValueError("Store response exceeds limit")
        return json.loads(raw) if raw else None
    except urllib.error.HTTPError as error:
        raise ValueError(f"Store request failed ({error.code}); credentials/response redacted") from None


class Store:
    def __init__(self, *, read_only=False):
        self.read_only = read_only
        tenant = os.environ["STORE_TENANT_ID"]
        self.app = os.environ["STORE_APPLICATION_ID"]
        if not re.fullmatch(r"[0-9a-fA-F-]{36}", tenant) or not re.fullmatch(r"[A-Za-z0-9]+", self.app):
            raise ValueError("invalid Store tenant/application ID")
        result = http(f"https://login.microsoftonline.com/{tenant}/oauth2/token", urlencode({
            "grant_type": "client_credentials", "client_id": os.environ["STORE_CLIENT_ID"],
            "client_secret": os.environ["STORE_CLIENT_SECRET"], "resource": "https://manage.devcenter.microsoft.com",
        }).encode(), headers={"Content-Type": "application/x-www-form-urlencoded"})
        self.token = result["access_token"]

    def call(self, suffix="", data=None, method=None):
        if not re.fullmatch(r"(?:/submissions(?:/[A-Za-z0-9]+(?:/(?:status|commit))?)?)?", suffix):
            raise ValueError("invalid submission API path")
        if self.read_only and (method not in (None, "GET") or data is not None or not suffix.endswith("/status")):
            raise ValueError("Store polling only permits GET submission status")
        return http(f"https://manage.devcenter.microsoft.com/v1.0/my/applications/{self.app}{suffix}",
                    json.dumps(data).encode() if data is not None else None, method,
                    {"Authorization": "Bearer " + self.token, "Content-Type": "application/json"})

    def upload(self, url, package, images):
        if self.read_only:
            raise ValueError("Store polling cannot upload packages")
        parsed = urlsplit(url)
        if parsed.scheme != "https" or not parsed.hostname or not parsed.hostname.endswith(".blob.core.windows.net") or parsed.username or parsed.password:
            raise ValueError("Store returned an invalid Azure upload URL")
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as output:
            output.write(package, package.name)
            for name, path in images.items():
                output.write(path, name)
        http(url, archive.getvalue(), "PUT", {"x-ms-blob-type": "BlockBlob", "Content-Type": "application/zip"})


def update_submission(submission, package_name, notes=None, managed=None):
    result = dict(submission)
    if notes:
        managed = managed or {}
        languages = listing_languages(submission, notes, managed)
        listings = {}
        for locale, key in languages.items():
            listing = submission["listings"][key]
            base = apply_listing(listing["baseListing"], managed.get(locale, {}))
            listings[key] = dict(listing, baseListing=dict(base, releaseNotes=notes[locale]))
        result["listings"] = listings
    packages, replacement = [], None
    for item in result.get("applicationPackages", []):
        if item["fileName"] == package_name:
            # After PUT succeeds, a failed upload/commit leaves this package in
            # the stored submission. Reuse its ID, metadata and upload status.
            if replacement is not None or item.get("fileStatus") not in ("PendingUpload", "Uploaded"):
                raise ValueError("Store target package is duplicated or marked for deletion")
            replacement = dict(item)
        else:
            packages.append(dict(item, fileStatus="PendingDelete"))
    if replacement is None:
        replacement = {"fileName": package_name, "fileStatus": "PendingUpload", "minimumDirectXVersion": "None", "minimumSystemRam": "None"}
    result["applicationPackages"] = [*packages, replacement]
    result["targetPublishMode"] = "Immediate"
    return result


def resume(github, store, release, directory, listing_commit, listings):
    record = state(release) or {}
    record["status"] = "published"
    if record.get("storeSubmissionId"):
        submission_id = record["storeSubmissionId"]
        result = store.call(f"/submissions/{submission_id}/status")
        if result["status"] != "PendingCommit":
            record["store"] = result["status"]
            github.save_state(release, record)
            print(f"Store release {release['id']}: {result['status']}")
            return
    if not isinstance(release.get("tag_name"), str) or not TAG.fullmatch(release["tag_name"]) or release.get("draft") or release.get("prerelease"):
        raise ValueError("Store updates require a published stable release")
    notes = release_notes(release)
    managed = managed_listings(release, listings)
    # Only download inert build outputs. Never execute release/PR artifacts.
    subprocess.run(["gh", "release", "download", release["tag_name"], "--repo", github.repository,
                    "--pattern", "release-manifest.json", "--dir", str(directory)], check=True)
    proof = verify_manifest(github, release, directory / "release-manifest.json")
    if proof is None:
        print(f"Store release {release['id']}: release publication pending")
        return
    receipt, build_run_id = proof
    if listing_commit != receipt["sourceSha"]:
        raise ValueError("Store listing was not read from the released commit")
    record["sourceSha"] = receipt["sourceSha"]
    package_directory = directory / "package"
    package_directory.mkdir()
    subprocess.run(["gh", "run", "download", str(build_run_id), "--repo", github.repository,
                    "--name", "release-store", "--dir", str(package_directory)], check=True)
    name = receipt["binary"]
    package = package_directory / name
    if not package.is_file() or package.is_symlink() or package.stat().st_size != receipt["bytes"] or digest(package) != receipt["sha256"]:
        raise ValueError("Store package size/hash differs")
    if not record.get("storeSubmissionId"):
        application = store.call()
        if application.get("pendingApplicationSubmission"):
            raise ValueError("Partner Center already has a pending submission; reconcile it before retry")
        published = application.get("lastPublishedApplicationSubmission")
        if not published:
            raise ValueError("first Store publication must be completed in Partner Center")
        # 言語不足は提出を作成する前に検出する。PUT前にも作成済みの掲載情報を照合する。
        listing_languages(store.call(f"/submissions/{published['id']}"), notes, managed)
        submission = store.call("/submissions", method="POST")
        record.update(storeSubmissionId=submission["id"], storePackageSha256=receipt["sha256"],
                      storeReleaseNotesSha256=release_notes_digest(notes), storeListingSha256=listings_digest(managed), store="PendingCommit")
        # Persist ID immediately. If this write fails, the next attempt sees the
        # existing pending submission and stops instead of creating another.
        release = github.save_state(release, record)
    else:
        if record.get("storePackageSha256") != receipt["sha256"]:
            raise ValueError("cannot replace the package of an existing submission")
        submission = store.call(f"/submissions/{record['storeSubmissionId']}")
    submission_id = record["storeSubmissionId"]
    update = update_submission(submission, name, notes, managed)
    store.call(f"/submissions/{submission_id}", update, "PUT")
    store.upload(submission["fileUploadUrl"], package, pending_images(update, managed))
    store.call(f"/submissions/{submission_id}/commit", method="POST")
    record["store"] = "CommitStarted"
    github.save_state(github.release(release["id"]), record)
    print(f"Store release {release['id']}: submission committed; publication pending")


def poll(github, store, release):
    """Observe an existing ID, including PendingCommit, without resuming writes."""
    record = state(release) or {}
    submission_id = record.get("storeSubmissionId")
    if not submission_id:
        return
    result = store.call(f"/submissions/{submission_id}/status")
    # Merge the current state so a concurrent approved submission keeps its ID
    # and package binding. No build download, creation, PUT, upload, or commit.
    current = github.release(release["id"])
    latest = state(current) or {}
    if latest.get("storeSubmissionId") != submission_id:
        raise ValueError("Store submission changed during status polling")
    latest["store"] = result["status"]
    github.save_state(current, latest)
    print(f"Store release {release['id']}: {result['status']}")


def update_stores(github, mode, selected, releases, commit=None, listings=None):
    store = Store(read_only=mode == "poll")
    failures = []
    for release in releases:
        record = state(release)
        if release.get("draft") or release.get("prerelease"):
            continue
        if mode == "poll" and (not record or not record.get("storeSubmissionId") or
                               (not selected and record.get("store") in TERMINAL)):
            continue
        try:
            if mode == "poll":
                poll(github, store, release)
            else:
                with tempfile.TemporaryDirectory(prefix="mon-store-") as temporary:
                    resume(github, store, release, Path(temporary), commit, listings)
        except (ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
            if mode == "submit":
                current = github.release(release["id"])
                record = state(current) or {}
                record["store"] = "error"
                github.save_state(current, record)
            if isinstance(error, (ReleaseNotesError, ListingError)):
                raise
            failures.append(str(release["id"]))
    if failures:
        raise ValueError("Store updates failed for release IDs " + ", ".join(failures) + "; credentials/response redacted")


def main(mode="submit"):
    github = GitHub()
    selected = os.environ.get("MON_STORE_RELEASE_ID", "")
    if (selected or mode != "poll") and not re.fullmatch(r"[1-9][0-9]*", selected):
        raise ValueError("positive release ID required")
    if mode != "poll":
        release = github.release(int(selected))
        if release.get("draft") or release.get("prerelease") or not TAG.fullmatch(release.get("tag_name", "")):
            raise ValueError("Store approval requires a published stable release")
        if mode == "request":
            github.call("/actions/workflows/store-submission.yml/dispatches", {
                "ref": "main", "inputs": {"release_id": selected, "operation": "submit"}})
            return
        if os.environ.get("GITHUB_REF") != "refs/heads/main":
            raise ValueError("Store submission must run from main")
        notes = release_notes(release)
        with tempfile.TemporaryDirectory(prefix="mon-store-listing-") as temporary:
            commit, listings = release_listings(release["tag_name"], temporary)
            managed = managed_listings(release, listings)
            if mode == "preview":
                summary, output = Path(os.environ["GITHUB_STEP_SUMMARY"]), Path(os.environ["GITHUB_OUTPUT"])
                preview_release_notes(release, notes, summary, output)
                preview_listings(github.repository, commit, managed, summary, output)
                return
            if release_notes_digest(notes) != os.environ.get("MON_STORE_NOTES_SHA256"):
                raise ReleaseNotesError("Store release notes differ from the preview; start a new run and review again")
            if listings_digest(managed) != os.environ.get("MON_STORE_LISTING_SHA256"):
                raise ListingError("Store listing differs from the preview; start a new run and review again")
            update_stores(github, mode, selected, [release], commit, listings)
        return
    update_stores(github, mode, selected, [github.release(int(selected))] if selected else github.releases())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("submit", "poll", "request", "preview"))
    try:
        main(parser.parse_args().mode)
    except (ReleaseNotesError, ListingError) as error:
        raise SystemExit(str(error)) from None
    except (ValueError, KeyError, OSError, subprocess.SubprocessError):
        raise SystemExit("Store operation failed; inspect release state and Partner Center (credentials redacted)") from None
