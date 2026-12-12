"""How the transducer worker cuts utterances, with fake inference; no model or user data."""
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


def run(worker, library, directory, *arguments, sense_voice=False):
    engine = []
    for name in ("model", "tokens", "vad") if sense_voice else ("model", "decoder", "joiner", "tokens", "vad"):
        engine += [f"--{name}", str(directory / name)]
    engine += SENSE_VOICE if sense_voice else []
    engine += ["--library", str(library), "--threads", "1", "--vad-enabled", "1",
               "--vad-threshold", "0.5", "--vad-min-speech", "0.25", "--vad-min-silence", "0.5",
               "--vad-max-speech", "30", "--vad-pad", "0.2"]
    result = subprocess.run([str(worker), *engine, *map(str, arguments)],
                            capture_output=True, text=True, encoding="utf-8", timeout=30)
    assert result.returncode == 0, f"worker failed ({result.returncode}): {result.stderr}"


def continuous(worker, library, directory, audio, sense_voice=False):
    """Returns the utterances of each speech segment on the continuous VAD path."""
    runs, output = directory / "runs.json", directory / "staged.jsonl"
    runs.write_text(json.dumps([[0, FRAMES]]), encoding="utf-8")
    run(worker, library, directory, "--mon-continuous-vad-v1", 1, "--vad-lookahead", 0,
        "--decode-seconds", 15, "--attempt-id", "test", "--cancel", directory / "cancel",
        "--runs", runs, "--output", output, "--file", audio, sense_voice=sense_voice)
    records = [json.loads(line) for line in output.read_text(encoding="utf-8").splitlines()]
    return [record for record in records if record["type"] == "utterance"]


def windowed(worker, library, directory, audio, sense_voice=False):
    """Returns the result of one window on the path without continuous VAD."""
    output = directory / "result.json"
    run(worker, library, directory, "--mon-first-frame", 0, "--mon-end-frame", FRAMES,
        "--output", output, "--file", audio, sense_voice=sense_voice)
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
        records = continuous(worker, library, directory, audio, sense_voice=True)
        assert len(records) == 2, records
        length = (records[0]["end"] - records[0]["first"]) * 1_000_000 // RATE
        assert records[0]["segments"] == [{"startUs": 100000, "endUs": length, "text": SENSE_VOICE_TEXT}], records[0]
        assert records[1]["segments"] == [], records[1]
        output = windowed(worker, library, directory, audio, sense_voice=True)
        assert output["backendId"] == "sherpa-onnx-sense-voice"
        assert sorted(output["models"]) == ["library", "model", "tokens"]
        assert [segment["text"] for segment in output["segments"]] == [SENSE_VOICE_TEXT], output["segments"]
        # SenseVoice gets no silence around its input: its first token, stamped 0.1 s into
        # the input, stays at 0.1 s. With the 2 s lead of ReazonSpeech it would move to 0.
        assert output["tokens"][0]["startUs"] == 100000, output["tokens"][:2]


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
