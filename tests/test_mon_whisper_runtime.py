import importlib.util
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

if sys.platform == "win32":
    raise unittest.SkipTest("The macOS worker build helpers require POSIX file locks and permissions")

SPEC = importlib.util.spec_from_file_location("mon_whisper_runtime", Path(__file__).resolve().parents[1] / "tools/mon_whisper_runtime.py")
runtime = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(runtime)


class RuntimeTests(unittest.TestCase):
    def test_source_definition_matches_the_builder(self):
        definition = json.loads((runtime.REPOSITORY / "app/model-catalog/whisper-runtime-build.json").read_text())
        self.assertEqual(definition, {
            "engine": "whisper.cpp", "engineVersion": runtime.VERSION,
            "sourceCommit": runtime.COMMIT, "sourceUrl": runtime.SOURCE_URL,
            "sourceBytes": runtime.SOURCE_BYTES, "sourceSha256": runtime.SOURCE_SHA,
        })

    def test_options_are_fixed_static_metal_embedded_portable_and_no_dependency_fetch(self):
        for option in ["-DBUILD_SHARED_LIBS=OFF", "-DGGML_NATIVE=OFF", "-DGGML_CPU_ARM_ARCH=armv8-a",
                       "-DGGML_METAL=ON", "-DGGML_METAL_EMBED_LIBRARY=ON", "-DGGML_OPENMP=OFF", "-DGGML_CPU_KLEIDIAI=OFF",
                       "-DCMAKE_OSX_DEPLOYMENT_TARGET=15.0", "-DCMAKE_OSX_ARCHITECTURES=arm64",
                       "-DFETCHCONTENT_FULLY_DISCONNECTED=ON"]:
            self.assertIn(option, runtime.OPTIONS)

    def test_build_environment_does_not_carry_caller_flags_or_signing_secrets(self):
        with patch.dict(runtime.os.environ, {"CFLAGS": "unwanted", "APPLE_PASSWORD": "private", "DYLD_INSERT_LIBRARIES": "bad"}):
            environment = runtime.environment(Path("/private/tmp/cmake/bin/cmake"))
        self.assertEqual(set(environment), {"PATH", "LC_ALL"})
        self.assertTrue(environment["PATH"].startswith("/private/tmp/cmake/bin:"))


if __name__ == "__main__":
    unittest.main()
