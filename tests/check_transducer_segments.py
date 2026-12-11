"""How the transducer worker cuts utterances, with fake inference; no model or user data."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import wave

RATE = 16000
FRAMES = 31 * RATE
# The tokens that the fake library returns for each of its two speech segments.
TEXT = "abcd" + "e" * 26


def run(worker, library, directory, *arguments):
    engine = []
    for name in ("model", "decoder", "joiner", "tokens", "vad"):
        engine += [f"--{name}", str(directory / name)]
    engine += ["--library", str(library), "--threads", "1", "--vad-enabled", "1",
               "--vad-threshold", "0.5", "--vad-min-speech", "0.25", "--vad-min-silence", "0.5",
               "--vad-max-speech", "30", "--vad-pad", "0.2"]
    result = subprocess.run([str(worker), *engine, *map(str, arguments)],
                            capture_output=True, text=True, encoding="utf-8", timeout=30)
    assert result.returncode == 0, f"worker failed ({result.returncode}): {result.stderr}"


def continuous(worker, library, directory, audio):
    """Returns the utterances of each speech segment on the continuous VAD path."""
    runs, output = directory / "runs.json", directory / "staged.jsonl"
    runs.write_text(json.dumps([[0, FRAMES]]), encoding="utf-8")
    run(worker, library, directory, "--mon-continuous-vad-v1", 1, "--vad-lookahead", 0,
        "--decode-seconds", 15, "--attempt-id", "test", "--cancel", directory / "cancel",
        "--runs", runs, "--output", output, "--file", audio)
    records = [json.loads(line) for line in output.read_text(encoding="utf-8").splitlines()]
    return [record for record in records if record["type"] == "utterance"]


def windowed(worker, library, directory, audio):
    """Returns the utterances of one window on the path without continuous VAD."""
    output = directory / "result.json"
    run(worker, library, directory, "--mon-first-frame", 0, "--mon-end-frame", FRAMES,
        "--output", output, "--file", audio)
    return json.loads(output.read_text(encoding="utf-8"))["segments"]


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
        segments = windowed(worker, library, directory, audio)
        parts = ["a", "bc", "d" + "e" * 24, "ee"]
        assert [segment["text"] for segment in segments] == parts * 2, segments


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
