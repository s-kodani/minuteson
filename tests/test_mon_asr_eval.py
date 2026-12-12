"""The scoring, normalization and test-set code of tools/mon_asr_eval.py, with synthetic data only."""
import array
import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).resolve().parents[1] / "tools" / "mon_asr_eval.py"
SPEC = importlib.util.spec_from_file_location("mon_asr_eval", MODULE_PATH)
asr_eval = importlib.util.module_from_spec(SPEC)
assert SPEC.loader
sys.modules[SPEC.name] = asr_eval
SPEC.loader.exec_module(asr_eval)


class NormalizationTests(unittest.TestCase):
    def test_japanese_drops_punctuation_symbols_and_spaces(self):
        self.assertEqual(asr_eval.normalize_ja("ＡＩ、会議 です。（注）"), "ai会議です注")

    def test_kanji_numerals_become_digits_only_when_asked(self):
        self.assertEqual(asr_eval.normalize_ja("二つ目は百二十三円"), "二つ目は百二十三円")
        self.assertEqual(asr_eval.normalize_ja("二つ目は百二十三円", numerals=True), "2つ目は123円")
        self.assertEqual(asr_eval.normalize_ja("二〇二四年と一万二千", numerals=True), "2024年と12000")

    def test_english_basic_drops_fillers_punctuation_and_case(self):
        self.assertEqual(asr_eval.normalize_en_basic("Um, YEAH — it's well-known, uh."), ["yeah", "it's", "well", "known"])


class AlignmentTests(unittest.TestCase):
    def test_counts_substitution_deletion_and_insertion(self):
        result = asr_eval.align(["a", "b", "c", "d"], ["a", "x", "c", "d", "e"])
        self.assertEqual((result["sub"], result["del"], result["ins"], result["errors"]), (1, 0, 1, 2))
        result = asr_eval.align("abcd", "abd")
        self.assertEqual((result["sub"], result["del"], result["ins"]), (0, 1, 0))


class SpanScoringTests(unittest.TestCase):
    reference = {"spans": [{"first": 0, "end": 100, "text": "今日は晴れです。"},
                           {"first": 200, "end": 300, "text": "明日は雨です"}]}

    def test_each_utterance_goes_to_the_span_it_overlaps_most(self):
        hypotheses = [{"first": 10, "end": 90, "text": "今日は晴れです"}, {"first": 190, "end": 310, "text": "明日は晴れです"}]
        result = asr_eval.score_spans(self.reference, hypotheses, "ja", False, "basic")
        self.assertEqual((result["sub"], result["del"], result["ins"]), (1, 0, 1))
        self.assertAlmostEqual(result["rate"], 200 / 13)

    def test_text_outside_every_span_counts_as_insertion(self):
        hypotheses = [{"first": 10, "end": 90, "text": "今日は晴れです"}, {"first": 120, "end": 150, "text": "ええと"},
                      {"first": 200, "end": 300, "text": "明日は雨です"}]
        result = asr_eval.score_spans(self.reference, hypotheses, "ja", False, "basic")
        self.assertEqual(result["stray_utterances"], 1)
        self.assertEqual(result["ins"], 3)

    def test_missing_speech_is_a_deletion_and_an_empty_reference_is_reported(self):
        result = asr_eval.score_spans(self.reference, [{"first": 0, "end": 100, "text": "今日は晴れです"}], "ja", False, "basic")
        self.assertEqual(result["del"], 6)
        self.assertEqual(result["empty_references"], 1)

    def test_numerals_variant_equates_kanji_and_digits(self):
        reference = {"spans": [{"first": 0, "end": 100, "text": "2つ"}, {"first": 200, "end": 300, "text": "二つ"}]}
        plain = asr_eval.score_spans(reference, [{"first": 0, "end": 100, "text": "二つ"}], "ja", False, "basic")
        unified = asr_eval.score_spans(reference, [{"first": 0, "end": 100, "text": "二つ"}], "ja", True, "basic")
        self.assertGreater(plain["rate"], unified["rate"])


class WholeTextScoringTests(unittest.TestCase):
    def test_a_merged_utterance_costs_nothing_in_whole_text_but_counts_in_spans(self):
        reference = {"spans": [{"first": 0, "end": 100, "text": "good morning everyone"},
                               {"first": 200, "end": 300, "text": "let us begin"}]}
        merged = [{"first": 0, "end": 300, "text": "Good morning everyone, let us begin."}]
        self.assertEqual(asr_eval.score_whole_text(reference, merged, "en", "basic")["rate"], 0)
        self.assertGreater(asr_eval.score_spans(reference, merged, "en", False, "basic")["rate"], 0)
        self.assertEqual(asr_eval.score(reference, merged, "en", "basic")["whole_text"]["rate"], 0)

    def test_whole_text_orders_utterances_by_time_and_counts_errors(self):
        reference = {"spans": [{"first": 0, "end": 100, "text": "one two"}, {"first": 200, "end": 300, "text": "three four"}]}
        late_first = [{"first": 200, "end": 300, "text": "three four"}, {"first": 0, "end": 100, "text": "one too"}]
        result = asr_eval.score_whole_text(reference, late_first, "en", "basic")
        self.assertEqual((result["sub"], result["del"], result["ins"]), (1, 0, 0))
        self.assertAlmostEqual(result["rate"], 25.0)


