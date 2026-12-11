"""Build Windows resident v1 workers from the same fixed engine sources as Mac.
Protocol-2 CLI paths still require the exact bytes recorded by saved jobs.
Additional source bytes share the parity download budget and SHA ledger.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import mon_inference_runtime as shared
import mon_windows_runtime as runtime
from mon_windows_parity_assets import Fetch

ROOT=Path(__file__).resolve().parents[1]
CACHE=ROOT/'.cache/windows-runtime'
OPTIONS=['-DGGML_NATIVE=OFF','-DGGML_OPENMP=OFF','-DCMAKE_CXX_FLAGS=/utf-8 /EHsc']
# The CPU backends that GGML_CPU_ALL_VARIANTS builds. At run time ggml loads the
# best one the processor supports; x64 needs no AVX.
CPU_VARIANTS=('x64','sse42','sandybridge','haswell','skylakex','cannonlake','cascadelake','icelake','alderlake')
# The engines whose workers load DLLs, with the DLLs besides ggml's. Each gets
# a folder of its own because their ggml DLLs share names but not contents.
ENGINE_LIBRARIES={'whisper':('whisper.dll',),'llama':('llama.dll','llama-common.dll')}
# The one DLL that only the Vulkan worker loads; it shares all the others with
# the CPU worker in the same folder.
VULKAN_LIBRARY='ggml-vulkan.dll'
WINDOWS_MARKER='# MON Windows UTF-8 and long native paths'

def cmake_options(vulkan):
    # Backends loaded at run time need shared libraries, and one C runtime that
    # the executable and those libraries share. The Vulkan build is the same
    # build with that backend added.
    return OPTIONS+['-DBUILD_SHARED_LIBS=ON','-DGGML_BACKEND_DL=ON','-DGGML_CPU_ALL_VARIANTS=ON',
        '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL',f"-DGGML_VULKAN={'ON' if vulkan else 'OFF'}"]

def vulkan_worker(name):
    return name.replace('-worker','-vulkan-worker')

def built_libraries(engine):
    return (*ENGINE_LIBRARIES[engine],'ggml.dll','ggml-base.dll',*(f'ggml-cpu-{name}.dll' for name in CPU_VARIANTS))

def worker_folder(package,engine):
    return package/engine if engine in ENGINE_LIBRARIES else package

def windows_cmake(text):
    """Appends the Windows settings of the worker targets, replacing an earlier copy."""
    block='\n'+WINDOWS_MARKER+'\nif(WIN32)\n'
    for target in shared.NAMES.values():
        block+=f'  if(TARGET {target})\n    target_link_options({target} PRIVATE "/MANIFESTINPUT:${{CMAKE_CURRENT_SOURCE_DIR}}/mon/windows.manifest")\n  endif()\n'
    # These two load sherpa-onnx at run time and ship no DLLs of their own, so
    # they keep the C runtime inside the executable.
    for target in (shared.NAMES['sherpa'],shared.NAMES['asr-transducer']):
        block+=f'  if(TARGET {target})\n    set_property(TARGET {target} PROPERTY MSVC_RUNTIME_LIBRARY MultiThreaded)\n  endif()\n'
    return text.split('\n'+WINDOWS_MARKER)[0]+block+'endif()\n'

def package_libraries(built,folder,engine):
    """Fills an engine's folder with the DLLs of the CPU build and the C runtime."""
    if folder.exists():shutil.rmtree(folder)
    folder.mkdir(parents=True)
    for name in built_libraries(engine):
        shutil.copyfile(built/name,folder/name)
        runtime.sign(folder/name)
    # Microsoft's files keep their own signatures.
    for name,data in runtime.visual_cpp_runtime_files().items():
        runtime.dump(data,folder/name)

