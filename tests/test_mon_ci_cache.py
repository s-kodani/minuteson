import ast
import importlib.util
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('mon_ci_cache', ROOT / 'tools/mon_ci_cache.py')
cache = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cache)


class NativeCacheTests(unittest.TestCase):
    def test_finished_windows_runtime_key_is_portable_and_covers_package_inputs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            identity = {'arch': 'AMD64', 'workspace': 'D:/main', 'redist': 'reviewed'}
            key = cache.windows_runtime_package_key(root, identity)
            self.assertEqual(key, cache.windows_runtime_package_key(root, {**identity, 'workspace': 'D:/pr'}))
            self.assertNotEqual(key, cache.windows_runtime_package_key(root, {**identity, 'redist': 'different'}))
            for name in ('probes/diarization-helper/native.rs', 'tools/mon_asr_bundle.py',
                         'third-party/runtime-notices/index.json'):
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b'changed')
                self.assertNotEqual(key, cache.windows_runtime_package_key(root, identity), name)
                path.unlink()

    def test_windows_runtime_key_lists_every_repository_file_its_tools_read(self):
        # The list is written by hand, and a missing entry restores a stale runtime.
        # Follow the imports and path literals of the tools that build and reuse it,
        # and the module files of the helper they compile.
        definition = cache.COMPONENTS['windows-runtime']
        # Build outputs exist only after a local build, so ask Git instead of the disk.
        listed = subprocess.run(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard'],
                                cwd=ROOT, check=True, capture_output=True).stdout.decode('utf8').split('\0')
        repository = {str(path) for name in listed if name for path in (Path(name), *Path(name).parents)}
        modules, references = set(), set()
        pending = ['tools/mon_windows_runtime.py', 'tools/mon_windows_runtime_cache.py']
        while pending:
            name = pending.pop()
            if name in modules:
                continue
            modules.add(name)
            for node in ast.walk(ast.parse((ROOT / name).read_text(encoding='utf8'))):
                if isinstance(node, ast.Import):
                    imported = [alias.name for alias in node.names]
                elif isinstance(node, ast.ImportFrom):
                    imported = [node.module]
                elif isinstance(node, ast.Constant) and isinstance(node.value, str):
                    imported = [node.value[:-3]] if re.fullmatch(r'mon_\w+\.py', node.value) else []
                    # .github paths name the workflows the verifier trusts; they are not compiler inputs.
                    if '/' in node.value and not node.value.startswith(('/', '.cache', 'output', '.github')) \
                            and str(Path(node.value)) in repository:
                        references.add(node.value)
                else:
                    continue
                pending.extend(f'tools/{module}.py' for module in imported if (ROOT / f'tools/{module}.py').is_file())
        sources = [name for name in references if name.endswith('.rs')]
        self.assertIn('probes/diarization-helper/main.rs', sources)
        while sources:
            source = ROOT / sources.pop()
            for attribute, module in re.findall(r'^(#\[cfg\(test\)\]\s*)?(?:pub\s+)?mod\s+(\w+);',
                                                source.read_text(encoding='utf8'), re.M):
                if attribute:
                    continue
                name = (source.parent / f'{module}.rs').relative_to(ROOT).as_posix()
                references.add(name)
                sources.append(name)
        # Signing changes no unsigned package, and only unsigned packages are cached.
        references.discard('tools/sign-windows.ps1')
        missing = sorted(name for name in modules | references
                         if name not in definition['files']
                         and not any(name == tree or name.startswith(tree + '/') for tree in definition['trees']))
        self.assertEqual(missing, [])

    def test_only_components_that_compile_an_input_are_invalidated(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            captures = {'windows-capture', 'macos-capture'}
            workers = {'windows-runtime', 'macos-workers'}
            inputs = {'Cargo.lock': captures,
                      'tools/mon_windows_workers.py': {'windows-runtime'},
                      'tools/mon_native_build.py': workers,
                      'probes/inference-worker/llama-main.cpp': workers,
                      'probes/windows-capture/CMakeLists.txt': {'windows-capture'},
                      'crates/mon-core/src/lib.rs': captures,
                      'probes/macos-capture/Sources/Core.swift': {'macos-capture'},
                      'app/src-tauri/src/lib.rs': set(),
                      'crates/mon-native/src/lib.rs': set()}
            for name in inputs:
                path = root / name; path.parent.mkdir(parents=True, exist_ok=True); path.write_bytes(b'original')
            identity = {'platform': 'win32', 'arch': 'AMD64', 'rust': 'fixed', 'image': 'fixed'}
            original = {component: cache.cache_key(root, identity, component) for component in cache.COMPONENTS}
            self.assertEqual(len(set(original.values())), len(original))
            for name, affected in inputs.items():
                path = root / name; path.write_bytes(b'changed')
                for component in cache.COMPONENTS:
                    self.assertEqual(cache.cache_key(root, identity, component) != original[component],
                                     component in affected, (name, component))
                path.write_bytes(b'original')
            for field in identity:
                for component in cache.COMPONENTS:
                    self.assertNotEqual(cache.cache_key(root, {**identity, field: 'different'}, component),
                                        original[component], (field, component))

    def test_generated_packages_and_distribution_outputs_are_not_native_cache_inputs_or_paths(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            identity = {'platform': 'darwin', 'arch': 'arm64'}
            before = {component: cache.cache_key(root, identity, component) for component in cache.COMPONENTS}
            for name in ['.cache/windows-runtime/package/runtime.tar', 'output/setup.exe',
                         '.cache/inference-runtime/package/mon-llama-worker',
                         '.cache/llama-runtime-check/assets/model',
                         'probes/windows-capture/build/Release/probe.exe']:
                path = root / name; path.parent.mkdir(parents=True, exist_ok=True); path.write_bytes(b'generated')
            for component in cache.COMPONENTS:
                self.assertEqual(cache.cache_key(root, identity, component), before[component])
        for component in cache.COMPONENTS:
            paths = cache.build_paths(component)
            self.assertTrue(paths)
            self.assertFalse(any('package' in p or 'output/' in p or 'sign' in p or 'llama-runtime-check' in p for p in paths))

    def test_removed_compiler_input_changes_the_exact_key(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            path = root / 'probes/inference-worker/removed.cpp'
            path.parent.mkdir(parents=True)
            path.write_bytes(b'source')
            identity = {'arch': 'arm64'}
            before = cache.cache_key(root, identity, 'macos-workers')
            path.unlink()
            self.assertNotEqual(cache.cache_key(root, identity, 'macos-workers'), before)


if __name__ == '__main__':
    unittest.main()
