import io
import hashlib
import json
import os
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import mon_windows_workers as workers


VARIANTS = ('x64', 'sse42', 'sandybridge', 'haswell', 'skylakex', 'cannonlake', 'cascadelake', 'icelake', 'alderlake')
VC_RUNTIME = ('msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll')
LIBRARIES = {
    engine: {*own, 'ggml.dll', 'ggml-base.dll', *(f'ggml-cpu-{v}.dll' for v in VARIANTS), *VC_RUNTIME}
    for engine, own in (('whisper', ('whisper.dll',)), ('llama', ('llama.dll', 'llama-common.dll')))
}


def packaged_workers(package, vulkan=True):
    """Each ggml engine has a folder of DLLs that its CPU and Vulkan workers share;
    the others are single files."""
    for name in ('mon-sherpa-worker', 'mon-transducer-worker'):
        (package / (name + '.exe')).write_bytes(name.encode('ascii'))
    for engine, libraries in LIBRARIES.items():
        folder = package / engine
        folder.mkdir()
        (folder / f'mon-{engine}-worker.exe').write_bytes(engine.encode('ascii'))
        for name in libraries:
            (folder / name).write_bytes(f'{engine} {name}'.encode('ascii'))
        if vulkan:
            (folder / f'mon-{engine}-vulkan-worker.exe').write_bytes(f'{engine} vulkan'.encode('ascii'))
            (folder / 'ggml-vulkan.dll').write_bytes(f'{engine} ggml-vulkan.dll'.encode('ascii'))


def library_entry(path):
    data = path.read_bytes()
    return {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()}