def sync_worker_sources(source, destination):
    """Keep cached compiler inputs' mtimes when a checkout has identical bytes."""
    if source.resolve() != source.absolute() or destination.resolve() != destination.absolute():
        raise ValueError('worker source directories must not contain links')
    destination.mkdir(parents=True, exist_ok=True)
    preserved = {'json.hpp', 'c-api.h', '.patched', *(name for name, _, _ in shared.ONNXRUNTIME_HEADERS)}
    wanted = set()
    for path in source.rglob('*'):
        if path.is_symlink():
            raise ValueError('worker source must not be a link')
        if not path.is_file():
            continue
        relative = path.relative_to(source)
        wanted.add(relative.as_posix())
        target = destination / relative
        if target.is_symlink():
            raise ValueError('cached worker source must not be a link')
        if target.is_file() and target.read_bytes() == path.read_bytes():
            continue
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, target)
    # The destination contains only copied worker inputs, the upstream headers
    # and the patch marker. Removed inputs must not linger.
    for path in sorted(destination.rglob('*'), reverse=True):
        relative = path.relative_to(destination).as_posix()
        if path.is_symlink():
            raise ValueError('cached worker source must not be a link')
        if path.is_file() and relative not in wanted | preserved:
            path.unlink()
        elif path.is_dir() and not any(path.iterdir()):
            path.rmdir()

def write_nlohmann_notice(package, header):
    license_text=(ROOT/'third-party/notices/spdx-MIT-template.txt').read_text(encoding='utf8').replace('<year> <copyright holders>','2013 - 2025 Niels Lohmann')
    # This is a cross-platform, SHA-bound disclosure, including its LF bytes.
    (package/'nlohmann-MIT.txt').write_text(header+'\n'+license_text,encoding='utf8',newline='\n')

def extract(archive,target):
    if not (target/'.complete').exists():
        with tarfile.open(archive) as source:
            members=source.getmembers()
            if len(members)>40000 or sum(m.size for m in members)>512*1024*1024:raise ValueError('source expansion exceeds limit')
            if any(not(m.isfile() or m.isdir()) or '..' in Path(m.name).parts or Path(m.name).is_absolute() for m in members):raise ValueError('unsafe source member')
            selected=[]
            for member in members:
                parts=Path(member.name).parts[1:]
                # Mobile applications are unrelated to the CLI worker and
                # exceed legacy Windows extraction path limits.
                if len(parts)>1 and parts[0]=='examples' and parts[1].startswith(('whisper.android','whisper.objc','whisper.swift','whisper.wasm')):continue
                # The disabled llama tools UI also contains paths over MAX_PATH.
                if parts[:1]==('ui',) or parts[:2]==('tools','ui'):continue
                member.name=str(Path('tree',*parts))
                selected.append(member)
            source.extractall(target,members=selected,filter='data')
        (target/'.complete').write_text('verified source\n',encoding='utf8')
    return target/'tree'

def file_record(path):
    return dict(bytes=path.stat().st_size, sha256=runtime.digest(path))

def worker_index(package, vulkan):
    index = []
    for engine, name in shared.NAMES.items():
        folder = worker_folder(package, engine)
        primary = folder / (name + '.exe')
        item = dict(protocol=1, engine=engine, name=primary.name, **file_record(primary))
        if engine in ENGINE_LIBRARIES:
            shared_libraries = {*built_libraries(engine), *runtime.VC_RUNTIME_FILES}
            expected = shared_libraries | ({VULKAN_LIBRARY} if vulkan else set())
            found = {path.name for path in folder.glob('*.dll')}
            if found != expected:
                raise ValueError(f'{engine} worker libraries differ: missing {sorted(expected - found)}, '
                                 f'unexpected {sorted(found - expected)}')
            item['libraries'] = {library: file_record(folder / library) for library in sorted(shared_libraries)}
        if engine == 'whisper':
            item['whisperWholeInput'] = shared.WHISPER_WHOLE_INPUT_PROTOCOL
        if vulkan and engine in ENGINE_LIBRARIES:
            accelerated = folder / (vulkan_worker(name) + '.exe')
            item['gpu'] = dict(name=accelerated.name, **file_record(accelerated),
                               libraries={VULKAN_LIBRARY: file_record(folder / VULKAN_LIBRARY)})
            # MON tells the running CPU and Vulkan workers apart by their hashes.
            if item['gpu']['sha256'] == item['sha256']:
                raise ValueError(f'{engine} CPU and Vulkan workers have the same bytes')
            if engine == 'whisper':
                item['gpu']['whisperWholeInput'] = shared.WHISPER_WHOLE_INPUT_PROTOCOL
        index.append(item)
    return index

