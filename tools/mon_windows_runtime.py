"""Build/package pinned Windows CPU inference engines and download choices.

No model weights are bundled. Upstream archives are checksum checked before
reading members; the generated runtime index binds every packaged byte.
"""
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tarfile
import zipfile
# Support both direct CLI execution and file-based release/test imports.
import importlib.util
_catalog_spec = importlib.util.spec_from_file_location("mon_model_catalog", Path(__file__).with_name("mon_model_catalog.py"))
mon_model_catalog = importlib.util.module_from_spec(_catalog_spec)
_catalog_spec.loader.exec_module(mon_model_catalog)

ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / '.cache/windows-runtime'
PACKAGE = CACHE / 'package'
URI = 'mon-bundled://windows-runtime-v1/runtime.tar'
LLAMA_12658 = ('https://github.com/ggml-org/llama.cpp/releases/download/b12658/llama-b12658-bin-win-cpu-x64.zip', 25100249, '4d4d84a55dc6cf47ae22b3ff8b933b2f889e98452977924cf17dc409b620b6a8')
SHERPA = ('https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.8/sherpa-onnx-v1.13.8-win-x64-shared-MT-Release-no-tts.tar.bz2',23271851,'4b0a94f7b5c606b1b64a19a831c2127559e4b3d34e195465ebc7be73d9ed4783')
NEMO_SPEECH = ('https://github.com/NVIDIA/NeMo-Speech.cpp/releases/download/v0.3.1/nemo-speech-0.3.1-windows-x86_64-vulkan.zip', 22426828, '3427c6c73003fbb68faa6ff1c0a71adabf22a1814688da6bde05ed8a144a91ea')
NEMO_BACKEND = 'nemo-speech-diarization'
# Only what the diarization C API loads. The command line program, text to
# speech and translation libraries of the release are not shipped.
NEMO_MICROSOFT_DLLS = ('msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll', 'vcomp140.dll')
NEMO_NATIVE_FILES = ('nemo_speech_asr_c.dll', 'nemo_speech_asr.dll', 'nemo_speech_speechlm.dll', 'ggml.dll', 'ggml-base.dll', 'ggml-cpu.dll', 'ggml-vulkan.dll', 'llama.dll', 'llama-common.dll', *NEMO_MICROSOFT_DLLS)
# The same package extracts voice features with sherpa-onnx; these are taken
# from its subtree of the runtime archive rather than stored twice.
NEMO_SHERPA_DLLS = ('sherpa-onnx-c-api.dll', 'onnxruntime.dll', 'onnxruntime_providers_shared.dll')
# Installed notice name -> file below share/licenses/nemo-speech/ in the release.
NEMO_NOTICES = {
    'nemo-speech-LICENSE.txt': 'LICENSE',
    'nemo-speech-NOTICE.txt': 'NOTICE',
    'nemo-speech-THIRD_PARTY_NOTICES.md': 'THIRD_PARTY_NOTICES.md',
    'nemo-speech-cpp-httplib-LICENSE.txt': 'third_party/cpp-httplib/LICENSE',
    # ggml and llama.cpp ship byte-identical license files.
    'nemo-speech-ggml-llama.cpp-LICENSE.txt': 'third_party/ggml/LICENSE',
    'nemo-speech-miniaudio-LICENSE.txt': 'third_party/miniaudio/LICENSE',
    'nemo-speech-abseil-LICENSE.txt': 'third_party/vcpkg/abseil/LICENSE',
    'nemo-speech-protobuf-LICENSE.txt': 'third_party/vcpkg/protobuf/LICENSE',
    'nemo-speech-sentencepiece-LICENSE.txt': 'third_party/vcpkg/sentencepiece/LICENSE',
    'nemo-speech-utf8-range-LICENSE.txt': 'third_party/vcpkg/utf8-range/LICENSE',
}
LLAMA_NATIVE_FILES = {'llama-completion.exe','llama-completion-impl.dll','llama-common.dll','llama.dll','ggml.dll','ggml-base.dll','libomp.dll','ggml-cpu-x64.dll','ggml-cpu-haswell.dll','ggml-cpu-skylakex.dll','ggml-cpu-zen4.dll','ggml-cpu-sapphirerapids.dll','vcruntime140.dll','vcruntime140_1.dll','msvcp140.dll'}
VC_RUNTIME_FILES = ('vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll')
CONTINUOUS_VAD_DLLS = {
    'sherpa-onnx-c-api.dll': '86c7807d12982aa31c5cae57c686f30df9e5d5db4309b314d1efd5c873a8333c',
    'onnxruntime.dll': '7f66f939a881baf4f46a2216496798edf4a1429878b646d12674aa62f27d8a25',
    'onnxruntime_providers_shared.dll': '551d0e1fe4c227d8542314ba718d52f4379e0c7bfe729a37c59833a884e27b4d',
}
CONTINUOUS_VAD_MODELS = {
    'models/encoder.int8.onnx': '2c7bd08a8a99f9ddd0d9e458456577b1f6279214e51426f114f9eced44c54e1d',
    'models/decoder.onnx': '58b18211ae06265466bfa17172dab574df94f76c8bcb61a3640c28ba860e4124',
    'models/joiner.int8.onnx': '49cc7ea1d3d35a40a27442db5e89996da64bf0e683a903dce76e99e57a12e4de',
    'models/tokens.txt': '2c3ac659818a48a0c04010e0593bbc4d7c8a24a054340b01131499c05fd52def',
    'models/silero_vad.onnx': '9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6',
}


