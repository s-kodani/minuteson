"""Add the transducer ASR choices to the Windows runtime catalog."""
import hashlib
import json
from pathlib import Path, PurePosixPath
import tarfile
# Support both direct CLI execution and file-based release/test imports.
import importlib.util
_catalog_spec = importlib.util.spec_from_file_location("mon_model_catalog", Path(__file__).with_name("mon_model_catalog.py"))
mon_model_catalog = importlib.util.module_from_spec(_catalog_spec)
_catalog_spec.loader.exec_module(mon_model_catalog)

def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()
def append_windows_choices(package):
    """Add the ASR models, which load the sherpa-onnx DLLs of the runtime archive."""
    import copy
    package=Path(package)
    runtime=package/'runtime.tar'
    archive=dict(format='tar',expectedSize=runtime.stat().st_size,expectedHash=digest(runtime))
    native_files=[]
    with tarfile.open(runtime) as original:
        for member in original:
            path=PurePosixPath(member.name)
            if member.isfile() and path.parent==PurePosixPath('sherpa') and path.suffix.lower()=='.dll':
                # ASR installs its DLLs under lib/ while diarization uses the
                # runtime root. Both recipes extract the same signed member.
                with original.extractfile(member) as stream:
                    sha=hashlib.file_digest(stream,'sha256').hexdigest()
                native_files.append((dict(relativePath=f'lib/{path.name}',role='runtime_library',
                                          expectedSize=member.size,expectedHash=sha),member.name))
    if not any(member=='sherpa/sherpa-onnx-c-api.dll' for _,member in native_files):
        raise ValueError('Windows sherpa C API missing')
    windows_uri='mon-bundled://windows-runtime-v1/runtime.tar'
    native_files.sort(key=lambda item:item[0]['relativePath'])
    files=[file for file,_ in native_files]
    sources=[dict(relativePath=file['relativePath'],url=windows_uri,archive=dict(archive,memberPath=member))
             for file,member in native_files]
    choices=json.loads((package/'catalog.json').read_text(encoding='utf8'))
    choices=[c for c in choices if c['recipe']['manifest']['engine']!='asr']
    for template in mon_model_catalog.compile_target('windows_x86_64', 'asr'):
        choice=copy.deepcopy(template);recipe=choice['recipe'];manifest=recipe['manifest']
        pairs=[(f,s) for f,s in zip(manifest['files'],recipe['sources']) if f['role']!='runtime_library']
        manifest['files']=files+[f for f,s in pairs];recipe['sources']=sources+[s for f,s in pairs]
        manifest['backend']['files']['library']='lib/sherpa-onnx-c-api.dll'
        choices.append(choice)
    (package/'catalog.json').write_text(json.dumps(choices,ensure_ascii=False,indent=2)+'\n',encoding='utf8',newline='\n')