class WorkerExtractionTests(unittest.TestCase):
    def test_index_records_every_library_with_its_bytes_and_the_vulkan_backend_apart(self):
        with tempfile.TemporaryDirectory() as temporary:
            package = Path(temporary)
            packaged_workers(package)
            index = {item['engine']: item for item in workers.worker_index(package, True)}
            for engine, names in LIBRARIES.items():
                self.assertEqual(set(index[engine]['libraries']), names)
                for name, library in index[engine]['libraries'].items():
                    self.assertEqual(library, library_entry(package / engine / name))
                # MON adds these to the CPU worker's libraries for the Vulkan worker.
                self.assertEqual(index[engine]['gpu']['libraries'],
                                 {'ggml-vulkan.dll': library_entry(package / engine / 'ggml-vulkan.dll')})
            self.assertNotIn('libraries', index['sherpa'])
            self.assertNotIn('libraries', index['asr-transducer'])

    def test_index_refuses_a_missing_or_unlisted_library(self):
        for change in ('missing', 'unlisted'):
            with self.subTest(change), tempfile.TemporaryDirectory() as temporary:
                package = Path(temporary)
                packaged_workers(package, vulkan=False)
                if change == 'missing':
                    # The backend that processors without AVX fall back to.
                    (package / 'llama/ggml-cpu-x64.dll').unlink()
                else:
                    (package / 'whisper/ggml-cpu-other.dll').write_bytes(b'not part of the build')
                with self.assertRaisesRegex(ValueError, 'ggml-cpu-'):
                    workers.worker_index(package, False)

    def test_index_refuses_a_vulkan_worker_without_its_backend_or_its_own_bytes(self):
        for change, message in (('backend', 'ggml-vulkan'), ('executable', 'same bytes')):
            with self.subTest(change), tempfile.TemporaryDirectory() as temporary:
                package = Path(temporary)
                packaged_workers(package)
                if change == 'backend':
                    (package / 'llama/ggml-vulkan.dll').unlink()
                else:
                    # MON tells the running CPU and Vulkan workers apart by their hashes.
                    (package / 'llama/mon-llama-vulkan-worker.exe').write_bytes(b'llama')
                with self.assertRaisesRegex(ValueError, message):
                    workers.worker_index(package, True)

    def test_the_vulkan_build_differs_from_the_cpu_build_only_by_its_backend(self):
        cpu = workers.cmake_options(vulkan=False)
        for option in ('-DGGML_BACKEND_DL=ON', '-DGGML_CPU_ALL_VARIANTS=ON', '-DBUILD_SHARED_LIBS=ON',
                       '-DGGML_NATIVE=OFF', '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL'):
            self.assertIn(option, cpu)
        vulkan = workers.cmake_options(vulkan=True)
        self.assertEqual([option for option in vulkan if option not in cpu], ['-DGGML_VULKAN=ON'])
        self.assertEqual([option for option in cpu if option not in vulkan], ['-DGGML_VULKAN=OFF'])

    def test_whisper_capability_is_bound_to_each_packaged_binary(self):
        with tempfile.TemporaryDirectory() as temporary:
            package = Path(temporary)
            packaged_workers(package, vulkan=False)
            cpu = {item['engine']: item for item in workers.worker_index(package, False)}
            self.assertEqual(cpu['whisper']['whisperWholeInput'], 2)
            self.assertNotIn('gpu', cpu['whisper'])
        with tempfile.TemporaryDirectory() as temporary:
            package = Path(temporary)
            packaged_workers(package)
            index = {item['engine']: item for item in workers.worker_index(package, True)}
            self.assertEqual(index['whisper']['whisperWholeInput'], 2)
            self.assertEqual(index['whisper']['gpu']['whisperWholeInput'], 2)
            for entry in (index['whisper'], index['whisper']['gpu']):
                binary = package / 'whisper' / entry['name']
                self.assertEqual(entry['sha256'], hashlib.sha256(binary.read_bytes()).hexdigest())
            self.assertNotIn('whisperWholeInput', index['llama'])
            self.assertNotIn('whisperWholeInput', index['llama']['gpu'])

    @unittest.skipIf(os.name == 'nt', 'directory links require Windows privileges')
    def test_sync_rejects_linked_destination_parent_before_copying(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            source = root / 'source'; source.mkdir()
            (source / 'worker.hpp').write_bytes(b'input')
            external = root / 'other'; external.mkdir()
            linked = root / 'linked'; linked.symlink_to(external, target_is_directory=True)
            with self.assertRaisesRegex(ValueError, 'links'):
                workers.sync_worker_sources(source, linked / 'mon')
            self.assertEqual(list(external.iterdir()), [])

    def test_identical_checkout_preserves_compiler_input_mtime_and_syncs_changes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            source = root / 'checkout'; source.mkdir()
            destination = root / 'cached/mon'; destination.mkdir(parents=True)
            (source / 'worker.hpp').write_bytes(b'unchanged header')
            (source / 'new.cpp').write_bytes(b'added source')
            cached = destination / 'worker.hpp'; cached.write_bytes(b'unchanged header')
            os.utime(cached, ns=(1_000_000_000, 1_000_000_000))
            (destination / 'obsolete.cpp').write_bytes(b'removed source')
            (destination / 'new.cpp').write_bytes(b'old source')
            (destination / 'json.hpp').write_bytes(b'upstream JSON header')
            (destination / 'c-api.h').write_bytes(b'upstream C API')
            (destination / '.patched').write_bytes(b'patch marker')
            onnxruntime = ('onnxruntime_c_api.h', 'onnxruntime_ep_c_api.h', 'onnxruntime_error_code.h')
            for name in onnxruntime:
                (destination / name).write_bytes(name.encode('ascii'))
            workers.sync_worker_sources(source, destination)
            self.assertEqual(cached.stat().st_mtime_ns, 1_000_000_000)
            self.assertEqual((destination / 'new.cpp').read_bytes(), b'added source')
            self.assertFalse((destination / 'obsolete.cpp').exists())
            self.assertEqual((destination / 'json.hpp').read_bytes(), b'upstream JSON header')
            self.assertEqual((destination / 'c-api.h').read_bytes(), b'upstream C API')
            self.assertEqual((destination / '.patched').read_bytes(), b'patch marker')
            for name in onnxruntime:
                self.assertEqual((destination / name).read_bytes(), name.encode('ascii'))
            (source / 'worker.hpp').write_bytes(b'changed header')
            workers.sync_worker_sources(source, destination)
            self.assertEqual(cached.read_bytes(), b'changed header')

    def test_generated_nlohmann_notice_matches_the_offline_license_policy_bytes(self):
        policy = json.loads((ROOT / 'app/model-catalog/model-license-policy.json').read_text(encoding='utf8'))
        record = next(n for n in policy['notices'] if n['name'] == 'nlohmann-MIT.txt')
        expected = (ROOT / 'third-party/model-licenses' / record['file']).read_bytes()
        license_text = (ROOT / 'third-party/notices/spdx-MIT-template.txt').read_text(encoding='utf8').replace('<year> <copyright holders>', '2013 - 2025 Niels Lohmann')
        self.assertTrue(expected.endswith(('\n' + license_text).encode('utf8')))
        header = expected.decode('utf8').removesuffix('\n' + license_text)
        with tempfile.TemporaryDirectory() as temporary:
            package = Path(temporary)
            # Replace an old Windows-generated copy as well as creating a new one.
            (package / 'nlohmann-MIT.txt').write_bytes(expected.replace(b'\n', b'\r\n'))
            workers.write_nlohmann_notice(package, header)
            actual = (package / 'nlohmann-MIT.txt').read_bytes()
        self.assertEqual(actual, expected)
        self.assertEqual(len(actual), record['bytes'])
        self.assertEqual(hashlib.sha256(actual).hexdigest(), record['sha256'])

    def test_native_sources_extract_without_unused_long_web_ui_paths(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            archive = root / 'llama.tar'
            ui_path = ('tools/ui/src/lib/components/app/models/discover/'
                       'ModelsDiscoverDetails/ModelsDiscoverDetailsDownloadOptions/'
                       'ModelsDiscoverDetailsDownloadOptionsDraftDownloadButton.svelte')
            files = {'LICENSE': b'license', 'src/llama.cpp': b'native source',
                     'tools/cli/cli.cpp': b'cli source', ui_path: b'old unused web UI',
                     ui_path.removeprefix('tools/'): b'current unused web UI'}
            with tarfile.open(archive, 'w') as output:
                for name, data in files.items():
                    member = tarfile.TarInfo('llama-fixed-commit/' + name)
                    member.size = len(data)
                    output.addfile(member, io.BytesIO(data))
            target = root / 'workers-source' / 'llama'
            tree = workers.extract(archive, target)
            self.assertEqual(tree, target / 'tree')
            for name in ('LICENSE', 'src/llama.cpp', 'tools/cli/cli.cpp'):
                self.assertEqual((tree / name).read_bytes(), files[name])
            self.assertFalse((tree / 'tools/ui').exists())
            self.assertFalse((tree / 'ui').exists())
            self.assertTrue((target / '.complete').is_file())


if __name__ == '__main__':
    unittest.main()