def write_native_notices(redist_files, redist_source=None):
    """Bind the OpenMP notice to known upstream bytes; retain CRT conditions."""
    directory = ROOT / 'third-party/runtime-notices'
    manifest = json.loads((directory / 'index.json').read_text(encoding='utf8'))
    if manifest['schemaVersion'] != 1 or manifest['llamaArchiveSha256'] != LLAMA_12658[2]:
        raise ValueError('native license provenance does not match the pinned llama archive')
    libomp = PACKAGE / 'llama/libomp.dll'
    if not libomp.is_file() or digest(libomp) != manifest['libomp']['sha256']:
        raise ValueError('libomp bytes changed; review its version and license before packaging')
    texts = {}
    for record in manifest['files']:
        name = record['path']
        path = directory / name
        if Path(name).name != name or path.is_symlink() or not path.is_file():
            raise ValueError('native notice must be a regular file in its source directory')
        data = path.read_bytes()
        if len(data) != record['bytes'] or hashlib.sha256(data).hexdigest() != record['sha256']:
            raise ValueError('native notice differs from its recorded bytes')
        data.decode('utf8')
        texts[name] = data
    provenance = {
        'schemaVersion': 1, 'licenseReview': 'not_verified', 'distributionReady': False,
        'libomp': manifest['libomp'],
        'llamaArchiveSha256': LLAMA_12658[2],
        'visualCpp': {
            'source': redist_source or 'Visual Studio 2022 VC/Redist/MSVC/<version>/x64/Microsoft.VC143.CRT',
            'sha256': {name: hashlib.sha256(data).hexdigest() for name, data in redist_files.items()},
            'licenseBasis': 'https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution',
            'distributorEntitlement': 'not_verified',
        },
    }
    texts['native-dll-provenance.json'] = (json.dumps(provenance, indent=2) + '\n').encode()
    # Root copies are visible in credits; engine copies accompany installed
    # model packages and travel inside the deterministic runtime archive.
    for name, data in texts.items():
        dump(data, PACKAGE / 'notices' / name)
        dump(data, PACKAGE / 'llama/notices' / name)
    dump(texts['microsoft-vc-runtime.txt'], PACKAGE / 'nemo/notices/microsoft-vc-runtime.txt')


