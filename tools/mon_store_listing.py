"""リポジトリで管理するStoreの掲載内容（説明文・機能一覧・スクリーンショット）を読み、提出の掲載情報へ反映する。

`store/listings/<言語>/`に置いたものだけを扱う。置いていない項目は、Storeの今の内容を変えない。
"""
import hashlib
import io
import json
from pathlib import Path
import re
import struct
import subprocess
import tarfile

ROOT = "store/listings"
LOCALE = re.compile(r"[a-z]{2,8}(?:-[a-z0-9]{1,8})*")
ENTRIES = {"description.txt", "features.txt", "screenshots.json", "screenshots"}
IMAGE_NAME = re.compile(r"[a-z0-9][a-z0-9-]*\.png")
# Partner Centerの上限。画像の大きさは、デスクトップ用のスクリーンショットの条件。
DESCRIPTION_LIMIT = 10_000
FEATURE_COUNT, FEATURE_LIMIT = 20, 200
SCREENSHOT_COUNT, CAPTION_LIMIT = 10, 200
IMAGE_BYTES = 50 * 1024 * 1024
IMAGE_MINIMUM, IMAGE_MAXIMUM = (1366, 768), (3840, 2160)


class ListingError(ValueError):
    """掲載内容の誤り。運用担当者が直せるように、場所と理由だけを含む。"""


def require(condition, message):
    if not condition:
        raise ListingError(message)


def read_text(path):
    try:
        return path.read_bytes().decode("utf-8").replace("\r\n", "\n").strip()
    except UnicodeDecodeError:
        raise ListingError(f"{path.parent.name}/{path.name} is not UTF-8") from None


def image_size(data):
    if len(data) < 24 or data[:8] != b"\x89PNG\r\n\x1a\n" or data[12:16] != b"IHDR":
        return None
    return struct.unpack(">II", data[16:24])


def load_screenshots(directory, locale):
    try:
        rows = json.loads(read_text(directory / "screenshots.json"))
    except json.JSONDecodeError:
        raise ListingError(f"{locale}/screenshots.json is not valid JSON") from None
    require(isinstance(rows, list) and 1 <= len(rows) <= SCREENSHOT_COUNT,
            f"{locale}/screenshots.json needs 1 to {SCREENSHOT_COUNT} screenshots")
    folder, screenshots = directory / "screenshots", []
    for row in rows:
        require(isinstance(row, dict) and row.keys() == {"file", "caption"} and all(isinstance(v, str) for v in row.values()),
                f"{locale}/screenshots.json entries need only file and caption")
        name, caption, path = row["file"], row["caption"].strip(), folder / row["file"]
        require(IMAGE_NAME.fullmatch(name) and path.is_file() and not path.is_symlink(), f"{locale}: screenshot {name} is missing or has an invalid name")
        require(caption and "\n" not in caption and len(caption) <= CAPTION_LIMIT, f"{locale}: caption of {name} must be one line of 1 to {CAPTION_LIMIT} characters")
        require(path.stat().st_size <= IMAGE_BYTES, f"{locale}: {name} exceeds 50 MB")
        data = path.read_bytes()
        size = image_size(data)
        require(size is not None, f"{locale}: {name} is not a PNG file")
        for actual, minimum, maximum in zip(sorted(size, reverse=True), IMAGE_MINIMUM, IMAGE_MAXIMUM):
            require(minimum <= actual <= maximum, f"{locale}: {name} is {size[0]}x{size[1]}; it must be 1366x768 to 3840x2160")
        # 名前に中身のハッシュを使う。同じ画像は送り直さず、差し替えた画像は別の名前になる。
        upload = f"{locale}-{hashlib.sha256(data).hexdigest()[:20]}.png"
        require(upload not in {item["fileName"] for item in screenshots}, f"{locale}: {name} duplicates another screenshot")
        screenshots.append({"file": name, "fileName": upload, "caption": caption, "path": path})
    unused = {path.name for path in folder.iterdir()} - {item["file"] for item in screenshots}
    require(not unused, f"{locale}: unused files in screenshots: {', '.join(sorted(unused))}")
    return screenshots


