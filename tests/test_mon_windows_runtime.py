import importlib.util
import io
import json
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest
import zipfile
from types import SimpleNamespace
from contextlib import redirect_stderr
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location('mon_windows_runtime_test', ROOT / 'tools/mon_windows_runtime.py')
runtime = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(runtime)


class StaleCMakeBuildTests(unittest.TestCase):
    def configured(self, root, source):
        build = root / 'whisper-build'
        build.mkdir()
        (build / 'CMakeCache.txt').write_text(
            'CMAKE_HOME_DIRECTORY:INTERNAL=' + source.as_posix() + '\n', encoding='utf8')
        (build / 'artifact.obj').write_bytes(b'x')
        return build

    def test_build_configured_for_an_old_extraction_directory_is_removed(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            old, new = root / 'whisper.cpp-old', root / 'tree'
            old.mkdir()
            new.mkdir()
            build = self.configured(root, old)
            self.assertTrue(runtime.discard_stale_cmake_build(build, new))
            self.assertFalse(build.exists())

    def test_build_for_the_same_source_and_missing_cache_are_kept(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / 'tree'
            source.mkdir()
            build = self.configured(root, source)
            self.assertFalse(runtime.discard_stale_cmake_build(build, source))
            self.assertTrue((build / 'artifact.obj').exists())
            self.assertFalse(runtime.discard_stale_cmake_build(root / 'absent', source))


class WindowsRuntimeRedistributableTests(unittest.TestCase):
    def test_worker_destination_is_explicit_even_for_a_separately_imported_builder(self):
        import sys
        with tempfile.TemporaryDirectory() as temporary:
            root=Path(temporary);package=root/'package';package.mkdir();(package/'old.txt').write_bytes(b'old')
            destinations=[]
            def workers(*,package_root,vulkan=False):
                destinations.append(package_root)
                self.assertNotEqual(package_root,package)
                (package_root/'workers').mkdir(exist_ok=True)
                (package_root/'workers/mon-transducer-worker.exe').write_bytes(b'fixed worker')
            def append(package_root):
                self.assertEqual((package_root/'workers/mon-transducer-worker.exe').read_bytes(),b'fixed worker')
            modules={'mon_windows_workers':SimpleNamespace(prepare=workers),'mon_asr_bundle':SimpleNamespace(append_windows_choices=append)}
            self.enterContext(patch.object(runtime, 'visual_cpp_redistributable', return_value=root/'VC/Redist/MSVC/test/x64/Microsoft.VC143.CRT'))
            unsigned = self.enterContext(patch.object(runtime, 'verify_unsigned_continuous_vad_libraries'))
            record = self.enterContext(patch.object(runtime, 'record_continuous_vad'))
            with patch.dict(sys.modules,modules),patch.object(runtime,'os',SimpleNamespace(name='nt')),patch.object(runtime,'CACHE',root),patch.object(runtime,'PACKAGE',package),patch.object(runtime,'visual_cpp_runtime_files',return_value={}),patch.object(runtime,'build_whisper'),patch.object(runtime,'upstream_engines'),patch.object(runtime,'catalog'),patch.object(runtime,'build_embedding'),patch.object(runtime,'build_diarization'):
                runtime.main()
            self.assertEqual(len(destinations),2)
            unsigned.assert_called_once_with(destinations[0])
            record.assert_called_once_with(destinations[0])
            self.assertEqual((package/'workers/mon-transducer-worker.exe').read_bytes(),b'fixed worker')
            self.assertFalse((package/'old.txt').exists())

    def test_continuous_vad_index_binds_final_worker_and_library_bytes(self):
        package = self.root
        worker = package / 'workers/mon-transducer-worker.exe'
        worker.parent.mkdir()
        worker.write_bytes(b'final worker')
        index = worker.parent / 'runtime-index.json'
        whisper = worker.parent / 'mon-whisper-worker.exe'
        vulkan = worker.parent / 'mon-whisper-vulkan-worker.exe'
        whisper.write_bytes(b'final CPU worker')
        vulkan.write_bytes(b'final Vulkan worker')
        whisper_entry = dict(
            engine='whisper', protocol=1, name=whisper.name, whisperWholeInput=1,
            bytes=whisper.stat().st_size, sha256=runtime.digest(whisper),
            gpu=dict(name=vulkan.name, bytes=vulkan.stat().st_size,
                     sha256=runtime.digest(vulkan), whisperWholeInput=1),
        )
        index.write_text(json.dumps([dict(
            engine='asr-transducer', protocol=1, name=worker.name,
            bytes=worker.stat().st_size, sha256=runtime.digest(worker),
        ), whisper_entry]), encoding='utf8')

        digests = {}
        (package / 'sherpa').mkdir()
        with tarfile.open(package / 'runtime.tar', 'w') as archive:
            for name in runtime.CONTINUOUS_VAD_DLLS:
                library = package / 'sherpa' / name
                library.write_bytes(('final:' + name).encode())
                archive.add(library, arcname=f'sherpa/{name}')
                digests[f'lib/{name}'] = runtime.digest(library)
        files = [dict(relativePath=path, expectedHash=sha)
                 for path, sha in runtime.CONTINUOUS_VAD_MODELS.items()]
        files += [dict(relativePath=path, expectedHash=sha,
                       expectedSize=(package / 'sherpa' / Path(path).name).stat().st_size)
                  for path, sha in digests.items()]
        (package / 'catalog.json').write_text(json.dumps([dict(
            id='windows-reazonspeech-k2-v2-int8-fp32',
            recipe=dict(manifest=dict(files=files)),
        )]), encoding='utf8')

        with self.assertRaisesRegex(ValueError, '署名前 DLL'):
            runtime.verify_unsigned_continuous_vad_libraries(package)
        before = index.read_bytes()
        with patch.object(runtime.subprocess, 'run', return_value=SimpleNamespace(stdout=b'')):
            with self.assertRaisesRegex(ValueError, '能力'):
                runtime.record_continuous_vad(package)
        self.assertEqual(index.read_bytes(), before)
        with patch.object(runtime.subprocess, 'run', return_value=SimpleNamespace(stdout=b'continuous_vad_v1\r\n')) as run:
            runtime.record_continuous_vad(package)
        run.assert_called_once_with([str(worker), '--mon-capabilities'],
                                    capture_output=True, check=True, timeout=10)
        entry, retained_whisper = json.loads(index.read_bytes())
        self.assertIs(entry['continuousVad'], True)
        self.assertEqual(entry['windowsContinuousVadLibraries'], digests)
        self.assertEqual(retained_whisper, whisper_entry)
        worker.write_bytes(b'other worker')
        with self.assertRaisesRegex(ValueError, '索引'):
            runtime.record_continuous_vad(package)

    def test_fixed_archives_replace_entire_engine_subtrees_and_filter_installer_dlls(self):
        with tempfile.TemporaryDirectory() as temporary:
            root=Path(temporary);package=root/'package';archive=root/'llama.zip';sherpa=root/'sherpa.tar'
            (package/'llama').mkdir(parents=True)
            (package/'llama/obsolete.dll').write_bytes(b'old vulnerable runtime')
            with zipfile.ZipFile(archive,'w') as z:
                for name in ('llama-completion.exe','ggml-base.dll','ggml-rpc.dll','rpc-server.exe','LICENSE'):
                    z.writestr(name,b'fixed '+name.encode())
            with tarfile.open(sherpa,'w') as tar:
                data=b'sherpa';entry=tarfile.TarInfo('sherpa/sherpa-onnx-offline-speaker-diarization.exe');entry.size=len(data);tar.addfile(entry,io.BytesIO(data))
            nemo=root/'nemo.zip';unused=('nemo-speech.exe','nemo_speech_tts.dll','nemo_speech_nmt.dll','nemo_speech_nmt_c.dll','msvcp140_1.dll')
            with zipfile.ZipFile(nemo,'w') as z:
                prefix='nemo-speech-0.3.1-windows-x86_64-vulkan/'
                for name in (*runtime.NEMO_NATIVE_FILES,*unused):
                    z.writestr(prefix+'bin/'+name,b'fixed '+name.encode())
                for member in runtime.NEMO_NOTICES.values():
                    z.writestr(prefix+'share/licenses/nemo-speech/'+member,b'license '+member.encode())
            (package/'nemo').mkdir()
            (package/'nemo/nemo-speech.exe').write_bytes(b'stale')
            def acquire(url,*_):
                self.assertNotIn('/b11533/',url)
                return archive if '/llama.cpp/' in url else nemo if '/NeMo-Speech.cpp/' in url else sherpa
            with patch.object(runtime,'PACKAGE',package),patch.object(runtime,'acquire',side_effect=acquire):
                runtime.upstream_engines()
            self.assertEqual({p.relative_to(package/'llama').as_posix() for p in (package/'llama').rglob('*') if p.is_file()},{'llama-completion.exe','ggml-base.dll','notices/llama-MIT.txt'})
            self.assertEqual((package/'llama/llama-completion.exe').read_bytes(),b'fixed llama-completion.exe')
            self.assertEqual({p.relative_to(package/'nemo').as_posix() for p in (package/'nemo').rglob('*') if p.is_file()},
                             {*runtime.NEMO_NATIVE_FILES,*('notices/'+name for name in runtime.NEMO_NOTICES)})

    def test_failure_in_new_staging_preserves_published_package(self):
        with tempfile.TemporaryDirectory() as temporary:
            root=Path(temporary);package=root/'package';package.mkdir();(package/'runtime.tar').write_bytes(b'previous package')
            with patch.object(runtime,'os',SimpleNamespace(name='nt')),patch.object(runtime,'CACHE',root),patch.object(runtime,'PACKAGE',package),patch.object(runtime,'visual_cpp_runtime_files',return_value={}),patch.object(runtime,'build_whisper',side_effect=ValueError('synthetic staging failure')):
                with self.assertRaisesRegex(ValueError,'staging failure'):runtime.main()
                self.assertEqual(runtime.PACKAGE,package)
            self.assertEqual((package/'runtime.tar').read_bytes(),b'previous package')
            self.assertEqual(list(root.iterdir()),[package])

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.program64 = self.root / 'Program Files'
        self.program32 = self.root / 'Program Files (x86)'
        environment = {'ProgramFiles': str(self.program64), 'ProgramW6432': str(self.program64),
                       'ProgramFiles(x86)': str(self.program32)}
        environment_patch = patch.dict(runtime.os.environ, environment)
        environment_patch.start()
        self.addCleanup(environment_patch.stop)
        path_patch = patch.object(runtime.shutil, 'which', return_value=None)
        path_patch.start()
        self.addCleanup(path_patch.stop)

    def installation(self, root=None, edition='Enterprise'):
        return (root or self.program64) / 'Microsoft Visual Studio/2022' / edition

    def redist(self, installation=None, version='14.44.35112', missing=(), architecture='x64'):
        directory = (installation or self.installation()) / 'VC/Redist/MSVC' / version / architecture / 'Microsoft.VC143.CRT'
        directory.mkdir(parents=True)
        for name in runtime.VC_RUNTIME_FILES:
            if name not in missing:
                (directory / name).write_bytes((version + ':' + name).encode())
        return directory

    def vswhere(self):
        executable = self.program32 / 'Microsoft Visual Studio/Installer/vswhere.exe'
        executable.parent.mkdir(parents=True)
        executable.write_bytes(b'synthetic locator; never executed')
        return executable

    def test_standard_64_bit_enterprise_installation_is_found(self):
        expected = self.redist()
        self.assertEqual(runtime.visual_cpp_redistributable(), expected)

    def test_x86_program_files_build_tools_installation_is_found(self):
        expected = self.redist(self.installation(self.program32, 'BuildTools'))
        self.assertEqual(runtime.visual_cpp_redistributable(), expected)

    def test_program_w6432_is_searched_when_program_files_points_to_x86(self):
        expected = self.redist()
        with patch.dict(runtime.os.environ, {'ProgramFiles': str(self.program32)}):
            self.assertEqual(runtime.visual_cpp_redistributable(), expected)

    def test_vswhere_finds_custom_installation_and_includes_build_tools(self):
        locator = self.vswhere()
        installation = self.root / 'custom VS install'
        expected = self.redist(installation)
        with patch.object(runtime.subprocess, 'run', return_value=subprocess.CompletedProcess(
                [], 0, json.dumps([{'installationPath': str(installation)}]))) as run:
            self.assertEqual(runtime.visual_cpp_redistributable(), expected)
        run.assert_called_once_with([str(locator), '-products', '*', '-version', '[17.0,18.0)',
            '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-format', 'json', '-utf8'],
            capture_output=True, text=True, encoding='utf-8-sig', check=True, timeout=30)

    def test_complete_x64_crt_with_newest_numeric_version_is_selected(self):
        self.redist(version='14.9.99999')
        expected = self.redist(version='14.10.1')
        self.redist(version='14.99.1', missing=('msvcp140.dll',))
        self.redist(version='99.0.1', architecture='x86')
        self.assertEqual(runtime.visual_cpp_redistributable(), expected)

    def test_v143_alias_can_supply_a_complete_crt(self):
        expected = self.redist(version='v143')
        self.assertEqual(runtime.visual_cpp_redistributable(), expected)

    def test_failed_or_malformed_vswhere_can_fall_back_to_standard_installation(self):
        self.vswhere()
        expected = self.redist()
        for result in (subprocess.CalledProcessError(1, ['vswhere']),
                       subprocess.CompletedProcess([], 0, '{malformed'),
                       subprocess.CompletedProcess([], 0, '{}')):
            errors = io.StringIO()
            keyword = {'side_effect': result} if isinstance(result, Exception) else {'return_value': result}
            with self.subTest(result=result), patch.object(runtime.subprocess, 'run', **keyword), redirect_stderr(errors):
                self.assertEqual(runtime.visual_cpp_redistributable(), expected)
            self.assertIn('Visual Studio discovery warning', errors.getvalue())

    def test_incomplete_or_empty_crt_is_rejected_without_omitting_required_files(self):
        crt = self.redist(missing=('vcruntime140_1.dll',))
        with self.assertRaisesRegex(ValueError, 'vcruntime140_1.dll'):
            runtime.visual_cpp_redistributable()
        (crt / 'vcruntime140_1.dll').write_bytes(b'')
        with self.assertRaisesRegex(ValueError, 'redistributable directory missing'):
            runtime.visual_cpp_redistributable()

    def test_redist_preflight_failure_preserves_previous_package_before_builds(self):
        package = self.root / 'package'
        package.mkdir()
        previous = package / 'runtime.tar'
        previous.write_bytes(b'previous verified runtime')
        with patch.object(runtime.os, 'name', 'nt'), patch.object(runtime, 'PACKAGE', package), \
                patch.object(runtime, 'visual_cpp_runtime_files', side_effect=ValueError('missing VC runtime')), \
                patch.object(runtime, 'build_whisper') as whisper, patch.object(runtime, 'upstream_engines') as upstream, \
                patch.object(runtime, 'catalog') as catalog, patch.object(runtime, 'build_embedding') as embedding, \
                patch.object(runtime, 'build_diarization') as diarization:
            with self.assertRaisesRegex(ValueError, 'missing VC runtime'):
                runtime.main()
        for build in (whisper, upstream, catalog, embedding, diarization):
            build.assert_not_called()
        self.assertEqual(list(package.iterdir()), [previous])
        self.assertEqual(previous.read_bytes(), b'previous verified runtime')

    def test_read_failure_does_not_partially_replace_existing_package(self):
        crt = self.redist()
        package = self.root / 'package'
        (package / 'llama').mkdir(parents=True)
        for name in runtime.VC_RUNTIME_FILES:
            (package / 'llama' / name).write_bytes(b'previous DLL')
        (package / 'runtime.tar').write_bytes(b'previous archive')
        before = {p.relative_to(package): p.read_bytes() for p in package.rglob('*') if p.is_file()}
        read = Path.read_bytes
        def fail_last_dll(path):
            if path == crt / runtime.VC_RUNTIME_FILES[-1]:
                raise PermissionError('synthetic unreadable CRT')
            return read(path)
        with patch.object(runtime, 'PACKAGE', package), \
                patch.object(runtime, 'visual_cpp_redistributable', return_value=crt), \
                patch.object(Path, 'read_bytes', fail_last_dll):
            with self.assertRaisesRegex(PermissionError, 'unreadable CRT'):
                runtime.catalog()
        after = {p.relative_to(package): p.read_bytes() for p in package.rglob('*') if p.is_file()}
        self.assertEqual(after, before)

    def test_catalog_keeps_every_required_dll_and_hash(self):
        crt = self.redist()
        payload = {name: (crt / name).read_bytes() for name in runtime.VC_RUNTIME_FILES}
        package = self.root / 'package'
        executables = {'whisper': 'whisper-cli.exe', 'llama': 'llama-completion.exe',
                       'sherpa': 'sherpa-onnx-offline-speaker-diarization.exe'}
        for engine, name in executables.items():
            (package / engine).mkdir(parents=True)
            (package / engine / name).write_bytes(engine.encode())
        for name in runtime.NEMO_SHERPA_DLLS:
            (package / 'sherpa' / name).write_bytes(('sherpa:' + name).encode())
        policy = json.loads((ROOT / 'app/model-catalog/model-license-policy.json').read_text(encoding='utf8'))
        (package / 'nemo/notices').mkdir(parents=True)
        for name in runtime.NEMO_NATIVE_FILES:
            (package / 'nemo' / name).write_bytes(('nemo:' + name).encode())
        for name in runtime.NEMO_NOTICES:
            # Every packaged notice must have a bundled original in the policy.
            record = next(n for n in policy['notices'] if n['name'] == name
                          and n['sourceUrl'] == runtime.NEMO_SPEECH[0])
            (package / 'nemo/notices' / name).write_bytes(
                (ROOT / 'third-party/model-licenses' / record['file']).read_bytes())
        notice_root = self.native_notice_fixture(package)
        with patch.object(runtime, 'PACKAGE', package), patch.object(runtime, 'ROOT', notice_root), patch.object(runtime, 'sign') as sign:
            runtime.catalog(payload)
        self.assertNotIn(package/'llama/libomp.dll', [call.args[0] for call in sign.call_args_list])
        self.assertFalse(set(package/'llama'/name for name in runtime.VC_RUNTIME_FILES) &
                         set(call.args[0] for call in sign.call_args_list))
        with tarfile.open(package / 'runtime.tar') as archive:
            self.assertIn('llama/notices/llvm-openmp-20.1.8-LICENSE.txt', archive.getnames())
            self.assertIn('llama/notices/microsoft-vc-runtime.txt', archive.getnames())
            for name, data in payload.items():
                self.assertEqual((package / 'llama' / name).read_bytes(), data)
                self.assertEqual(archive.extractfile('llama/' + name).read(), data)
            self.assertFalse(any(name.startswith('llama11960/') for name in archive.getnames()))
        self.assertFalse((package / 'runtime-index.json').exists())
        choices = json.loads((package / 'catalog.json').read_text(encoding='utf8'))
        signed = {call.args[0] for call in sign.call_args_list}
        self.assertFalse({package / 'nemo' / name for name in runtime.NEMO_MICROSOFT_DLLS} & signed)
        self.assertIn(package / 'nemo/nemo_speech_asr_c.dll', signed)
        nemo, = [c for c in choices if c['id'] == 'windows-nemo-speech-031-nemotron3-diar-q8-titanet-small']
        self.assertEqual(nemo['label'], 'Nemotron 3 Diarization + TitaNet small')
        self.assertEqual(nemo['recipe']['manifest']['backend'], dict(id=runtime.NEMO_BACKEND, files={}))
        files = {f['relativePath']: f for f in nemo['recipe']['manifest']['files']}
        members = {s['relativePath']: s['archive']['memberPath']
                   for s in nemo['recipe']['sources'] if s['url'] == runtime.URI}
        self.assertEqual(files['nemo_speech_asr_c.dll']['role'], 'executable')
        self.assertEqual({path for path, f in files.items() if f['role'] == 'runtime_library'},
                         {*runtime.NEMO_NATIVE_FILES[1:], *runtime.NEMO_SHERPA_DLLS})
        self.assertLessEqual(sum(f['role'] == 'runtime_library' for f in files.values()), 16)
        for name in runtime.NEMO_SHERPA_DLLS:
            self.assertEqual(members[name], 'sherpa/' + name)
        self.assertFalse(any(path.endswith('.exe') for path in files))
        # The app shows a model's terms only when every notice matches a bundled original.
        originals = {(n['name'], n['sha256']) for n in policy['notices']}
        for path, f in files.items():
            if f['role'] == 'notice':
                self.assertIn((path.removeprefix('notices/'), f['expectedHash']), originals, path)
        with tarfile.open(package / 'runtime.tar') as archive:
            self.assertFalse(any('nemo-speech.exe' in name or 'tts' in name or 'nmt' in name
                                 for name in archive.getnames()))
        for choice in choices:
            manifest = choice['recipe']['manifest']
            if manifest['engine'] != 'llama.cpp':
                continue
            files = {entry['relativePath']: entry for entry in manifest['files']}
            for name in runtime.VC_RUNTIME_FILES:
                self.assertEqual(files[name]['role'], 'runtime_library')
                self.assertEqual(files[name]['expectedHash'], runtime.digest(crt / name))
            self.assertEqual(files['notices/llvm-openmp-20.1.8-LICENSE.txt']['role'], 'notice')
        provenance = json.loads((package/'notices/native-dll-provenance.json').read_text())
        self.assertEqual(provenance['visualCpp']['sha256'],
                         {name: runtime.hashlib.sha256(data).hexdigest() for name,data in payload.items()})
        self.assertEqual(provenance['visualCpp']['distributorEntitlement'], 'not_verified')

    def native_notice_fixture(self, package):
        source = self.root/'notice-source'
        directory = source/'third-party/runtime-notices'
        directory.mkdir(parents=True)
        catalog = source/'app/model-catalog'
        catalog.mkdir(parents=True)
        for name in ('whisper-network.json', 'whisper-variants.json', 'whisper-vad-network.json'):
            (catalog/name).write_bytes((ROOT/'app/model-catalog'/name).read_bytes())
        manifest = json.loads((ROOT/'third-party/runtime-notices/index.json').read_text())
        for record in manifest['files']:
            (directory/record['path']).write_bytes((ROOT/'third-party/runtime-notices'/record['path']).read_bytes())
        data = b'synthetic known OpenMP DLL'
        (package/'llama').mkdir(parents=True, exist_ok=True)
        (package/'llama/libomp.dll').write_bytes(data)
        manifest['libomp']['sha256'] = runtime.hashlib.sha256(data).hexdigest()
        (directory/'index.json').write_text(json.dumps(manifest))
        return source

    def test_unknown_openmp_or_changed_notice_refuses_before_publishing_texts(self):
        package = self.root/'package'
        source = self.native_notice_fixture(package)
        with patch.object(runtime, 'PACKAGE', package), patch.object(runtime, 'ROOT', source):
            (package/'llama/libomp.dll').write_bytes(b'changed upstream')
            with self.assertRaisesRegex(ValueError, 'libomp bytes changed'):
                runtime.write_native_notices({})
            self.assertFalse((package/'notices').exists())
            (package/'llama/libomp.dll').write_bytes(b'synthetic known OpenMP DLL')
            (source/'third-party/runtime-notices/microsoft-vc-runtime.txt').write_text('changed')
            with self.assertRaisesRegex(ValueError, 'recorded bytes'):
                runtime.write_native_notices({})
            self.assertFalse((package/'notices').exists())

    def test_supplied_runtime_payload_cannot_omit_a_required_dll(self):
        with patch.object(runtime, 'dump') as dump:
            with self.assertRaisesRegex(ValueError, 'All required'):
                runtime.catalog({'vcruntime140.dll': b'incomplete'})
        dump.assert_not_called()


if __name__ == '__main__':
    unittest.main()