def visual_studio_installations():
    roots = list(dict.fromkeys(Path(os.environ.get(name) or default) for name, default in (
        ('ProgramFiles', 'C:/Program Files'), ('ProgramW6432', 'C:/Program Files'),
        ('ProgramFiles(x86)', 'C:/Program Files (x86)'))))
    installations = []
    # IDE editions normally live under Program Files; Build Tools may instead
    # live under Program Files (x86). vswhere also finds custom install roots.
    for root in roots:
        installations.extend(path for path in (root / 'Microsoft Visual Studio/2022').glob('*')
                             if path.is_dir())
    candidates = [root / 'Microsoft Visual Studio/Installer/vswhere.exe' for root in roots]
    command = next((str(path) for path in candidates if path.is_file()), None) or shutil.which('vswhere.exe')
    if command:
        try:
            result = subprocess.run([command, '-products', '*', '-version', '[17.0,18.0)',
                '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-format', 'json', '-utf8'],
                capture_output=True, text=True, encoding='utf-8-sig', check=True, timeout=30)
            records = json.loads(result.stdout)
            if not isinstance(records, list):
                raise ValueError('vswhere did not return an installation list')
            for record in records:
                path = record.get('installationPath') if isinstance(record, dict) else None
                if not isinstance(path, str) or not path:
                    raise ValueError('vswhere returned an invalid installation path')
                installations.append(Path(path))
        except (OSError, ValueError, UnicodeError, subprocess.SubprocessError) as error:
            print(f'Visual Studio discovery warning; checking standard install paths: {error}', file=sys.stderr)
    return list(dict.fromkeys(path.resolve() for path in installations))


def visual_cpp_redistributable():
    installations = visual_studio_installations()
    candidates = []
    for installation in installations:
        for directory in (installation / 'VC/Redist/MSVC').glob('*'):
            if re.fullmatch(r'\d+(?:\.\d+)*', directory.name):
                version = tuple(map(int, directory.name.split('.')))
            elif directory.name == 'v143':
                version = ()  # Accept a toolset alias only when no versioned CRT is available.
            else:
                continue
            crt = directory / 'x64/Microsoft.VC143.CRT'
            if all((crt / name).is_file() and (crt / name).stat().st_size > 0 for name in VC_RUNTIME_FILES):
                candidates.append((version, str(crt), crt))
    if not candidates:
        searched = ', '.join(map(str, installations)) or 'no Visual Studio 2022 installations found'
        raise ValueError('Visual C++ x64 VC143 redistributable directory missing; required '
                         + ', '.join(VC_RUNTIME_FILES) + '; searched: ' + searched)
    return max(candidates)[2]


def visual_cpp_runtime_files():
    directory = visual_cpp_redistributable()
    files = {name: (directory / name).read_bytes() for name in VC_RUNTIME_FILES}
    if any(not data for data in files.values()):
        raise ValueError('Visual C++ redistributable files changed or became empty while reading')
    return files

def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream,'sha256').hexdigest()

def verify_unsigned_continuous_vad_libraries(package):
    for name, expected in CONTINUOUS_VAD_DLLS.items():
        if digest(package / 'sherpa' / name) != expected:
            raise ValueError(f'連続 VAD の署名前 DLL が確認済みの版と一致しません: {name}')


