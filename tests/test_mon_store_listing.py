"""Store listing files, their validation and their effect on a submission. No network or Store access."""
from copy import deepcopy
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile
import io

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import mon_store_listing as listing  # noqa: E402
import mon_store_submission as store  # noqa: E402


def png(width=1920, height=1080, content=b"a"):
    return b"\x89PNG\r\n\x1a\n" + struct.pack(">I", 13) + b"IHDR" + struct.pack(">II", width, height) + content


class StoreListingTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / listing.ROOT
        self.locale = self.root / "ja-jp"
        (self.locale / "screenshots").mkdir(parents=True)

    def write(self, name, value):
        (self.locale / name).write_bytes(value if isinstance(value, bytes) else value.encode("utf-8"))

    def screenshots(self, *images):
        for name, _, data in images:
            self.write(f"screenshots/{name}", data)
        self.write("screenshots.json", json.dumps([{"file": name, "caption": caption} for name, caption, _ in images]))

    def complete(self):
        self.write("description.txt", "会議の録音。\r\n\r\n議事録。\r\n")
        self.write("features.txt", "録音\n文字起こし\n")
        self.screenshots(("one.png", "録音の準備", png()), ("two.png", "文字起こし", png(content=b"b")))
        return listing.load_listings(self.root)

    def test_repository_listing_meets_the_store_limits(self):
        listings = listing.load_listings(Path(__file__).resolve().parents[1] / listing.ROOT)
        self.assertIn("ja-jp", listings)

    def test_listing_is_read_with_store_line_endings_and_content_names(self):
        loaded = self.complete()["ja-jp"]
        self.assertEqual(loaded["description"], "会議の録音。\n\n議事録。")
        self.assertEqual(loaded["features"], ["録音", "文字起こし"])
        self.assertEqual([item["caption"] for item in loaded["screenshots"]], ["録音の準備", "文字起こし"])
        self.assertEqual(len({item["fileName"] for item in loaded["screenshots"]}), 2)

    def test_invalid_listing_files_are_rejected(self):
        self.complete()
        long_features = "\n".join(["録音"] * 21)
        cases = {
            "empty description": ("description.txt", "\n"), "long description": ("description.txt", "あ" * 10_001),
            "not UTF-8": ("description.txt", b"\xff"), "blank feature": ("features.txt", "録音\n\n議事録"),
            "long feature": ("features.txt", "あ" * 201), "too many features": ("features.txt", long_features),
            "unknown file": ("descripton.txt", "誤記"), "invalid JSON": ("screenshots.json", "["),
            "no screenshots": ("screenshots.json", "[]"),
            "missing image": ("screenshots.json", '[{"file":"none.png","caption":"x"}]'),
            "outside path": ("screenshots.json", '[{"file":"../one.png","caption":"x"}]'),
            "unused image": ("screenshots.json", '[{"file":"one.png","caption":"x"}]'),
            "unknown key": ("screenshots.json", '[{"file":"one.png","caption":"x","order":1}]'),
            "long caption": ("screenshots.json", json.dumps([{"file": "one.png", "caption": "あ" * 201}])),
            "JPEG": ("screenshots/one.png", b"\xff\xd8\xff" + b"0" * 30),
            "small image": ("screenshots/one.png", png(1280, 720)), "large image": ("screenshots/one.png", png(3841, 2160)),
            "same image twice": ("screenshots/one.png", png(content=b"b")),
        }
        for label, (name, value) in cases.items():
            with self.subTest(label):
                path = self.locale / name
                original = path.read_bytes() if path.exists() else None
                self.write(name, value)
                with self.assertRaises(listing.ListingError):
                    listing.load_listings(self.root)
                path.unlink() if original is None else path.write_bytes(original)
        self.assertTrue(listing.load_listings(self.root))

    def test_digest_follows_text_images_captions_and_order(self):
        original = self.complete()
        digests = {listing.listings_digest(original), listing.listings_digest({})}
        for change in (lambda row: row.update(description="別"), lambda row: row.update(features=["別"]),
                       lambda row: row["screenshots"].reverse(), lambda row: row["screenshots"][0].update(caption="別"),
                       lambda row: row.pop("screenshots")):
            changed = deepcopy(original)
            change(changed["ja-jp"])
            digests.add(listing.listings_digest(changed))
        self.assertEqual(len(digests), 7)

    def test_only_managed_fields_and_changed_screenshots_are_updated(self):
        loaded = self.complete()
        names = [item["fileName"] for item in loaded["ja-jp"]["screenshots"]]
        logo = {"fileName": "logo.png", "fileStatus": "Uploaded", "id": "1", "imageType": "Icon"}
        kept = {"fileName": names[1], "fileStatus": "Uploaded", "id": "2", "imageType": "Screenshot", "description": "前の説明"}
        old = {"fileName": "old.png", "fileStatus": "Uploaded", "id": "3", "imageType": "Screenshot"}
        base = {"title": "MinutesOn", "keywords": ["会議"], "description": "前", "features": ["前"], "images": [logo, kept, old]}
        submission = {"listings": {"ja-JP": {"baseListing": base}}, "pricing": {"priceId": "Free"}}
        original, notes = deepcopy(submission), {"ja-jp": "更新"}
        updated = store.update_submission(submission, "new.msix", notes, loaded)
        result = updated["listings"]["ja-JP"]["baseListing"]
        self.assertEqual((result["title"], result["keywords"], updated["pricing"]), ("MinutesOn", ["会議"], {"priceId": "Free"}))
        self.assertEqual((result["description"], result["features"], result["releaseNotes"]),
                         ("会議の録音。\n\n議事録。", ["録音", "文字起こし"], "更新"))
        self.assertEqual(result["images"], [
            logo, {**old, "fileStatus": "PendingDelete"},
            {"fileName": names[0], "fileStatus": "PendingUpload", "imageType": "Screenshot", "description": "録音の準備"},
            {**kept, "description": "文字起こし"}])
        self.assertEqual(list(listing.pending_images(updated, loaded)), [names[0]])
        self.assertEqual(submission, original)
        # 中断後の再開では、同じ画像を重ねて登録しない。
        self.assertEqual(store.update_submission(updated, "new.msix", notes, loaded), updated)

    def test_unmanaged_listing_keeps_the_store_content(self):
        base = {"description": "前", "features": ["前"], "images": [{"fileName": "a.png", "imageType": "Screenshot", "fileStatus": "Uploaded"}]}
        self.assertEqual(listing.apply_listing(base, {}), base)
        self.assertEqual(listing.apply_listing(base, {"features": ["新"]}), {**base, "features": ["新"]})

    def test_duplicated_or_deleted_target_screenshot_is_not_rewritten(self):
        loaded = self.complete()["ja-jp"]
        image = {"fileName": loaded["screenshots"][0]["fileName"], "imageType": "Screenshot", "fileStatus": "Uploaded"}
        for images in ([image, dict(image)], [{**image, "fileStatus": "PendingDelete"}]):
            with self.assertRaises(ValueError):
                listing.apply_listing({"images": images}, loaded)

    def test_listing_language_without_a_store_listing_stops_before_a_submission(self):
        submission = {"listings": {"en-us": {"baseListing": {}}}}
        with self.assertRaises(listing.ListingError):
            store.listing_languages(submission, {"en-us": "Update"}, self.complete())

    def test_existing_submission_keeps_the_listing_it_was_created_with(self):
        loaded = self.complete()
        for record, expected in (({}, loaded), ({"storeSubmissionId": "S1"}, {}),
                                 ({"storeSubmissionId": "S1", "storeListingSha256": listing.listings_digest(loaded)}, loaded)):
            with patch.object(store, "state", return_value=record):
                self.assertEqual(store.managed_listings({}, loaded), expected)
        with patch.object(store, "state", return_value={"storeSubmissionId": "S1", "storeListingSha256": "0" * 64}):
            with self.assertRaises(listing.ListingError):
                store.managed_listings({}, loaded)

    def test_preview_shows_every_text_and_image_of_the_released_commit(self):
        loaded, commit = self.complete(), "a" * 40
        with tempfile.TemporaryDirectory() as temporary:
            summary, output = Path(temporary) / "summary", Path(temporary) / "output"
            store.preview_listings("owner/repo", commit, loaded, summary, output)
            text = summary.read_text(encoding="utf-8")
            for expected in ("    会議の録音。", "    文字起こし", "    録音の準備",
                             f"https://raw.githubusercontent.com/owner/repo/{commit}/store/listings/ja-jp/screenshots/one.png"):
                self.assertIn(expected, text)
            self.assertEqual(output.read_text(encoding="utf-8"), f"listing_sha256={listing.listings_digest(loaded)}\n")

    def test_upload_contains_the_package_and_only_the_given_images(self):
        package, image = self.locale / "description.txt", self.locale / "features.txt"
        self.write("description.txt", "package"), self.write("features.txt", "image")
        provider = object.__new__(store.Store)
        provider.read_only = False
        with patch.object(store, "http") as http:
            provider.upload("https://example.blob.core.windows.net/upload", package, {"ja-jp-1.png": image})
        with zipfile.ZipFile(io.BytesIO(http.call_args.args[1])) as archive:
            self.assertEqual({name: archive.read(name) for name in archive.namelist()}, {"description.txt": b"package", "ja-jp-1.png": b"image"})

    def test_listing_is_read_from_the_released_tag(self):
        self.complete()
        repository = self.root.parents[1]
        clone, extracted = repository / "clone", repository / "extracted"
        environment = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}

        def git(*arguments, cwd=repository):
            return subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid", *arguments],
                                  cwd=cwd, env=environment, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout.decode().strip()

        git("init", "-q", "-b", "main")
        git("commit", "-q", "--allow-empty", "-m", "before")
        git("tag", "v1.0.0")
        git("add", "store")
        git("commit", "-q", "-m", "listing")
        git("tag", "v1.1.0")
        released = git("rev-parse", "HEAD")
        self.write("description.txt", "公開後の変更")
        git("commit", "-q", "-am", "after")
        git("clone", "-q", "--depth=1", repository.as_uri(), str(clone))
        previous = Path.cwd()
        self.addCleanup(os.chdir, previous)
        os.chdir(clone)
        self.assertEqual(listing.release_listings("v1.0.0", extracted)[1], {})
        commit, loaded = listing.release_listings("v1.1.0", extracted)
        os.chdir(previous)
        self.assertEqual(commit, released)
        self.assertEqual(loaded["ja-jp"]["description"], "会議の録音。\n\n議事録。")


if __name__ == "__main__":
    unittest.main()
