#!/usr/bin/env python3
"""Public-data evaluation of speech recognition engines on the real resident worker.

The steps are the same for every candidate model: fetch a public dataset, build a
test set (utterances joined by silence, or a stretch of one meeting), run the
worker on the continuous-VAD path while measuring time and peak memory, and score
the result with CER (Japanese) or WER (English). The tool uses the standard
library only. The data and results stay under `output/` or `evaluation/data/`,
which Git ignores. The procedure is in
`.agents/skills/local-ai-integration/references/asr-model-comparison.md`.
"""

from __future__ import annotations

import argparse
import array
import csv
import json
import math
import random
import re
import struct
import subprocess
import sys
import tarfile
import time
import unicodedata
import urllib.parse
import urllib.request
import wave
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mon_eval  # noqa: E402  (reuses sha256_file, edit_distance and process_rss_kib)

RATE = 16000
HF = "https://huggingface.co"
FLEURS = {"fleurs-ja": "ja_jp", "fleurs-en": "en_us"}
AMI_MIRROR = "https://groups.inf.ed.ac.uk/ami/AMICorpusMirror/amicorpus"
AMI_ROWS = "https://datasets-server.huggingface.co/filter"
AMI_CHANNEL = {"ami-sdm": ("sdm", "{m}.Array1-01.wav"), "ami-ihm": ("ihm", "{m}.Mix-Headset.wav")}
# The meetings of the official scenario-only test partition (one of each series).
AMI_TEST_MEETINGS = ("ES2004a", "IS1009a", "TS3003a", "TS3007a")
DATASETS = (*FLEURS, *AMI_CHANNEL)
FILLERS = {"um", "uh", "mm", "hmm", "mhm", "mmm", "uhhuh", "mmhmm", "erm", "eh", "ah", "huh"}
# The VAD and decoding options of the product's ReazonSpeech path (models.md).
VAD_ARGS = ["--vad-threshold", "0.5", "--vad-min-speech", "0.25", "--vad-min-silence", "0.5",
            "--vad-max-speech", "30", "--vad-pad", "0.2"]


# ---------------------------------------------------------------- audio