def record_continuous_vad(package, *, verify_only=False):
    index_path = package / 'workers/runtime-index.json'
    index = json.loads(index_path.read_text(encoding='utf8'))
    entries = [item for item in index if item['engine'] == 'asr-transducer']
    name = 'mon-transducer-worker.exe'
    if len(entries) != 1 or entries[0]['name'] != name or entries[0]['protocol'] != 1:
        raise ValueError('連続 VAD ワーカーの索引が不正です')
    entry = entries[0]
    worker = package / 'workers' / name
    if worker.stat().st_size != entry['bytes'] or digest(worker) != entry['sha256']:
        raise ValueError('連続 VAD ワーカーのサイズまたはハッシュが索引と一致しません')

    choices = json.loads((package / 'catalog.json').read_text(encoding='utf8'))
    choice = next(item for item in choices if item['id'] == 'windows-reazonspeech-k2-v2-int8-fp32')
    manifest = choice['recipe']['manifest']
    files = {file['relativePath']: file for file in manifest['files']}
    hashes = {path: file['expectedHash'] for path, file in files.items()}
    if any(hashes.get(path) != value for path, value in CONTINUOUS_VAD_MODELS.items()):
        raise ValueError('連続 VAD モデルのハッシュが確認済みの版と一致しません')

    libraries = {}
    with tarfile.open(package / 'runtime.tar') as archive:
        for name in CONTINUOUS_VAD_DLLS:
            relative = f'lib/{name}'
            member = archive.getmember(f'sherpa/{name}')
            expected = digest(package / member.name)
            if (not member.isfile() or member.size != files[relative]['expectedSize']
                    or expected != hashes.get(relative)):
                raise ValueError(f'配布する連続 VAD DLL がモデル定義と一致しません: {name}')
            with archive.extractfile(member) as stream:
                if hashlib.file_digest(stream, 'sha256').hexdigest() != expected:
                    raise ValueError(f'配布する連続 VAD DLL の実体が一致しません: {name}')
            libraries[relative] = expected

    # 署名後の、実際に配布するワーカーを起動する。
    capabilities = subprocess.run([str(worker.resolve()), '--mon-capabilities'],
                                  capture_output=True, check=True, timeout=10)
    if capabilities.stdout.splitlines() != [b'continuous_vad_v1']:
        raise ValueError('配布するワーカーで連続 VAD の能力を確認できません')
    if verify_only:
        if entry.get('continuousVad') is not True or entry.get('windowsContinuousVadLibraries') != libraries:
            raise ValueError('Cached Windows continuous VAD capability does not match the packaged runtime')
    else:
        entry.update(continuousVad=True, windowsContinuousVadLibraries=libraries)
        index_path.write_text(json.dumps(index, indent=2) + '\n', encoding='utf8')


def sign(path):
    if os.environ.get('MON_WINDOWS_RELEASE_SIGNING')=='1':
        subprocess.run(['powershell.exe','-NoProfile','-ExecutionPolicy','Bypass','-File',
            str(ROOT/'tools/sign-windows.ps1'),'-Path',str(path)],check=True)

def acquire(url,size,sha):
    target=CACHE/'downloads'/(sha[:16]+'-'+url.rsplit('/',1)[-1])
    target.parent.mkdir(parents=True,exist_ok=True)
    if not target.exists():
        from mon_windows_parity_assets import Fetch
        return Fetch(30*1024**3).acquire(url,size,sha)
    if target.stat().st_size!=size or digest(target)!=sha: raise ValueError('cached upstream differs')
    return target

def dump(data,path):
    path.parent.mkdir(parents=True,exist_ok=True)
    path.write_bytes(data)

def discard_stale_cmake_build(build,source):
    """Remove a CMake build directory configured for a different source tree.

    CMake refuses to reuse a cache whose source differs, for example after the
    pinned archive's extraction directory changed. The directory is a
    regenerable build cache owned by this script.
    """
    cache=build/'CMakeCache.txt'
    if build.is_symlink():
        raise ValueError('CMake build directory must not be a link')
    if not cache.is_file():
        return False
    configured=None
    for line in cache.read_text(encoding='utf8',errors='replace').splitlines():
        if line.startswith('CMAKE_HOME_DIRECTORY:'):
            configured=line.split('=',1)[1].strip()
            break
    if configured is not None and os.path.normcase(os.path.realpath(configured))==os.path.normcase(os.path.realpath(source)):
        return False
    shutil.rmtree(build)
    return True

