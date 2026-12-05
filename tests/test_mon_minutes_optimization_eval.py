import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
import warnings
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
MODULE_PATH = ROOT / "tools" / "mon_minutes_optimization_eval.py"
# A mon-processing test keeps this file identical to the app's instructions.
SNAPSHOT = ROOT / "tests" / "contracts" / "minutes-optimization-prompts.json"
SPEC = importlib.util.spec_from_file_location("mon_minutes_optimization_eval", MODULE_PATH)
evaluation = importlib.util.module_from_spec(SPEC)
assert SPEC.loader
sys.modules[SPEC.name] = evaluation
SPEC.loader.exec_module(evaluation)


def snapshot():
    return json.loads(SNAPSHOT.read_text(encoding="utf-8"))


class SystemPromptTests(unittest.TestCase):
    def test_reads_the_instructions_the_app_snapshot_holds(self):
        expected = snapshot()
        self.assertEqual(expected["promptVersion"], "customPromptsV5")
        for name in ("extract", "merge"):
            with self.subTest(name=name):
                prompt = evaluation.system_prompt(name)
                self.assertEqual(prompt, expected[name])
                self.assertTrue(prompt.startswith("あなたは会議の記録を整理する編集者です。"))
                self.assertTrue(prompt.endswith("JSONを最後まで完結してください。"))
        self.assertNotEqual(expected["extract"], expected["merge"])

    def test_reading_does_not_depend_on_the_platform_text_encoding(self):
        script = ("import sys; sys.path.insert(0, sys.argv[1]); "
                  "import mon_minutes_optimization_eval as e; "
                  "e.system_prompt('extract'); e.system_prompt('merge')")
        result = subprocess.run(
            [sys.executable, "-B", "-X", "warn_default_encoding", "-W", "error::EncodingWarning",
             "-c", script, str(MODULE_PATH.parent)],
            capture_output=True, encoding="utf-8", errors="replace", timeout=60)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_evaluation_run_hands_both_instructions_to_the_pipeline(self):
        class Reached(Exception):
            pass

        # Stop at the first inference: no worker process or model is started.
        with tempfile.TemporaryDirectory() as temporary:
            argv = ["eval", "--worker", __file__, "--model", __file__,
                    "--output", str(Path(temporary) / "report.json")]
            with patch.object(sys, "argv", argv), patch.object(evaluation, "Worker"), \
                    patch.object(evaluation, "pipeline", side_effect=Reached) as pipeline, \
                    redirect_stdout(StringIO()), warnings.catch_warnings(), \
                    self.assertRaises(Reached):
                # The tool leaves its short-lived input hashing handles to the interpreter.
                warnings.simplefilter("ignore", ResourceWarning)
                evaluation.main()
        expected = snapshot()
        self.assertEqual(pipeline.call_args.args[3:5], (expected["extract"], expected["merge"]))


if __name__ == "__main__":
    unittest.main()
