import copy
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import mon_model_catalog as catalog
import mon_windows_runtime as windows_runtime

NEMO_ID = 'nemo-speech-031-nemotron3-diar-q8-titanet-small'
SENSEVOICE_ID = 'sensevoice-small-2024-07-17-int8'
HAAS_ID = 'haas-ja-v15-int8'
GEMMA_E2B_ID = 'llama-b11960-gemma4-e2b-it-q4km'


def canonical_hash(value):
    return hashlib.sha256(json.dumps(value, ensure_ascii=False, sort_keys=True,
                                     separators=(',', ':')).encode()).hexdigest()


class ModelCatalogTests(unittest.TestCase):
    def test_windows_packages_preserve_model_descriptions_and_carry_libraries_for_diarization_only(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            package = root / 'package'
            (package / 'sherpa').mkdir(parents=True)
            (package / 'nemo').mkdir()
            (package / 'nemo/nemo_speech_asr_c.dll').write_bytes(b'nemo')
            for name in windows_runtime.NEMO_SHERPA_DLLS:
                (package / 'sherpa' / name).write_bytes(name.encode())
            redist = root / 'Microsoft Visual Studio/2022/BuildTools/VC/Redist/MSVC/14.0/x64/Microsoft.VC143.CRT'
            redist.mkdir(parents=True)
            for name in ('vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll'):
                (redist / name).write_bytes(name.encode())
            with patch.object(windows_runtime, 'PACKAGE', package), patch.object(windows_runtime, 'sign'), \
                    patch.object(windows_runtime, 'write_native_notices'), \
                    patch.object(windows_runtime, 'visual_cpp_redistributable', return_value=redist):
                windows_runtime.catalog()
            choices = json.loads((package / 'catalog.json').read_text(encoding='utf8'))
            titanet_id = 'sherpa-1138-pyannote3-int8-titanet-small'
            mac_titanet = next(c for c in catalog.compile_target('macos_aarch64') if c['id'] == titanet_id)
            windows_titanet = next(c for c in choices if c['id'] == 'windows-' + titanet_id)
            self.assertEqual(windows_titanet['description'], mac_titanet['description'])
            llms = [c for c in choices if c['recipe']['manifest']['engine'] == 'llama.cpp']
            self.assertEqual(len(llms), 6)
            for choice in llms:
                manifest = choice['recipe']['manifest']
                self.assertEqual(manifest['engineVersion'], 'b12658')
                self.assertFalse({f['role'] for f in manifest['files']} & {'executable', 'runtime_library'})
                self.assertFalse(any(s['url'] == windows_runtime.URI for s in choice['recipe']['sources']))
                self.assertTrue(choice['id'].startswith('windows-llama-'))

    def test_generated_macos_recipes_bind_the_reviewed_runtime_and_preserve_asr(self):
        expected = {
            'macos.json': ('base', 'ccd4bae2779c8dc8c6aff414d83c468634d7095fd83f3b4942370c300ab5d019'),
            'asr-transducer.json': ('asr', 'c3a4c3a5dca2dfc047d172ce03cc637a09806e8908c6dfc754f388fc6e4a7d7f'),
        }
        for name, (group, golden) in expected.items():
            generated = catalog.compile_target('macos_aarch64', group)
            self.assertEqual(generated, json.loads((catalog.CATALOG / name).read_text(encoding='utf8')))
            # Adding a choice leaves every earlier recipe exactly as it was.
            self.assertEqual(canonical_hash([c for c in generated if c['id'] not in (NEMO_ID, SENSEVOICE_ID, HAAS_ID, GEMMA_E2B_ID)]), golden)

    def test_optional_titanet_binds_both_platforms_without_changing_existing_recipes(self):
        identity = 'sherpa-1138-pyannote3-int8-titanet-small'
        mac = catalog.compile_target('macos_aarch64')
        self.assertEqual(canonical_hash([c for c in mac if c['id'] not in (identity, NEMO_ID, GEMMA_E2B_ID)]),
                         'e80cf556cc407059508a69e34872a61d042958aee1ec10be39544539cbe3350f')
        for target, prefix in [('macos_aarch64', ''), ('windows_x86_64', 'windows-')]:
            choice = next(c for c in catalog.compile_target(target) if c['id'] == prefix + identity)
            files = choice['recipe']['manifest']['files']
            embedding = next(f for f in files if f['role'] == 'speaker_embedding')
            self.assertEqual(embedding['expectedSize'], 40257283)
            self.assertEqual(embedding['expectedHash'],
                             'ad4a1802485d8b34c722d2a9d04249662f2ece5d28a7a039063ca22f515a789e')
            source = next(s for s in choice['recipe']['sources'] if s['relativePath'] == embedding['relativePath'])
            self.assertEqual(source['url'], 'https://github.com/k2-fsa/sherpa-onnx/releases/download/'
                             'speaker-recongition-models/nemo_en_titanet_small.onnx')
            self.assertEqual(choice['recipe']['manifest']['target'], target)
            self.assertTrue(any(f['relativePath'] == 'notices/NeMo-Apache-2.0.txt' for f in files))
            self.assertFalse(any('3DSpeaker' in f['relativePath'] for f in files))

    def test_windows_model_templates_match_previous_recipe_transform_without_mac_source(self):
        baseline = json.loads((catalog.CATALOG / 'macos.json').read_text(encoding='utf8'))
        expected = []
        for original in baseline:
            choice = copy.deepcopy(original)
            choice['id'] = 'windows-' + choice['id']
            engine = choice['recipe']['manifest']['engine']
            nemo = original['id'] == NEMO_ID
            if not nemo:
                choice['label'] += '（Windows CPU）' if engine == 'sherpa-onnx' else '（Windows CPU／Vulkan）'
            manifest = choice['recipe']['manifest']
            manifest['target'] = 'windows_x86_64'
            # The engine's own notices come with its libraries on each platform.
            pairs = [(f, s) for f, s in zip(manifest['files'], choice['recipe']['sources'])
                     if f['role'] not in ('executable', 'runtime_library')
                     and not (nemo and f['relativePath'].startswith('notices/nemo-speech-'))]
            manifest['files'] = [f for f, _ in pairs]
            choice['recipe']['sources'] = [s for _, s in pairs]
            expected.append(choice)
        self.assertEqual(catalog.compile_target('windows_x86_64'), expected)

    def test_nemotron_uses_the_pinned_model_and_the_titanet_embedding_on_both_platforms(self):
        for target, prefix in [('macos_aarch64', ''), ('windows_x86_64', 'windows-')]:
            choice = next(c for c in catalog.compile_target(target) if c['id'] == prefix + NEMO_ID)
            manifest = choice['recipe']['manifest']
            self.assertEqual(choice['label'], 'Nemotron 3 Diarization + TitaNet small')
            self.assertEqual(manifest['engine'], 'sherpa-onnx')
            self.assertEqual(manifest['backend'], {'id': 'nemo-speech-diarization', 'files': {}})
            files = {f['relativePath']: f for f in manifest['files']}
            sources = {s['relativePath']: s for s in choice['recipe']['sources']}
            model = files['models/diarization.gguf']
            self.assertEqual((model['role'], model['expectedSize'], model['expectedHash']),
                             ('segmentation', 107012128,
                              '08456d9e22cd9a323c0364d98375f3746d6e68507ebb705cd46438c534c7a3a1'))
            self.assertIn('/resolve/f667ed73aee57d40cc39428eb768b4fd87a0a29e/',
                          sources['models/diarization.gguf']['url'])
            self.assertEqual(files['models/embedding.onnx']['expectedHash'],
                             'ad4a1802485d8b34c722d2a9d04249662f2ece5d28a7a039063ca22f515a789e')
            for notice in ['Nemotron-OpenMDW-1.1.txt', 'Nemotron-model-card.md']:
                self.assertIn('notices/' + notice, files)
        mac = next(c for c in catalog.compile_target('macos_aarch64') if c['id'] == NEMO_ID)
        files = mac['recipe']['manifest']['files']
        self.assertEqual([f['relativePath'] for f in files if f['role'] == 'executable'],
                         ['lib/libnemo_speech_asr_c.2.dylib'])
        self.assertLessEqual(sum(f['role'] == 'runtime_library' for f in files), 16)
        self.assertFalse(any('tts' in f['relativePath'] or 'nmt' in f['relativePath'] for f in files))

    def test_eres2net_update_preserves_old_voice_names_and_license_identities(self):
        current = 'f1ee61be04000b50392a63442e5dd9feaea7e81dddd494d3647cf1c3d88a1498'
        previous = '1a331345f04805badbb495c775a6ddffcdd1a732567d5ec8b3d5749e3c7a5e4b'
        definitions = [d for d in catalog.definitions()
                       if d.get('speakerEmbeddingName') == '3D-Speaker ERes2Net base']
        self.assertEqual(len(definitions), 2)
        self.assertIn(previous, [h for d in definitions
                                for h in d.get('previousSpeakerEmbeddingHashes', [])])
        policy = json.loads((catalog.CATALOG / 'model-license-policy.json').read_text(encoding='utf8'))
        for target in ['macos_aarch64', 'windows_x86_64']:
            choices = [c for c in catalog.compile_target(target)
                       if 'ERes2Net base' in c['recipe']['manifest']['modelName']]
            self.assertEqual(len(choices), 2)
            for choice in choices:
                manifest = choice['recipe']['manifest']
                embedding = next(f for f in manifest['files'] if f['role'] == 'speaker_embedding')
                self.assertEqual((embedding['expectedSize'], embedding['expectedHash']),
                                 (39593762, current))
                self.assertIn('20261119', manifest['modelVersion'])
                segmentation = next(f for f in manifest['files'] if f['role'] == 'segmentation')
                for size, digest in [(39593761, previous), (39593762, current)]:
                    identity = sorted([('speaker_embedding', size, digest),
                                       ('segmentation', segmentation['expectedSize'],
                                        segmentation['expectedHash'])])
                    self.assertTrue(any(sorted((f['role'], f['size'], f['sha256'])
                                               for f in p['modelFiles']) == identity
                                        for p in policy['models']))

    def test_asr_windows_templates_preserve_neutral_weights_and_explicit_backend_binding(self):
        mac = catalog.compile_target('macos_aarch64', 'asr')
        windows = catalog.compile_target('windows_x86_64', 'asr')
        for source, target in zip(mac, windows):
            self.assertEqual(target['id'], 'windows-' + source['id'])
            manifest = target['recipe']['manifest']
            self.assertEqual(manifest['backend']['files']['library'], 'lib/sherpa-onnx-c-api.dll')
            self.assertEqual(manifest['files'], [f for f in source['recipe']['manifest']['files']
                                               if f['role'] != 'runtime_library'])

    def test_platform_only_model_does_not_need_a_macos_definition(self):
        definitions = catalog.definitions()
        addition = copy.deepcopy(next(d for d in definitions if d['id'] == 'llama-b11533-qwen3-4b-q4km'))
        addition['id'] = 'windows-only-llm'
        addition['targets'] = ['windows_x86_64']
        with patch.object(catalog, 'definitions', return_value=definitions + [addition]):
            self.assertIn('windows-windows-only-llm', [c['id'] for c in catalog.compile_target('windows_x86_64')])
            self.assertNotIn('windows-only-llm', [c['id'] for c in catalog.compile_target('macos_aarch64')])

    def test_duplicate_definitions_and_unknown_target_fail(self):
        definitions = catalog.definitions()
        with patch.object(catalog, 'definitions', return_value=definitions + [definitions[0]]):
            with self.assertRaisesRegex(ValueError, 'duplicate'):
                catalog.compile_target('macos_aarch64')
        with self.assertRaisesRegex(ValueError, 'unsupported'):
            catalog.compile_target('unknown')

    def test_sensevoice_credit_terms_are_met_by_the_app_and_show_no_conditions_to_the_user(self):
        # Attribution and the model name are kept by the credits, so no condition is shown, as for the other models.
        policy = json.loads((catalog.CATALOG / 'model-license-policy.json').read_text(encoding='utf8'))
        model = next(m for m in policy['models'] if m['id'] == SENSEVOICE_ID)
        self.assertEqual(model['restrictions'], [])
        self.assertIn('FunASR Model Open Source License Agreement v1.1', model['summary'])
        for text in ('使用・複製・改変・共有は自由', '出典と作者の表示', 'モデル名の保持'):
            self.assertNotIn(text, model['summary'])
        self.assertEqual({n['name'] for n in model['requiredNotices']} & {'FunASR-MODEL_LICENSE.txt', 'sensevoice-model-card.md'},
                         {'FunASR-MODEL_LICENSE.txt', 'sensevoice-model-card.md'})


if __name__ == '__main__':
    unittest.main()