def read_wav(path: Path) -> array.array:
    """Mono 16 kHz PCM16 or float32 WAV as signed 16-bit samples (FLEURS is float32)."""
    data = path.read_bytes()
    if data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        raise ValueError(f"not a WAV file: {path}")
    pos, fmt, pcm = 12, None, None
    while pos + 8 <= len(data):
        tag, size = data[pos:pos + 4], struct.unpack_from("<I", data, pos + 4)[0]
        body = data[pos + 8:pos + 8 + size]
        if tag == b"fmt ":
            fmt = struct.unpack_from("<HHIIHH", body)
            if fmt[0] == 0xFFFE:  # extensible: the real format is the first two bytes of the GUID
                fmt = (struct.unpack_from("<H", body, 24)[0], *fmt[1:])
        elif tag == b"data":
            pcm = body
            break
        pos += 8 + size + (size & 1)
    if fmt is None or pcm is None:
        raise ValueError(f"WAV without fmt or data: {path}")
    code, channels, rate, _, _, bits = fmt
    if channels != 1 or rate != RATE:
        raise ValueError(f"expected mono {RATE} Hz: {path} ({channels} ch, {rate} Hz)")
    if code == 1 and bits == 16:
        samples = array.array("h")
        samples.frombytes(pcm[:len(pcm) // 2 * 2])
        if sys.byteorder == "big":
            samples.byteswap()
        return samples
    if code == 3 and bits == 32:
        floats = array.array("f")
        floats.frombytes(pcm[:len(pcm) // 4 * 4])
        if sys.byteorder == "big":
            floats.byteswap()
        return array.array("h", (max(-32768, min(32767, round(x * 32767))) for x in floats))
    raise ValueError(f"unsupported WAV format {code}/{bits}: {path}")


def write_wav(path: Path, samples: array.array) -> None:
    with wave.open(str(path), "wb") as target:
        target.setnchannels(1)
        target.setsampwidth(2)
        target.setframerate(RATE)
        data = array.array("h", samples)
        if sys.byteorder == "big":
            data.byteswap()
        target.writeframes(data.tobytes())


def rms_db(samples: array.array) -> float:
    if not samples:
        return -120.0
    power = sum(x * x for x in samples) / len(samples)
    return 10 * math.log10(power / 32768 ** 2 + 1e-12)


# ---------------------------------------------------------------- fetch

def download(url: str, target: Path, attempts: int = 5) -> dict[str, Any]:
    target.parent.mkdir(parents=True, exist_ok=True)
    for attempt in range(attempts):
        if target.exists():
            break
        part = target.with_suffix(target.suffix + ".part")
        try:
            with urllib.request.urlopen(url, timeout=120) as response, part.open("wb") as out:
                while block := response.read(1 << 20):
                    out.write(block)
            part.replace(target)
        except OSError as error:  # the AMI mirror answers 503 now and then
            part.unlink(missing_ok=True)
            if attempt + 1 == attempts:
                raise
            print(f"retrying {url}: {error}", file=sys.stderr)
            time.sleep(10 * (attempt + 1))
    return {"url": url, "file": target.name, "bytes": target.stat().st_size, "sha256": mon_eval.sha256_file(target)}


def ami_rows(channel: str, meeting: str) -> list[dict[str, Any]]:
    rows, offset = [], 0
    while True:
        query = urllib.parse.urlencode({"dataset": "edinburghcstr/ami", "config": channel, "split": "test",
                                        "where": f"\"meeting_id\"='{meeting}'", "offset": offset, "length": 100})
        with urllib.request.urlopen(f"{AMI_ROWS}?{query}", timeout=120) as response:
            page = json.load(response)
        for item in page["rows"]:
            row = item["row"]
            rows.append({"begin": float(row["begin_time"]), "end": float(row["end_time"]),
                         "speaker": row["speaker_id"], "text": row["text"]})
        offset += len(page["rows"])
        if not page["rows"] or offset >= page["num_rows_total"]:
            return sorted(rows, key=lambda r: (r["begin"], r["end"]))


def command_fetch(args: argparse.Namespace) -> int:
    root = Path(args.data_dir) / args.dataset
    sources = []
    if args.dataset in FLEURS:
        base = f"{HF}/datasets/google/fleurs/resolve/main/data/{FLEURS[args.dataset]}"
        sources.append(download(f"{base}/test.tsv", root / "test.tsv"))
        archive = root / "test.tar.gz"
        sources.append(download(f"{base}/audio/test.tar.gz", archive))
        if not (root / "audio").exists():
            with tarfile.open(archive) as tar:
                tar.extractall(root / "audio", filter="data")
    else:
        channel, pattern = AMI_CHANNEL[args.dataset]
        for meeting in args.meeting or AMI_TEST_MEETINGS:
            name = pattern.format(m=meeting)
            sources.append(download(f"{AMI_MIRROR}/{meeting}/audio/{name}", root / name))
            segments = root / f"{meeting}.segments.json"
            if not segments.exists():
                segments.write_text(json.dumps(ami_rows(channel, meeting)), encoding="utf8")
    (root / "sources.json").write_text(json.dumps(sources, indent=1), encoding="utf8")
    print(json.dumps({"dataset": args.dataset, "files": len(sources)}))
    return 0


# ---------------------------------------------------------------- test sets

def silence(rng: random.Random, low: float = 0.8, high: float = 2.0) -> array.array:
    return array.array("h", bytes(int(rng.uniform(low, high) * RATE) * 2))


def fleurs_items(root: Path, min_db: float) -> list[dict[str, Any]]:
    index = {path.name: path for path in (root / "audio").rglob("*.wav")}
    items = []
    with (root / "test.tsv").open(encoding="utf8", newline="") as handle:
        for row in csv.reader(handle, delimiter="\t"):
            if row[1] in index:
                items.append({"path": index[row[1]], "text": row[2], "id": row[1]})
    return items


def ami_items(root: Path, pattern: str, meetings: tuple[str, ...]) -> list[dict[str, Any]]:
    items = []
    for meeting in meetings:
        wav = root / pattern.format(m=meeting)
        segments = root / f"{meeting}.segments.json"
        if not (wav.exists() and segments.exists()):
            continue
        for row in json.loads(segments.read_text(encoding="utf8")):
            words = row["text"].split()
            if 2.0 <= row["end"] - row["begin"] <= 20.0 and len(words) >= 5:
                items.append({"wav": wav, "begin": row["begin"], "end": row["end"], "text": row["text"], "id": f"{meeting}@{row['begin']:.2f}"})
    return items


def command_build_utterances(args: argparse.Namespace) -> int:
    """Utterances joined by silence; the reference span of each is known."""
    root = Path(args.data_dir) / args.dataset
    rng = random.Random(args.seed)
    cache: dict[Path, array.array] = {}
    if args.dataset in FLEURS:
        items = fleurs_items(root, args.min_rms_db)
    else:
        items = ami_items(root, AMI_CHANNEL[args.dataset][1], tuple(args.meeting or AMI_TEST_MEETINGS))
    rng.shuffle(items)

    def load(item: dict[str, Any]) -> array.array:
        if "path" in item:
            return read_wav(item["path"])
        if item["wav"] not in cache:
            cache[item["wav"]] = read_wav(item["wav"])
        return cache[item["wav"]][int(item["begin"] * RATE):int(item["end"] * RATE)]

    target = args.seconds if args.seconds else None
    chosen, seen, total = [], set(), 0.0
    reuse = []
    for item in items:
        clip = load(item)
        if rms_db(clip) < args.min_rms_db:  # a few recordings are nearly silent
            continue
        key = item["text"].strip().casefold()
        if key in seen:  # FLEURS has each sentence read by several speakers
            reuse.append((item, clip))
            continue
        seen.add(key)
        chosen.append((item, clip))
        total += len(clip) / RATE + 1.4
        if (target is None and len(chosen) >= args.count) or (target is not None and total >= target):
            break
    else:
        if target is not None:  # not enough distinct sentences: repeat other speakers
            for item, clip in reuse:
                chosen.append((item, clip))
                total += len(clip) / RATE + 1.4
                if total >= target:
                    break
    parts, spans, position = [silence(random.Random(1), 1.0, 1.0)], [], RATE
    for item, clip in chosen:
        spans.append({"first": position, "end": position + len(clip), "text": item["text"], "id": item["id"]})
        parts += [clip, silence(rng)]
        position += len(clip) + len(parts[-1])
    audio = array.array("h")
    for part in parts:
        audio.extend(part)
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    write_wav(out.with_suffix(".wav"), audio)
    meta = {"dataset": args.dataset, "mode": "utterances", "seed": args.seed, "frames": len(audio), "spans": spans}
    out.with_suffix(".json").write_text(json.dumps(meta, ensure_ascii=False), encoding="utf8")
    print(json.dumps({"utterances": len(spans), "seconds": round(len(audio) / RATE, 1)}))
    return 0


def command_build_meeting(args: argparse.Namespace) -> int:
    """A continuous stretch of one meeting; the reference is the ordered text of its segments."""
    root = Path(args.data_dir) / args.dataset
    channel, pattern = AMI_CHANNEL[args.dataset]
    samples = read_wav(root / pattern.format(m=args.meeting))
    start = args.start_seconds
    stop = min(start + args.minutes * 60, len(samples) / RATE)
    rows = [r for r in json.loads((root / f"{args.meeting}.segments.json").read_text(encoding="utf8"))
            if r["begin"] >= start and r["end"] <= stop]
    audio = samples[int(start * RATE):int(stop * RATE)]
    spans = [{"first": int((r["begin"] - start) * RATE), "end": int((r["end"] - start) * RATE),
              "text": r["text"], "id": f"{args.meeting}@{r['begin']:.2f}", "speaker": r["speaker"]} for r in rows]
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    write_wav(out.with_suffix(".wav"), audio)
    meta = {"dataset": args.dataset, "mode": "meeting", "meeting": args.meeting, "frames": len(audio), "spans": spans}
    out.with_suffix(".json").write_text(json.dumps(meta, ensure_ascii=False), encoding="utf8")
    print(json.dumps({"segments": len(spans), "seconds": round(len(audio) / RATE, 1)}))
    return 0


# ---------------------------------------------------------------- normalization and scoring

_KANJI_DIGIT = {"〇": 0, "零": 0, "一": 1, "二": 2, "三": 3, "四": 4, "五": 5, "六": 6, "七": 7, "八": 8, "九": 9}
_KANJI_UNIT = {"十": 10, "百": 100, "千": 1000}
_KANJI_RUN = re.compile(r"[〇零一二三四五六七八九十百千万]+")


def _kanji_number(run: str) -> str:
    if not re.search(r"[十百千万]", run):
        return "".join(str(_KANJI_DIGIT[c]) for c in run)
    total = section = 0
    current: int | None = None
    for char in run:
        if char in _KANJI_DIGIT:
            current = _KANJI_DIGIT[char]
        elif char in _KANJI_UNIT:
            section += (1 if current is None else current) * _KANJI_UNIT[char]
            current = None
        else:  # 万
            section += current or 0
            total += (section or 1) * 10000
            section, current = 0, None
    return str(total + section + (current or 0))


def normalize_ja(text: str, numerals: bool = False) -> str:
    """NFKC, no punctuation, symbols, spaces or controls. `numerals` writes kanji numbers as digits."""
    text = unicodedata.normalize("NFKC", text).casefold()
    text = "".join(c for c in text if unicodedata.category(c)[0] not in "PSZC")
    return _KANJI_RUN.sub(lambda m: _kanji_number(m.group()), text) if numerals else text


def normalize_en_basic(text: str) -> list[str]:
    """Lower case, no punctuation (an apostrophe inside a word stays), hyphens split words, fillers dropped."""
    text = unicodedata.normalize("NFKC", text).casefold().replace("-", " ").replace("’", "'")
    text = re.sub(r"[^\w\s']|_", " ", text)
    text = re.sub(r"(?<!\w)'|'(?!\w)", " ", text)
    return [w for w in text.split() if w not in FILLERS]


def english_normalizer(name: str):
    if name == "whisper":
        try:
            from whisper_normalizer.english import EnglishTextNormalizer  # type: ignore
        except ImportError as error:
            raise ValueError("--english-normalizer whisper needs `pip install whisper-normalizer`") from error
        engine = EnglishTextNormalizer()
        return lambda text: [w for w in engine(text).split() if w not in FILLERS]
    return normalize_en_basic


def align(reference: list[Any] | str, hypothesis: list[Any] | str) -> dict[str, Any]:
    """Edit operations (substitution, deletion, insertion) with the positions of the hypothesis items."""
    n, m = len(reference), len(hypothesis)
    rows = [list(range(m + 1))]
    for i in range(1, n + 1):
        previous, current = rows[-1], [i]
        r = reference[i - 1]
        for j in range(1, m + 1):
            current.append(min(previous[j - 1] + (r != hypothesis[j - 1]), previous[j] + 1, current[j - 1] + 1))
        rows.append(current)
    i, j = n, m
    sub = dele = ins = 0
    ins_positions, del_positions = [], []
    while i or j:
        if i and j and rows[i][j] == rows[i - 1][j - 1] + (reference[i - 1] != hypothesis[j - 1]):
            sub += reference[i - 1] != hypothesis[j - 1]
            i, j = i - 1, j - 1
        elif i and rows[i][j] == rows[i - 1][j] + 1:
            dele += 1
            del_positions.append(j)
            i -= 1
        else:
            ins += 1
            ins_positions.append(j - 1)
            j -= 1
    return {"sub": sub, "del": dele, "ins": ins, "errors": sub + dele + ins,
            "ins_positions": ins_positions, "del_positions": del_positions}


def hypothesis_utterances(records: list[dict[str, Any]]) -> list[dict[str, Any]]:
    return [{"first": r["first"], "end": r["end"], "text": " ".join(s["text"].strip() for s in r["segments"])}
            for r in records if r.get("type") == "utterance"]


def whisper_json_utterances(document: dict[str, Any]) -> list[dict[str, Any]]:
    """whisper.cpp `--output-json` segments (millisecond offsets) as utterances."""
    return [{"first": int(s["offsets"]["from"] * RATE / 1000), "end": int(s["offsets"]["to"] * RATE / 1000),
             "text": s["text"].strip()} for s in document["transcription"]]


def score_spans(reference: dict[str, Any], hypotheses: list[dict[str, Any]], lang: str, numerals: bool, normalizer: str) -> dict[str, Any]:
    """Each recognized utterance goes to the reference span it overlaps most; the rest are insertions."""
    spans = reference["spans"]
    assigned: list[list[str]] = [[] for _ in spans]
    extra: list[str] = []
    for utterance in hypotheses:
        best, overlap = None, 0
        for index, span in enumerate(spans):
            o = min(utterance["end"], span["end"]) - max(utterance["first"], span["first"])
            if o > overlap:
                best, overlap = index, o
        (assigned[best] if best is not None else extra).append(utterance["text"])
    if lang == "ja":
        prepare = lambda text: normalize_ja(text, numerals)  # noqa: E731
    else:
        prepare = english_normalizer(normalizer)
    joiner = "" if lang == "ja" else " "
    errors = total = sub = dele = ins = empty = 0
    for span, texts in zip(spans, assigned):
        ref = prepare(span["text"])
        hyp = prepare(joiner.join(texts))
        if not ref:
            continue
        result = align(ref, hyp)
        errors += result["errors"]
        sub, dele, ins = sub + result["sub"], dele + result["del"], ins + result["ins"]
        total += len(ref)
        empty += not hyp
    stray = sum(len(prepare(t)) for t in extra)
    return {"metric": "cer" if lang == "ja" else "wer", "rate": 100 * (errors + stray) / total if total else None,
            "sub": sub, "del": dele, "ins": ins + stray, "reference_units": total,
            "recognized_utterances": len(hypotheses), "reference_utterances": len(spans),
            "stray_utterances": len(extra), "empty_references": empty}


def score_meeting(reference: dict[str, Any], hypotheses: list[dict[str, Any]], normalizer: str, margin: int = 3) -> dict[str, Any]:
    """WER of the whole stretch, with the errors that sit at an utterance boundary counted apart."""
    words = english_normalizer(normalizer)
    ref = [w for span in reference["spans"] for w in words(span["text"])]
    hyp, boundary = [], set()
    for utterance in sorted(hypotheses, key=lambda u: u["first"]):
        hyp += words(utterance["text"])
        boundary.add(len(hyp))
    result = align(ref, hyp)
    near = lambda p: any(abs(p - b) <= margin for b in boundary)  # noqa: E731
    at_ins = sum(near(p + 1) for p in result["ins_positions"])
    at_del = sum(near(p) for p in result["del_positions"])
    duplicates = 0
    pieces = [words(u["text"]) for u in sorted(hypotheses, key=lambda u: u["first"])]
    for a, b in zip(pieces, pieces[1:]):
        k = min(3, len(a), len(b))
        duplicates += bool(k) and a[-k:] == b[:k]
    return {"metric": "wer", "rate": 100 * result["errors"] / len(ref) if ref else None, "sub": result["sub"],
            "del": result["del"], "ins": result["ins"], "reference_units": len(ref),
            "recognized_utterances": len(hypotheses), "boundary_insertions": at_ins, "boundary_deletions": at_del,
            "repeated_boundaries": duplicates}


def score(reference: dict[str, Any], hypotheses: list[dict[str, Any]], lang: str, normalizer: str) -> dict[str, Any]:
    if reference.get("mode") == "meeting":
        return {"normalizer": normalizer, **score_meeting(reference, hypotheses, normalizer)}
    result = {"normalizer": normalizer if lang == "en" else "ja-nfkc", **score_spans(reference, hypotheses, lang, False, normalizer)}
    if lang == "ja":
        result["numerals_unified"] = score_spans(reference, hypotheses, lang, True, normalizer)
    result["whole_text"] = score_whole_text(reference, hypotheses, lang, normalizer)
    return result


def score_whole_text(reference: dict[str, Any], hypotheses: list[dict[str, Any]], lang: str, normalizer: str) -> dict[str, Any]:
    """Error rate of all reference text against all recognized text, in time order.

    Utterance boundaries do not matter, so a model that merges or splits utterances differently from the
    reference (Whisper segments, for one) is not penalized by the span assignment of `score_spans`.
    """
    ordered = sorted(hypotheses, key=lambda u: u["first"])
    if lang == "ja":
        ref = list(normalize_ja(" ".join(span["text"] for span in reference["spans"])))
        hyp = list(normalize_ja(" ".join(u["text"] for u in ordered)))
    else:
        words = english_normalizer(normalizer)
        ref = words(" ".join(span["text"] for span in reference["spans"]))
        hyp = words(" ".join(u["text"] for u in ordered))
    result = align(ref, hyp)
    return {"metric": "cer" if lang == "ja" else "wer", "rate": 100 * result["errors"] / len(ref) if ref else None,
            "sub": result["sub"], "del": result["del"], "ins": result["ins"], "reference_units": len(ref)}


def command_score(args: argparse.Namespace) -> int:
    reference = json.loads(Path(args.reference).read_text(encoding="utf8"))
    path = Path(args.hypothesis)
    if args.format == "whisper-json":
        hypotheses = whisper_json_utterances(json.loads(path.read_text(encoding="utf8")))
    else:
        hypotheses = hypothesis_utterances([json.loads(line) for line in path.read_text(encoding="utf8").splitlines()])
    print(json.dumps(score(reference, hypotheses, args.lang, args.english_normalizer), ensure_ascii=False, indent=1))
    return 0


# ---------------------------------------------------------------- run and measure

def measure(command: list[str], env: dict[str, str] | None = None) -> dict[str, Any]:
    """Runs a command; returns wall time, peak memory of the process (not its children) and stderr."""
    started = time.perf_counter()
    process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, env=env)
    peak = 0
    import threading
    errors: list[bytes] = []
    reader = threading.Thread(target=lambda: errors.append(process.stderr.read()), daemon=True)  # type: ignore[union-attr]
    reader.start()
    while process.poll() is None:
        peak = max(peak, mon_eval.process_rss_kib(process) or 0)
        time.sleep(0.05)
    reader.join()
    return {"exit_code": process.returncode, "wall_seconds": time.perf_counter() - started,
            "peak_memory_mib": peak / 1024, "stderr": errors[0].decode("utf8", "replace") if errors else ""}


def command_measure(args: argparse.Namespace) -> int:
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    result = measure(command)
    result.pop("stderr")
    print(json.dumps(result))
    return result["exit_code"]


def command_run(args: argparse.Namespace) -> int:
    """The continuous-VAD path of the resident transducer worker, as the product starts it."""
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    reference = json.loads(Path(args.reference).read_text(encoding="utf8"))
    runs, staged, cancel = out / "runs.json", out / "staged.jsonl", out / "cancel"
    runs.write_text(json.dumps([[0, reference["frames"]]]))
    for stale in (staged, cancel):
        stale.unlink(missing_ok=True)
    engine = args.engine_args[1:] if args.engine_args[:1] == ["--"] else args.engine_args
    command = [args.worker, *engine, "--library", args.library, "--threads", str(args.threads), "--vad-enabled", "1",
               "--vad", args.vad, *VAD_ARGS, "--mon-continuous-vad-v1", "1", "--vad-lookahead", "0",
               "--decode-seconds", str(args.decode_seconds), "--attempt-id", "evaluation", "--cancel", str(cancel),
               "--runs", str(runs), "--output", str(staged), "--file", args.audio]
    measured = measure(command)
    if measured["exit_code"] != 0:
        raise ValueError(f"worker exited with {measured['exit_code']}: {measured['stderr'][-500:]}")
    records = [json.loads(line) for line in staged.read_text(encoding="utf8").splitlines()]
    seconds = reference["frames"] / RATE
    summary = {"audio_seconds": round(seconds, 1), "wall_seconds": round(measured["wall_seconds"], 1),
               "real_time_factor": round(measured["wall_seconds"] / seconds, 4),
               "peak_memory_mib": round(measured["peak_memory_mib"]), "threads": args.threads,
               "worker_sha256": mon_eval.sha256_file(Path(args.worker)), "audio_sha256": mon_eval.sha256_file(Path(args.audio))}
    if not args.no_score:
        summary["score"] = score(reference, hypothesis_utterances(records), args.lang, args.english_normalizer)
    (out / "result.json").write_text(json.dumps(summary, ensure_ascii=False, indent=1), encoding="utf8")
    print(json.dumps(summary, ensure_ascii=False, indent=1))
    return 0


# ---------------------------------------------------------------- command line

def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    fetch = sub.add_parser("fetch", help="download a public dataset (FLEURS or AMI) and record file hashes")
    fetch.add_argument("dataset", choices=DATASETS)
    fetch.add_argument("--data-dir", required=True)
    fetch.add_argument("--meeting", action="append", help="AMI meeting id (default: one meeting of each test series)")
    fetch.set_defaults(handler=command_fetch)
    utterances = sub.add_parser("build-utterances", help="join distinct utterances with silence into one WAV and its reference")
    utterances.add_argument("dataset", choices=DATASETS)
    utterances.add_argument("--data-dir", required=True)
    utterances.add_argument("--out", required=True, help="path stem; writes <stem>.wav and <stem>.json")
    utterances.add_argument("--count", type=int, default=100)
    utterances.add_argument("--seconds", type=float, help="instead of --count, build at least this long (speed tests)")
    utterances.add_argument("--seed", type=int, default=392)
    utterances.add_argument("--min-rms-db", type=float, default=-40.0, help="skip nearly silent recordings")
    utterances.add_argument("--meeting", action="append")
    utterances.set_defaults(handler=command_build_utterances)
    meeting = sub.add_parser("build-meeting", help="cut one continuous stretch of an AMI meeting and its reference")
    meeting.add_argument("dataset", choices=tuple(AMI_CHANNEL))
    meeting.add_argument("--data-dir", required=True)
    meeting.add_argument("--meeting", required=True)
    meeting.add_argument("--start-seconds", type=float, default=0.0)
    meeting.add_argument("--minutes", type=float, default=15.0)
    meeting.add_argument("--out", required=True)
    meeting.set_defaults(handler=command_build_meeting)
    run = sub.add_parser("run", help="run the resident worker on the continuous-VAD path, measure, and score")
    run.add_argument("--worker", required=True)
    run.add_argument("--library", required=True, help="sherpa-onnx-c-api library the worker loads")
    run.add_argument("--vad", required=True, help="silero_vad.onnx")
    run.add_argument("--audio", required=True)
    run.add_argument("--reference", required=True)
    run.add_argument("--lang", choices=("ja", "en"), required=True)
    run.add_argument("--out", required=True)
    run.add_argument("--threads", type=int, default=4, help="the analysis job default")
    run.add_argument("--decode-seconds", type=int, default=15)
    run.add_argument("--english-normalizer", choices=("basic", "whisper"), default="basic")
    run.add_argument("--no-score", action="store_true", help="measure time and memory only")
    run.add_argument("engine_args", nargs=argparse.REMAINDER, help="after `--`: the model arguments of the worker")
    run.set_defaults(handler=command_run)
    scoring = sub.add_parser("score", help="score a staged.jsonl (or whisper.cpp JSON) against a reference")
    scoring.add_argument("--reference", required=True)
    scoring.add_argument("--hypothesis", required=True)
    scoring.add_argument("--format", choices=("staged", "whisper-json"), default="staged")
    scoring.add_argument("--lang", choices=("ja", "en"), required=True)
    scoring.add_argument("--english-normalizer", choices=("basic", "whisper"), default="basic")
    scoring.set_defaults(handler=command_score)
    timer = sub.add_parser("measure", help="run any command and report wall time and peak memory")
    timer.add_argument("command", nargs=argparse.REMAINDER)
    timer.set_defaults(handler=command_measure)
    return parser


def main(argv: list[str] | None = None) -> int:
    try:
        args = build_parser().parse_args(argv)
        return args.handler(args)
    except (OSError, ValueError, KeyError, json.JSONDecodeError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