def load_listings(root):
    listings = {}
    for directory in sorted(root.iterdir()) if root.is_dir() else ():
        locale = directory.name
        require(LOCALE.fullmatch(locale) and directory.is_dir() and not directory.is_symlink(), f"invalid listing language folder: {locale}")
        names = {path.name for path in directory.iterdir()}
        require(names and names <= ENTRIES, f"{locale}: unknown or no listing files: {', '.join(sorted(names - ENTRIES))}")
        require(("screenshots" in names) == ("screenshots.json" in names), f"{locale}: screenshots and screenshots.json are needed together")
        listing = {}
        if "description.txt" in names:
            listing["description"] = read_text(directory / "description.txt")
            require(0 < len(listing["description"]) <= DESCRIPTION_LIMIT, f"{locale}/description.txt must have 1 to {DESCRIPTION_LIMIT} characters")
        if "features.txt" in names:
            features = listing["features"] = [line.strip() for line in read_text(directory / "features.txt").split("\n")]
            require(len(features) <= FEATURE_COUNT and all(0 < len(line) <= FEATURE_LIMIT for line in features),
                    f"{locale}/features.txt needs 1 to {FEATURE_COUNT} lines of 1 to {FEATURE_LIMIT} characters, without blank lines")
        if "screenshots" in names:
            listing["screenshots"] = load_screenshots(directory, locale)
        listings[locale] = listing
    return listings


def listings_digest(listings):
    content = {locale: {**listing, **({"screenshots": [[item["fileName"], item["caption"]] for item in listing["screenshots"]]}
                                      if "screenshots" in listing else {})} for locale, listing in listings.items()}
    return hashlib.sha256(json.dumps(content, ensure_ascii=False, sort_keys=True).encode("utf-8")).hexdigest()


def release_listings(tag, directory):
    """公開したタグの時点の掲載内容を、コードを実行せずに取り出す。対象のコミットも返す。"""
    def git(*arguments):
        return subprocess.run(["git", *arguments], check=True, stdout=subprocess.PIPE).stdout

    git("fetch", "--quiet", "--depth=1", "--no-tags", "origin", f"refs/tags/{tag}")
    commit = git("rev-parse", "FETCH_HEAD^{commit}").decode().strip()
    # この仕組みより前のリリースには、フォルダーがない。
    if not git("ls-tree", "--name-only", commit, ROOT):
        return commit, {}
    with tarfile.open(fileobj=io.BytesIO(git("archive", "--format=tar", commit, ROOT))) as archive:
        archive.extractall(directory, filter="data")
    return commit, load_listings(Path(directory) / ROOT)


def apply_listing(base, listing):
    """1言語の掲載情報へ反映する。扱わない項目と、スクリーンショット以外の画像は変えない。"""
    result = {**base, **{key: listing[key] for key in ("description", "features") if key in listing}}
    if "screenshots" not in listing:
        return result
    wanted = {item["fileName"]: item for item in listing["screenshots"]}
    kept, current = [], {}
    for image in base.get("images") or []:
        if image.get("imageType") == "Screenshot" and image.get("fileName") in wanted:
            # 中断した提出の再開では、前回の登録とIDをそのまま使う。
            if image["fileName"] in current or image.get("fileStatus") not in ("PendingUpload", "Uploaded"):
                raise ValueError("Store screenshot is duplicated or marked for deletion")
            current[image["fileName"]] = image
        elif image.get("imageType") == "Screenshot":
            kept.append({**image, "fileStatus": "PendingDelete"})
        else:
            kept.append(image)
    result["images"] = [*kept, *({**current.get(name, {"fileName": name, "fileStatus": "PendingUpload", "imageType": "Screenshot"}),
                                  "description": item["caption"]} for name, item in wanted.items())]
    return result


def pending_images(submission, listings):
    """アップロードが済んでいない画像の、送信名とファイル。"""
    paths = {item["fileName"]: item["path"] for listing in listings.values() for item in listing.get("screenshots", ())}
    return {image["fileName"]: paths[image["fileName"]] for listing in submission.get("listings", {}).values()
            for image in listing.get("baseListing", {}).get("images") or []
            if image.get("fileStatus") == "PendingUpload" and image.get("fileName") in paths}
