"""How the transducer worker cuts utterances, with fake inference; no model or user data."""
import array
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import wave

RATE = 16000
FRAMES = 31 * RATE
# The tokens that the fake library returns for each of its two speech segments:
# "x" is stamped inside the silence before the speech and "z" inside the silence behind it.
TEXT = "axbcd" + "e" * 26 + "z"


SENSE_VOICE = ["--sense-voice-language", "auto", "--sense-voice-itn", "1"]
# SenseVoice's first speech segment is "今 日は 晴れ。 Hello world" with spaces and an ITN
# space at both ends; the second is nothing but spaces and has no utterance text.
SENSE_VOICE_TEXT = "今日は晴れ。 Hello world"
NEMO = ["--transducer-model-type", "nemo_transducer"]
# Haas's text starts with a space, has a character in three byte pieces, and ends within a character.
NEMO_TEXT = "今叱。\ufffd"


def run(worker, library, directory, *arguments, kind="reazon"):
    engine = []
    for name in ("model", "tokens", "vad") if kind == "sense_voice" else ("model", "decoder", "joiner", "tokens", "vad"):
        engine += [f"--{name}", str(directory / name)]
    engine += {"reazon": [], "sense_voice": SENSE_VOICE, "nemo": NEMO}[kind]
    engine += ["--library", str(library), "--threads", "1", "--vad-enabled", "1",
               "--vad-threshold", "0.5", "--vad-min-speech", "0.25", "--vad-min-silence", "0.5",
               "--vad-max-speech", "30", "--vad-pad", "0.2"]
    result = subprocess.run([str(worker), *engine, *map(str, arguments)],
                            capture_output=True, text=True, encoding="utf-8", timeout=30)
    assert result.returncode == 0, f"worker failed ({result.returncode}): {result.stderr}"


def continuous(worker, library, directory, audio, kind="reazon", frames=FRAMES, seconds=30):
    """Returns the utterances of each speech segment on the continuous VAD path."""
    runs, output = directory / "runs.json", directory / "staged.jsonl"
    runs.write_text(json.dumps([[0, frames]]), encoding="utf-8")
    run(worker, library, directory, "--mon-continuous-vad-v1", 1, "--vad-lookahead", 0,
        "--decode-seconds", seconds, "--attempt-id", "test", "--cancel", directory / "cancel",
        "--runs", runs, "--output", output, "--file", audio, kind=kind)
    records = [json.loads(line) for line in output.read_text(encoding="utf-8").splitlines()]
    utterances = [record for record in records if record["type"] == "utterance"]
    for record in utterances:
        tokens_match(record)
    return utterances


def tokens_match(record):
    """The times of the tokens belong to the text of the utterance, in order and inside it."""
    def letters(items):
        return "".join("".join(item["text"] for item in items).split())
    tokens, length = record["tokens"], (record["end"] - record["first"]) * 1_000_000 // RATE
    assert letters(tokens) == letters(record["segments"]), record
    starts = [token["startUs"] for token in tokens]
    assert starts == sorted(starts) and all(0 <= start <= length for start in starts), record


def windowed(worker, library, directory, audio, kind="reazon"):
    """Returns the result of one window on the path without continuous VAD."""
    output = directory / "result.json"
    run(worker, library, directory, "--mon-first-frame", 0, "--mon-end-frame", FRAMES,
        "--output", output, "--file", audio, kind=kind)
    return json.loads(output.read_text(encoding="utf-8"))


def times_stay_inside(result):
    """The worker adds silence around each input; the times it reports must not leave the input."""
    duration = result["durationUs"]
    tokens = result["tokens"]
    # "a" is at the start of the input and "b" 2.0 s after it, as without the silence.
    assert tokens[2]["startUs"] - tokens[0]["startUs"] == 2_000_000, tokens[:3]
    # "x" was stamped inside the silence before the speech, so it starts with "a", not before it.
    assert tokens[1]["startUs"] == tokens[0]["startUs"], tokens[:2]
    for token in tokens:
        assert 0 <= token["startUs"] <= duration, token
    for segment in result["segments"]:
        assert 0 <= segment["startUs"] < segment["endUs"] <= duration, segment
    # "z" was stamped inside the silence behind the speech, so it ends the input and is kept.
    ends = [segment["endUs"] for segment in result["segments"] if segment["text"] == "z"]
    assert len(ends) == 2 and ends[0] < ends[1], ends


def cuts(worker, library, directory, *parts, **options):
    """Speaks and pauses for the given seconds in turn, and returns where the utterances are."""
    # About -50 dBFS: a pause is quiet compared with the speech, not on a fixed scale.
    samples = array.array("h")
    for index, seconds in enumerate(parts):
        level = 0 if index % 2 else 100
        samples.extend(level if i % 2 else -level for i in range(round(seconds * RATE)))
    audio = directory / "speech.wav"
    with wave.open(str(audio), "wb") as target:
        target.setnchannels(1)
        target.setsampwidth(2)
        target.setframerate(RATE)
        target.writeframes(samples.tobytes())
    records = continuous(worker, library, directory, audio, frames=len(samples), **options)
    spans = [(record["first"] / RATE, record["end"] / RATE) for record in records]
    assert spans[0][0] == 0 and abs(spans[-1][1] - sum(parts)) < 0.001, spans
    return spans