class MeetingScoringTests(unittest.TestCase):
    def test_boundary_errors_and_repeated_boundaries(self):
        reference = {"mode": "meeting", "spans": [{"text": "one two three four five six seven eight"}]}
        hypotheses = [{"first": 0, "end": 10, "text": "one two three four"},
                      {"first": 10, "end": 20, "text": "three four five six seven eight"}]
        result = asr_eval.score_meeting(reference, hypotheses, "basic")
        self.assertEqual(result["ins"], 2)
        self.assertEqual(result["boundary_insertions"], 2)
        self.assertEqual(result["repeated_boundaries"], 0)
        again = asr_eval.score_meeting(reference, [{"first": 0, "end": 5, "text": "one two three four"},
                                                   {"first": 5, "end": 9, "text": "two three four five six seven eight"}], "basic")
        self.assertEqual(again["repeated_boundaries"], 1)


class HypothesisTests(unittest.TestCase):
    def test_staged_records_and_whisper_json(self):
        records = [{"type": "progress"}, {"type": "utterance", "first": 5, "end": 9, "segments": [{"text": " a "}, {"text": "b"}]}]
        self.assertEqual(asr_eval.hypothesis_utterances(records), [{"first": 5, "end": 9, "text": "a b"}])
        document = {"transcription": [{"offsets": {"from": 1000, "to": 2500}, "text": " hello"}]}
        self.assertEqual(asr_eval.whisper_json_utterances(document), [{"first": 16000, "end": 40000, "text": "hello"}])


class WavTests(unittest.TestCase):
    def test_float32_and_pcm16_are_read_as_int16(self):
        import struct
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "float.wav"
            data = struct.pack("<2f", 0.5, -1.0)
            header = b"fmt " + struct.pack("<IHHIIHH", 16, 3, 1, 16000, 64000, 4, 32)
            path.write_bytes(b"RIFF" + struct.pack("<I", 4 + len(header) + 8 + len(data)) + b"WAVE" + header
                             + b"data" + struct.pack("<I", len(data)) + data)
            self.assertEqual(list(asr_eval.read_wav(path)), [16384, -32767])
            out = Path(directory) / "pcm.wav"
            asr_eval.write_wav(out, array.array("h", [1, -2, 3]))
            self.assertEqual(list(asr_eval.read_wav(out)), [1, -2, 3])

    def test_a_wav_of_another_rate_is_rejected(self):
        import wave
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "x.wav"
            with wave.open(str(path), "wb") as target:
                target.setnchannels(1)
                target.setsampwidth(2)
                target.setframerate(8000)
                target.writeframes(bytes(4))
            with self.assertRaises(ValueError):
                asr_eval.read_wav(path)


class BuildTests(unittest.TestCase):
    def test_utterances_are_joined_with_silence_and_spans_point_at_them(self):
        import argparse
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            audio = root / "data" / "fleurs-en" / "audio"
            audio.mkdir(parents=True)
            rows = []
            for index in range(3):
                asr_eval.write_wav(audio / f"{index}.wav", array.array("h", [1000 + index] * 16000))
                rows.append(f"1\t{index}.wav\tsentence {index}\tnormalized\tp\t16000\tF")
            (root / "data" / "fleurs-en" / "test.tsv").write_text("\n".join(rows), encoding="utf8")
            args = argparse.Namespace(dataset="fleurs-en", data_dir=str(root / "data"), out=str(root / "set"), count=2,
                                      seconds=None, seed=1, min_rms_db=-40.0, meeting=None)
            asr_eval.command_build_utterances(args)
            meta = json.loads((root / "set.json").read_text(encoding="utf8"))
            samples = asr_eval.read_wav(root / "set.wav")
            self.assertEqual(len(samples), meta["frames"])
            self.assertEqual(len(meta["spans"]), 2)
            for span in meta["spans"]:
                self.assertEqual(span["end"] - span["first"], 16000)
                self.assertGreater(samples[span["first"]], 0)
            self.assertEqual(samples[0], 0)


if __name__ == "__main__":
    unittest.main()