def build_whisper():
    from mon_windows_workers import extract

    definition=json.loads((ROOT/'app/model-catalog/whisper-runtime-build.json').read_text(encoding="utf8"))
    archive=acquire(definition['sourceUrl'],definition['sourceBytes'],definition['sourceSha256'])
    # CLI のビルドに不要なモバイルサンプルを除き、展開パスを短縮する。
    source=extract(archive,CACHE/'whisper-source')
    build=CACHE/'whisper-build'
    # 展開先の変更前に作られたビルドキャッシュは、別のソースを指すため作り直す。
    discard_stale_cmake_build(build,source)
    options=['-DBUILD_SHARED_LIBS=OFF','-DGGML_NATIVE=OFF','-DGGML_OPENMP=OFF','-DGGML_VULKAN=OFF','-DGGML_BACKEND_DL=OFF','-DWHISPER_BUILD_TESTS=OFF','-DWHISPER_BUILD_EXAMPLES=ON','-DGGML_AVX=OFF','-DGGML_AVX2=OFF','-DGGML_FMA=OFF','-DGGML_F16C=OFF','-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded']
    subprocess.run(['cmake','-S',str(source),'-B',str(build),'-G','Visual Studio 17 2022','-A','x64',*options],check=True)
    subprocess.run(['cmake','--build',str(build),'--config','Release','--target','whisper-cli','--parallel','4'],check=True)
    dump((build/'bin/Release/whisper-cli.exe').read_bytes(),PACKAGE/'whisper/whisper-cli.exe')
    dump((source/'LICENSE').read_bytes(),PACKAGE/'whisper/notices/whisper-MIT.txt')

def upstream_engines():
    destination = PACKAGE / 'llama'
    if destination.is_symlink():
        raise ValueError('runtime subtree must not be a link')
    if destination.exists():
        shutil.rmtree(destination)
    with zipfile.ZipFile(acquire(*LLAMA_12658)) as archive:
        for name in archive.namelist():
            leaf = Path(name).name
            if leaf in LLAMA_NATIVE_FILES or leaf == 'LICENSE':
                relative = 'notices/llama-MIT.txt' if leaf == 'LICENSE' else leaf
                dump(archive.read(name), destination / relative)
    with tarfile.open(acquire(*SHERPA)) as archive:
        for member in archive.getmembers():
            leaf=Path(member.name).name
            if member.isfile() and (leaf=='sherpa-onnx-offline-speaker-diarization.exe' or leaf.lower().endswith('.dll')):
                dump(archive.extractfile(member).read(),PACKAGE/'sherpa'/leaf)
    nemo_engine()
    # The CPU package is verified as an entire upstream release. Preserve the
    # reviewed DLL dispatch set and its generic CPU fallback rather than depending on the build host's PATH.
    print('Windows runtime files:',[str(p.relative_to(PACKAGE)) for p in PACKAGE.rglob('*') if p.is_file()],flush=True)

def nemo_engine():
    destination = PACKAGE / 'nemo'
    if destination.is_symlink():
        raise ValueError('runtime subtree must not be a link')
    if destination.exists():
        shutil.rmtree(destination)
    root = 'nemo-speech-0.3.1-windows-x86_64-vulkan/'
    with zipfile.ZipFile(acquire(*NEMO_SPEECH)) as archive:
        for name in NEMO_NATIVE_FILES:
            dump(archive.read(f'{root}bin/{name}'), destination / name)
        for name, member in NEMO_NOTICES.items():
            dump(archive.read(f'{root}share/licenses/nemo-speech/{member}'), destination / 'notices' / name)