def long_speech(worker, library, directory):
    """Speech that is longer than the limit is cut at a pause, and nothing is lost or repeated."""
    def check(*parts, **options):
        spans = cuts(worker, library, directory, *parts, **options)
        limit = options.get("seconds", 30)
        assert all(end - first <= limit for first, end in spans), spans
        assert all(a[1] == b[0] for a, b in zip(spans, spans[1:])), spans
        return [end for _, end in spans[:-1]]

    # A pause for breath in the last third of the limit, but not one long before it.
    cut, = check(8, 0.3, 13.7, 0.3, 17, kind="nemo")
    assert 22 < cut < 22.3, cut
    # 0.12 s is a stop consonant and stays inside its word. In the last 2 s it is the best there is.
    cut, = check(22, 0.12, 5.88, 0.15, 8, kind="nemo")
    assert 28 < cut <= 28.15, cut
    # Without any pause, the limit is where the utterance ends.
    cut, = check(40, kind="nemo")
    assert 28 < cut <= 30, cut
    # ReazonSpeech gets 2.5 s of silence around its input, which counts towards the 30 s.
    cut, = check(40)
    assert 25.5 < cut <= 27.5, cut
    # The setting is the limit.
    first, second = check(8, 0.3, 8, 0.3, 5, kind="nemo", seconds=10)
    assert 8 < first < 8.3 and 16.3 < second < 16.6, (first, second)

    # Between two utterances, a short rest goes to the later one and a long silence to neither.
    spans = cuts(worker, library, directory, 3, 0.8, 3, 2, 3, kind="nemo")
    assert len(spans) == 3 and spans[1][0] == spans[0][1], spans
    assert spans[2][0] - spans[1][1] > 1.5, spans


def main(worker, library):
    with tempfile.TemporaryDirectory() as temporary:
        directory = Path(temporary).resolve()
        audio = directory / "silence.wav"
        with wave.open(str(audio), "wb") as target:
            target.setnchannels(1)
            target.setsampwidth(2)
            target.setframerate(RATE)
            target.writeframes(bytes(FRAMES * 2))

        records = continuous(worker, library, directory, audio)
        assert len(records) == 2, records
        for record in records:
            # One utterance for the whole speech segment, with the text unchanged.
            length = (record["end"] - record["first"]) * 1_000_000 // RATE
            assert record["segments"] == [{"startUs": 0, "endUs": length, "text": TEXT}], record["segments"]

        long_speech(worker, library, directory)

        # The window path still cuts at a gap of 0.5 s between tokens and after 10 s.
        output = windowed(worker, library, directory, audio)
        assert output["backendId"] == "sherpa-onnx-transducer"
        assert sorted(output["models"]) == ["decoder", "joiner", "library", "model", "tokens"]
        segments = output["segments"]
        times_stay_inside(output)
        parts = ["ax", "bc", "d" + "e" * 24, "ee", "z"]
        assert [segment["text"] for segment in segments] == parts * 2, segments

        # SenseVoice: spaces inside Japanese and at the ends of the text go, one space stays
        # between scripts, and a result of nothing but spaces is not an utterance text.
        records = continuous(worker, library, directory, audio, kind="sense_voice")
        assert len(records) == 2, records
        length = (records[0]["end"] - records[0]["first"]) * 1_000_000 // RATE
        assert records[0]["segments"] == [{"startUs": 100000, "endUs": length, "text": SENSE_VOICE_TEXT}], records[0]
        assert records[1]["segments"] == [], records[1]
        output = windowed(worker, library, directory, audio, kind="sense_voice")
        assert output["backendId"] == "sherpa-onnx-sense-voice"
        assert sorted(output["models"]) == ["library", "model", "tokens"]
        assert [segment["text"] for segment in output["segments"]] == [SENSE_VOICE_TEXT], output["segments"]
        # SenseVoice gets no silence around its input: its first token, stamped 0.1 s into
        # the input, stays at 0.1 s. With the 2 s lead of ReazonSpeech it would move to 0.
        assert output["tokens"][0]["startUs"] == 100000, output["tokens"][:2]

        # Haas: the bytes of a character are one token, so the pause inside it cuts the text
        # after the character, not within it. An unfinished character does not break the output.
        for record in continuous(worker, library, directory, audio, kind="nemo"):
            length = (record["end"] - record["first"]) * 1_000_000 // RATE
            assert record["segments"] == [{"startUs": 100000, "endUs": length, "text": NEMO_TEXT}], record
        output = windowed(worker, library, directory, audio, kind="nemo")
        assert output["backendId"] == "sherpa-onnx-nemo-transducer"
        assert sorted(output["models"]) == ["decoder", "joiner", "library", "model", "tokens"]
        assert [segment["text"] for segment in output["segments"]] == ["今叱", "。\ufffd"] * 2, output["segments"]
        assert [token["text"] for token in output["tokens"]] == [" ", "今", "叱", "。", "\ufffd"] * 2, output["tokens"]
        # No silence around the input, as for SenseVoice.
        assert output["tokens"][0]["startUs"] == 100000, output["tokens"][:2]


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
