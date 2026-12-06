"""全体入力モードのC++側プロトコルと、任意の実モデルを検証する。"""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid
import wave


WORKER = str(Path(sys.argv[1]).resolve())
ATTEMPT = str(uuid.uuid4())


def message(op, **fields):
    return dict(protocol=1, attemptId=ATTEMPT, op=op, **fields)


def send(child, event):
    child.stdin.write(json.dumps(event).encode() + b"\n")
    child.stdin.flush()


def receive(child):
    reply = json.loads(child.stdout.readline())
    assert reply["protocol"] == 1 and reply["attemptId"] == ATTEMPT, reply
    return reply


def run(work, exchange):
    with (work / "log").open("wb") as log:
        with subprocess.Popen(
            [WORKER, "--mon-whisper-whole-v1"], stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=log, cwd=work
        ) as child:
            try:
                status = exchange(child)
                child.stdin.close()
                assert child.wait(timeout=5) == status, (work / "log").read_text()
                assert child.stdout.read() == b""
            finally:
                if child.poll() is None:
                    child.kill()


def ready(child):
    send(child, message("init", mode="whisperWholeInput"))
    assert receive(child) == message(
        "ready", capability="whisper_whole_input_v1", resultSchemaVersion=1
    )


def infer(model, audio, frames, backend="cpu", **override):
    fields = dict(
        inputPath=str(audio), inputFrames=frames, modelPath=str(model),
        expectedBackend=backend, threads=4, vad=None, maxOutputBytes=1024 * 1024
    )
    return message("infer", **(fields | override))


def invalid(work):
    request = infer(work / "model", work / "audio", 16000)
    invalid_lines = [
        json.dumps(request | {"protocol": 2}).encode(),
        json.dumps(request | {"attemptId": str(uuid.uuid4())}).encode(),
        json.dumps(request | {"inputFrames": 115200001}).encode(),
        json.dumps(request | {"inputFrames": True}).encode(),
        json.dumps(request | {"maxOutputBytes": 16777217}).encode(),
        json.dumps(request | {"prompt": "確認用の語"}).encode(),
        json.dumps(request | {"offset": 1}).encode(),
        json.dumps(request | {"inputPath": "relative.wav"}).encode(),
        json.dumps(request | {"vad": {}}).encode(),
        json.dumps(request).encode().replace(b"{", b'{"protocol": 1,', 1),
        json.dumps(request).encode().replace(b'"infer"', b'"\xff"'),
        b"x" * (64 * 1024 + 1),
    ]
    for line in invalid_lines:
        def exchange(child, *, line=line):
            ready(child)
            child.stdin.write(line + b"\n")
            child.stdin.flush()
            assert receive(child) == message("failed", code="invalidProtocol")
            return 2

        run(work, exchange)

    def truncated(child):
        ready(child)
        child.stdin.write(b'{"op":"infer"')
        child.stdin.close()
        assert receive(child) == message("failed", code="invalidProtocol")
        return 2

    run(work, truncated)

    def cancel_before_infer(child):
        ready(child)
        send(child, message("cancel"))
        assert receive(child) == message("cancelled")
        return 0

    run(work, cancel_before_infer)


def real_audio(work, model, audio, expect_speech, backend, **params):
    with wave.open(str(audio), "rb") as raw:
        frames = raw.getnframes()

    def exchange(child):
        ready(child)
        send(child, infer(model, audio, frames, backend, **params))
        events = []
        while (event := receive(child))["op"] not in {"finished", "cancelled", "failed"}:
            events.append(event)
        assert event["op"] == "finished", (event, events)
        assert events[1] == message("backendReady", backend=backend)
        assert message("progress", phase="readingAudio", readFrames=frames) in events
        result = (work / "result.json").read_bytes()
        assert event["outputBytes"] == len(result)
        assert event["consumedInputFrames"] == frames
        payload = json.loads(result)
        assert payload["attemptId"] == ATTEMPT and payload["backend"] == backend
        assert bool(payload["segments"]) == expect_speech, payload
        return 0

    run(work, exchange)
    return json.loads((work / "result.json").read_bytes())["segments"]