def catalog(redist_files=None, *, redist_source=None):
    # Read every required DLL before changing any existing runtime bytes.
    redist_files = visual_cpp_runtime_files() if redist_files is None else redist_files
    if set(redist_files) != set(VC_RUNTIME_FILES) or any(not isinstance(data, bytes) or not data for data in redist_files.values()):
        raise ValueError('All required Visual C++ redistributable DLL bytes must be supplied')
    write_native_notices(redist_files, redist_source)
    upstream=mon_model_catalog.compile_target('windows_x86_64')
    whisper_network=json.loads((ROOT/'app/model-catalog/whisper-network.json').read_text(encoding="utf8"))
    variants=json.loads((ROOT/'app/model-catalog/whisper-variants.json').read_text(encoding="utf8"))
    choices=[]
    for variant in variants:
        network=copy.deepcopy(whisper_network)
        model_path=f"models/ggml-{variant['name']}.bin"
        network['files'][0].update(relativePath=model_path,expectedSize=variant['bytes'],expectedHash=variant['sha256'])
        network['sources'][0].update(relativePath=model_path,url=f"https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-{variant['name']}.bin")
        vad=json.loads((ROOT/'app/model-catalog/whisper-vad-network.json').read_text(encoding="utf8"))
        network['files']+=vad['files'];network['sources']+=vad['sources']
        choices.append(dict(id=f"windows-whisper-194-{variant['name']}",label=f"Whisper {variant['name']}（多言語・CPU／Vulkan）",description=f"Whisper {variant['name']}（多言語）と発話区間検知用のSilero VADを準備します。文字起こしでは利用可能なGPUを使います。",recipe=dict(schemaVersion=4,manifest=dict(schemaVersion=1,engine='whisper.cpp',engineVersion='v1.9.4',modelName=f"Whisper {variant['name']}",modelVersion='5359861c739e955e79d9a303bcbc70fb988958b1',quantization=None,licenseRef='whisper.cpp / OpenAI Whisper MIT. Notices included. Windows CPU build; quality not evaluated.',target='windows_x86_64',files=network['files']),sources=network['sources'])))
    for choice in upstream:
        if choice['recipe']['manifest']['engine'] not in ('llama.cpp','sherpa-onnx'):
            raise ValueError('unsupported shared model engine')
        choices.append(choice)
    # For the diarization library backend, the "executable" is the library that
    # mon-diarization-helper loads.
    executables={'whisper':'whisper-cli.exe','llama':'llama-completion.exe','sherpa':'sherpa-onnx-offline-speaker-diarization.exe','nemo':'nemo_speech_asr_c.dll'}
    engine_ids={'whisper.cpp':'whisper','llama.cpp':'llama','sherpa-onnx':'sherpa'}
    # App-local VC runtime for upstream llama DLLs: do not depend on a developer
    # machine's global PATH or preinstalled redistributable.
    for name in VC_RUNTIME_FILES:
        dump(redist_files[name],PACKAGE/'llama'/name)
    # Sign before generating hashes: installed bytes must match the recipes.
    for engine in executables:
        for path in sorted((PACKAGE/engine).rglob('*')):
            if path.is_file() and path.suffix.lower() in ('.exe','.dll') and path.name not in (*VC_RUNTIME_FILES, *NEMO_MICROSOFT_DLLS, 'libomp.dll'):
                sign(path)
    def native_files(engine):
        paths=sorted(p for p in (PACKAGE/engine).rglob('*') if p.is_file())
        if engine == 'llama':
            keep=LLAMA_NATIVE_FILES
            paths=[p for p in paths if p.name in keep or p.relative_to(PACKAGE/engine).parts[0]=='notices']
        return paths
    # Create one deterministic TAR of native bytes. Runtime filenames and their
    # compiled hashes are fixed in each recipe generated for this very bundle.
    with tarfile.open(PACKAGE/'runtime.tar','w',format=tarfile.USTAR_FORMAT) as archive:
        for engine in executables:
            for path in native_files(engine):
                if path.is_file():
                    data=path.read_bytes();info=tarfile.TarInfo(path.relative_to(PACKAGE).as_posix());info.size=len(data);info.mode=0o600;info.mtime=0
                    archive.addfile(info,io.BytesIO(data))
    archive=dict(format='tar',expectedSize=(PACKAGE/'runtime.tar').stat().st_size,expectedHash=digest(PACKAGE/'runtime.tar'))
    for engine, name in executables.items():
        path = PACKAGE / engine / name
        if not path.is_file():
            raise ValueError(f'missing native engine {path}')
    for choice in choices:
        recipe=choice['recipe'];manifest=recipe['manifest']
        engine='nemo' if manifest.get('backend',{}).get('id')==NEMO_BACKEND else engine_ids[manifest['engine']]
        members=[(path.relative_to(PACKAGE/engine).as_posix(),path) for path in native_files(engine)]
        if engine=='nemo':
            members+=[(name,PACKAGE/'sherpa'/name) for name in NEMO_SHERPA_DLLS]
        native=[];sources=[]
        for rel,path in members:
            if not path.is_file():
                raise ValueError(f'missing native engine file {path}')
            native.append(dict(relativePath=rel,role='executable' if rel==executables[engine] else 'runtime_library' if rel.endswith('.dll') else 'notice',expectedSize=path.stat().st_size,expectedHash=digest(path)))
            sources.append(dict(relativePath=rel,url=URI,archive=dict(archive,memberPath=path.relative_to(PACKAGE).as_posix())))
        if sum(f['role']=='runtime_library' for f in native)>16:raise ValueError('too many native DLLs for the package contract')
        existing=[(f,s) for f,s in zip(recipe['manifest']['files'],recipe['sources']) if f['relativePath'] not in {n['relativePath'] for n in native}]
        recipe['manifest']['files']=native+[f for f,s in existing];recipe['sources']=sources+[s for f,s in existing]
    (PACKAGE/'catalog.json').write_text(json.dumps(choices,ensure_ascii=False,indent=2)+'\n',encoding='utf8',newline='\n')