def prepare(vulkan=False, jobs=4, package_root=None):
    if not isinstance(jobs,int) or not 1 <= jobs <= 64:raise ValueError('worker build jobs must be between 1 and 64')
    if vulkan:
        from mon_windows_vulkan_sdk import prepare as sdk
        sdk_root=sdk();os.environ['VULKAN_SDK']=str(sdk_root)
        os.environ['PATH']=str(sdk_root/'Bin')+os.pathsep+os.environ['PATH']
    fetch=Fetch(30*1024**3)
    definition=json.loads((ROOT/'app/model-catalog/whisper-runtime-build.json').read_text(encoding='utf8'))
    whisper=fetch.acquire(definition['sourceUrl'],definition['sourceBytes'],definition['sourceSha256'])
    llama=fetch.acquire(f'https://codeload.github.com/ggml-org/llama.cpp/tar.gz/{shared.LLAMA_COMMIT}',shared.LLAMA_BYTES,shared.LLAMA_SHA)
    header=fetch.acquire(f'https://raw.githubusercontent.com/k2-fsa/sherpa-onnx/{shared.SHERPA_COMMIT}/sherpa-onnx/c-api/c-api.h',167657,shared.HEADER_SHA)
    onnxruntime_headers={name:fetch.acquire(shared.onnxruntime_header_url(name),size,sha) for name,size,sha in shared.ONNXRUNTIME_HEADERS}
    onnxruntime_license=fetch.acquire(shared.onnxruntime_url('LICENSE'),shared.ONNXRUNTIME_LICENSE_BYTES,shared.ONNXRUNTIME_LICENSE_SHA)
    digest=hashlib.sha256(Path(__file__).read_bytes()+Path(shared.__file__).read_bytes())
    for path in sorted((ROOT/'probes/inference-worker').iterdir()):
        if path.is_file():digest.update(path.name.encode()+path.read_bytes())
    stamp=digest.hexdigest()[:16]
    source_stamp=hashlib.sha256(Path(shared.__file__).read_bytes()+definition['sourceSha256'].encode()
        +shared.LLAMA_SHA.encode()+shared.HEADER_SHA.encode()
        +hashlib.sha256((ROOT/'.cache/windows-capture-headers/json.hpp').read_bytes()).digest()).hexdigest()[:12]
    roots={}
    for engine,archive in [('whisper',whisper),('llama',llama)]:
        source=extract(archive,CACHE/f'workers-source-{source_stamp}'/engine)
        if not (source/'mon/.patched').exists():
            sync_worker_sources(ROOT/'probes/inference-worker',source/'mon')
            shutil.copyfile(ROOT/'.cache/windows-capture-headers/json.hpp',source/'mon/json.hpp')
            shutil.copyfile(header,source/'mon/c-api.h')
            for name,downloaded in onnxruntime_headers.items():shutil.copyfile(downloaded,source/'mon'/name)
            (shared.patch_whisper if engine=='whisper' else shared.patch_llama)(source)
            (source/'mon/.patched').write_text(source_stamp,encoding='utf8')
        sync_worker_sources(ROOT/'probes/inference-worker',source/'mon')
        cmake=source/'CMakeLists.txt'
        text=cmake.read_text(encoding='utf8')
        if windows_cmake(text)!=text:cmake.write_text(windows_cmake(text),encoding='utf8')
        roots[engine]=source
    package=(runtime.PACKAGE if package_root is None else Path(package_root))/'workers';package.mkdir(parents=True,exist_ok=True)
    if vulkan:
        shutil.copyfile(sdk_root/'Licenses/LICENSE.txt',package/'Vulkan-SDK-LICENSE.txt')
        (package/'Vulkan-Headers-LICENSE.txt').write_bytes(b'Copyright 2014-2025 The Khronos Group Inc.\nVulkan SDK 1.4.328.1 headers (Apache-2.0).\n\n'+(ROOT/'third-party/notices/defmt-LICENSE-APACHE.txt').read_bytes())
    for engine,source in roots.items():
        # 短い場所に置き、MSBuild の中間ファイルが MAX_PATH を超えないようにする。
        build=ROOT/'.cache'/(('vk' if vulkan else 'cp')+engine[0]+'-'+source_stamp[:6])
        options=cmake_options(vulkan)
        if vulkan:
            # MSBuild のコンパイラー検査が MAX_PATH を超えないようにする。
            vulkan_cmake = source / 'ggml/src/ggml-vulkan/CMakeLists.txt'
            text = vulkan_cmake.read_text(encoding='utf8')
            shader_project = '    ExternalProject_Add(\n        vulkan-shaders-gen\n'
            short_build = '        BINARY_DIR "${CMAKE_BINARY_DIR}/vsg"\n'
            if shader_project + short_build not in text:
                vulkan_cmake.write_text(
                    shared.replace(text, shader_project, shader_project + short_build),
                    encoding='utf8',
                )
        if engine=='whisper':options+=['-DWHISPER_BUILD_TESTS=OFF','-DWHISPER_BUILD_EXAMPLES=ON']
        else:options+=['-DLLAMA_BUILD_COMMON=ON','-DLLAMA_BUILD_TESTS=OFF','-DLLAMA_BUILD_TOOLS=OFF','-DLLAMA_BUILD_EXAMPLES=OFF','-DLLAMA_BUILD_APP=OFF','-DLLAMA_BUILD_MTMD=OFF','-DLLAMA_OPENSSL=OFF']
        subprocess.run(['cmake','-S',str(source),'-B',str(build),'-G','Visual Studio 17 2022','-A','x64',*options],check=True)
        targets=[shared.NAMES[engine]]+([shared.NAMES['sherpa'], shared.NAMES['asr-transducer']] if engine=='llama' and not vulkan else [])
        subprocess.run(['cmake','--build',str(build),'--config','Release','--target',*targets,'--parallel',str(jobs)],check=True)
        for name in targets:
            candidates=list(build.rglob(name+'.exe'));candidates=[p for p in candidates if p.parent.name=='Release']
            if len(candidates)!=1:raise ValueError('worker output missing or ambiguous')
            output=vulkan_worker(name) if vulkan else name
            folder=package
            if name==shared.NAMES[engine]:
                folder=worker_folder(package,engine)
                if vulkan:
                    # Beside the CPU worker, whose other DLLs it shares.
                    shutil.copyfile(candidates[0].parent/VULKAN_LIBRARY,folder/VULKAN_LIBRARY)
                    runtime.sign(folder/VULKAN_LIBRARY)
                else:
                    package_libraries(candidates[0].parent,folder,engine)
                # Earlier builds put this worker beside the others.
                (package/(output+'.exe')).unlink(missing_ok=True)
            binary=folder/(output+'.exe')
            shutil.copyfile(candidates[0],binary)
            runtime.sign(binary)
    # The Vulkan-only entry point reuses the packaged CPU worker. Check its
    # actual bytes before advertising a capability for either package build.
    shared.verify_whisper_protocol(worker_folder(package,'whisper')/'mon-whisper-worker.exe')
    # Only ggml-vulkan.dll needs the system's Vulkan loader, so the worker also
    # starts on a build host without one.
    if vulkan:
        shared.verify_whisper_protocol(worker_folder(package,'whisper')/'mon-whisper-vulkan-worker.exe')
    index=worker_index(package,vulkan)
    (package/'runtime-index.json').write_text(json.dumps(index,indent=2)+'\n',encoding='utf8')
    (package/('build-info-vulkan.json' if vulkan else 'build-info.json')).write_text(json.dumps(dict(recipeSha256=stamp,whisperSource=definition['sourceSha256'],llamaCommit=shared.LLAMA_COMMIT,sherpaCommit=shared.SHERPA_COMMIT,onnxruntimeCommit=shared.ONNXRUNTIME_COMMIT,vulkan=vulkan,protocol=1),indent=2)+'\n',encoding='utf8')
    for engine,source in roots.items():shutil.copyfile(source/'LICENSE',package/(engine+'-MIT.txt'))
    header=(roots['llama']/'vendor/nlohmann/json.hpp').read_text(encoding='utf8').split('#ifndef')[0]
    write_nlohmann_notice(package,header)
    shutil.copyfile(onnxruntime_license,package/'onnxruntime-MIT.txt')
    print('Windows resident workers ready',package,flush=True)

if __name__=='__main__':
    import argparse
    parser=argparse.ArgumentParser();parser.add_argument('--vulkan',action='store_true');parser.add_argument('--jobs',type=int,default=int(os.environ.get('MON_WINDOWS_WORKER_JOBS','4')));args=parser.parse_args();prepare(args.vulkan,args.jobs)