def real(work, model, audio, backend):
    speech = work / "speech"
    speech.mkdir()
    segments = real_audio(speech, model, audio, True, backend)
    print(f"{backend}: 合成音声で {len(segments)} 区間", flush=True)
    if backend in {"metal", "vulkan"}:
        opposite = "vulkan" if backend == "metal" else "metal"
        unavailable = work / "wrong-gpu"
        unavailable.mkdir()
        with wave.open(str(audio), "rb") as wav:
            frames = wav.getnframes()

        def reject_other_backend(child):
            ready(child)
            send(child, infer(model, audio, frames, opposite))
            assert receive(child) == message("progress", phase="loadingModel")
            assert receive(child) == message("failed", code="backendUnavailable")
            assert not (unavailable / "result.json").exists()
            return 2

        run(unavailable, reject_other_backend)
    cli = os.getenv("MON_WHISPER_WHOLE_CLI")
    if cli:
        args = [cli, "--model", str(model), "--file", str(audio), "--language", "ja",
                "--max-context", "0", "--threads", "4", "--beam-size", "5",
                "--output-json", "--output-file", str(speech / "cli")]
        if backend == "cpu":
            args.append("--no-gpu")
        subprocess.run(args, check=True, capture_output=True, timeout=60)
        native = json.loads((speech / "cli.json").read_bytes())["transcription"]
        assert segments == [
            dict(startUs=item["offsets"]["from"] * 1000, endUs=item["offsets"]["to"] * 1000,
                 text=item["text"])
            for item in native
        ], (segments, native)
        print("固定版CLIと本文・時刻が一致", flush=True)
    silent = work / "silent"
    silent.mkdir()
    wav = silent / "silent.wav"
    with wave.open(str(wav), "wb") as raw:
        raw.setparams((1, 2, 16000, 0, "NONE", "not compressed"))
        raw.writeframes(b"\0" * 32000)
    vad = os.getenv("MON_WHISPER_WHOLE_VAD")
    if vad:
        options = dict(
            modelPath=str(Path(vad).resolve()), thresholdMilli=600, minSpeechDurationMs=300,
            minSilenceDurationMs=100, maxSpeechDurationS=30, speechPadMs=30, samplesOverlapMs=100,
        )
        real_audio(silent, model, wav, False, backend, vad=options)
        long = work / "long"
        long.mkdir()
        wav = long / "long.wav"
        with wave.open(str(audio), "rb") as speech, wave.open(str(wav), "wb") as whole:
            whole.setparams(speech.getparams())
            whole.writeframes(b"\0" * (2 * 16000 * 125))
            whole.writeframes(speech.readframes(speech.getnframes()))
        segments = real_audio(long, model, wav, True, backend, vad=options)
        assert all(item["startUs"] > 124_000_000 for item in segments), segments
        print("VADの全無音と124秒を超える元音声時刻を確認", flush=True)
    decode_audio = work / "decode.wav"
    with wave.open(str(audio), "rb") as speech, wave.open(str(decode_audio), "wb") as whole:
        whole.setparams(speech.getparams())
        whole.writeframes(speech.readframes(speech.getnframes()) * 8)
    for phase, source in [("loadingModel", audio), ("decoding", decode_audio)]:
        stopped = work / phase
        stopped.mkdir()
        with wave.open(str(source), "rb") as raw:
            frames = raw.getnframes()

        def cancel(child, *, source=source, frames=frames, phase=phase, stopped=stopped):
            ready(child)
            send(child, infer(model, source, frames, backend))
            while True:
                event = receive(child)
                assert event["op"] not in {"finished", "cancelled", "failed"}, event
                if event.get("phase") == phase:
                    break
            send(child, message("cancel"))
            while (event := receive(child))["op"] in {"progress", "backendReady"}:
                pass
            assert event == message("cancelled"), event
            assert not (stopped / "result.json").exists()
            return 0

        run(stopped, cancel)
    print("モデル読込中と認識中の取消を確認", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temporary:
        work = Path(temporary).resolve()
        invalid(work)
        model = os.getenv("MON_WHISPER_WHOLE_MODEL")
        audio = os.getenv("MON_WHISPER_WHOLE_AUDIO")
        assert bool(model) == bool(audio), "モデルと合成WAVは組で指定する"
        if model:
            real(work, Path(model).resolve(), Path(audio).resolve(),
                 os.getenv("MON_WHISPER_WHOLE_BACKEND", "cpu"))