def build_helper(name, source, index):
    """Build, sign and pin one app helper executable."""
    helper=PACKAGE/name
    subprocess.run(['rustc','--edition=2021','-C','opt-level=2','-C','panic=abort',
                    str(ROOT/source),'-o',str(helper)],check=True)
    sign(helper)
    (PACKAGE/index).write_text(json.dumps(dict(schemaVersion=1,name=helper.name,
        bytes=helper.stat().st_size,sha256=digest(helper)))+'\n',encoding='utf8',newline='\n')

def build_embedding():
    build_helper('mon-speaker-embedding.exe','probes/speaker-embedding/main.rs','embedding-index.json')

def build_diarization():
    build_helper('mon-diarization-helper.exe','probes/diarization-helper/main.rs','diarization-index.json')

def main():
    global PACKAGE
    if os.name!='nt':raise ValueError('build Windows native runtimes on Windows')
    # A missing/unreadable redist must fail before builds or downloads replace
    # files in a previously usable package.
    redist_files = visual_cpp_runtime_files()
    CACHE.mkdir(parents=True,exist_ok=True)
    published=PACKAGE
    pending=Path(tempfile.mkdtemp(prefix='package-update-',dir=CACHE))
    previous=pending.with_name(pending.name+'-previous')
    PACKAGE=pending
    try:
        build_whisper();upstream_engines()
        verify_unsigned_continuous_vad_libraries(PACKAGE)
        redist_root = visual_cpp_redistributable()
        redist_source = '/'.join(redist_root.parts[-6:])
        catalog(redist_files, redist_source=redist_source);build_embedding();build_diarization()
        import mon_windows_workers
        mon_windows_workers.prepare(package_root=PACKAGE)
        mon_windows_workers.prepare(vulkan=True,package_root=PACKAGE)
        from mon_asr_bundle import append_windows_choices
        append_windows_choices(PACKAGE)
        record_continuous_vad(PACKAGE)
        if published.exists():published.rename(previous)
        try:pending.rename(published)
        except Exception:
            if previous.exists():previous.rename(published)
            raise
        if previous.exists():shutil.rmtree(previous)
    finally:
        PACKAGE=published
        if pending.exists():shutil.rmtree(pending)
    print('Windows native runtime package ready:',published)

if __name__=='__main__':main()
