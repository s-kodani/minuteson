import hashlib
import importlib.util
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location('mon_asr_bundle', Path(__file__).resolve().parents[1]/'tools/mon_asr_bundle.py')
bundle = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(bundle)

class AsrBundleTests(unittest.TestCase):
    def test_windows_catalog_uses_packaged_dlls_and_preserves_fixed_model_hashes(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            sherpa_members={'sherpa/sherpa-onnx-c-api.dll':b'signed C API','sherpa/onnxruntime.dll':b'signed ORT'}
            with tarfile.open(root/'runtime.tar','w') as archive:
                for member,data in {**sherpa_members,'nemo/nemo_speech_asr_c.dll':b'other engine'}.items():
                    entry=tarfile.TarInfo(member);entry.size=len(data);archive.addfile(entry,io.BytesIO(data))
            windows_uri='mon-bundled://windows-runtime-v1/runtime.tar'
            sherpa_sources=[dict(relativePath=Path(member).name,url=windows_uri,
                                 archive=dict(format='tar',expectedSize=1,expectedHash='0'*64,memberPath=member))
                            for member in sherpa_members]
            (root/'catalog.json').write_text(json.dumps([dict(recipe=dict(manifest=dict(engine='sherpa-onnx'),sources=sherpa_sources))]))
            archived=(root/'runtime.tar').read_bytes()
            bundle.append_windows_choices(root)
            choices=json.loads((root/'catalog.json').read_text(encoding='utf8'))
            self.assertEqual([choice['id'] for choice in choices[1:]], [
                'windows-reazonspeech-k2-v2-int8-fp32', 'windows-reazonspeech-k2-v2-fp32',
                'windows-sensevoice-small-2024-07-17-int8', 'windows-haas-ja-v15-int8',
            ])
            # Recognition runs in the resident worker, so nothing is added to the archive.
            self.assertEqual((root/'runtime.tar').read_bytes(),archived)
            expected=bundle.digest(root/'runtime.tar')
            for choice in choices[1:]:
                for source in choice['recipe']['sources']:
                    if source['url']==windows_uri:
                        self.assertEqual(source['archive']['expectedHash'],expected)
                        self.assertEqual(source['archive']['expectedSize'],(root/'runtime.tar').stat().st_size)
            for choice in choices[1:]:
                manifest=choice['recipe']['manifest']
                self.assertEqual(manifest['target'],'windows_x86_64')
                self.assertEqual(manifest['backend']['files']['library'],'lib/sherpa-onnx-c-api.dll')
                self.assertEqual([f for f in manifest['files'] if f['role']=='executable'],[])
                files=[(file,source) for file,source in zip(manifest['files'],choice['recipe']['sources'],strict=True)
                       if file['role']=='runtime_library']
                self.assertCountEqual([source['archive']['memberPath'] for _,source in files],sherpa_members)
                for file,source in files:
                    member=source['archive']['memberPath']
                    self.assertEqual(file['relativePath'], f'lib/{Path(member).name}')
                    self.assertEqual(file['relativePath'],source['relativePath'])
                    self.assertEqual(file['expectedSize'],len(sherpa_members[member]))
                    self.assertEqual(file['expectedHash'],hashlib.sha256(sherpa_members[member]).hexdigest())
                if 'sensevoice' in choice['id']:
                    self.assertEqual(manifest['backend']['id'], 'sherpa-onnx-sense-voice')
                    self.assertEqual(manifest['modelVersion'], '2365baeacb507f821a0c8120fcee3d484dba7a07')
                    self.assertEqual(sorted(manifest['backend']['files']), ['library', 'tokens'])
                    self.assertEqual(choice['label'], 'SenseVoice Small')
                    self.assertEqual(choice['description'], '多言語（日本語・英語・中国語・韓国語・広東語）・CPU動作。INT8。')
                elif 'haas' in choice['id']:
                    self.assertEqual(manifest['backend']['id'], 'sherpa-onnx-nemo-transducer')
                    self.assertEqual(manifest['modelVersion'], '47249ad0723ee1c8863f5c992325f7e83c69c6d0')
                    self.assertEqual(sorted(manifest['backend']['files']), ['decoder', 'joiner', 'library', 'tokens'])
                    self.assertEqual(choice['label'], 'Haas-ja-v1.5')
                else:
                    self.assertEqual(manifest['backend']['id'], 'sherpa-onnx-transducer')
                    self.assertEqual(manifest['modelVersion'], '291488c8151be24d7da4bf7af26e533fad96e407')
            first = (root/'catalog.json').read_bytes()
            bundle.append_windows_choices(root)
            self.assertEqual((root/'catalog.json').read_bytes(), first)
            self.assertEqual((root/'runtime.tar').read_bytes(), archived)

    def test_windows_catalog_requires_the_sherpa_library(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            with tarfile.open(root/'runtime.tar','w') as archive:
                entry=tarfile.TarInfo('sherpa/onnxruntime.dll');entry.size=1;archive.addfile(entry,io.BytesIO(b'x'))
            (root/'catalog.json').write_text('[]')
            with self.assertRaisesRegex(ValueError,'C API missing'):
                bundle.append_windows_choices(root)
            self.assertEqual((root/'catalog.json').read_text(),'[]')

if __name__ == '__main__':
    unittest.main()
