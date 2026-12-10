"""Verify and reuse unsigned Windows runtime packages in GitHub Actions."""
import argparse
import io
import json
import os
from pathlib import Path, PurePosixPath, PureWindowsPath
import re
import subprocess
import tarfile
import tempfile
import time

import mon_windows_preparation as preparation
import mon_windows_runtime as runtime
from mon_store_provenance import certificate_identity, OIDC_ISSUER

CACHE = runtime.ROOT / 'output/ci-windows-runtime'
MARKER = 'recipe-key'
# The reusable workflow that signs, and the main workflows allowed to run it
# with the events each of them publishes from.
PUBLISHER = '.github/workflows/windows-runtime-cache.yml'
PRODUCERS = {
    '.github/workflows/release-build.yml': ('workflow_dispatch',),
    '.github/workflows/desktop-daily.yml': ('schedule', 'workflow_dispatch'),
}
REQUIRED = tuple(name.removeprefix('.cache/windows-runtime/package/') for name in preparation.REQUIRED
                 if name.startswith('.cache/windows-runtime/package/'))


def ordinary_file(path):
    return path.is_file() and path.resolve() == path.absolute()


def stage(package, archive, key):
    for name in REQUIRED:
        if not ordinary_file(package / name):
            raise ValueError(f'Incomplete Windows runtime package: {name}')
    archive.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(archive, 'w', format=tarfile.USTAR_FORMAT) as output:
        value = key.encode('ascii')
        marker = tarfile.TarInfo(MARKER)
        marker.size = len(value)
        output.addfile(marker, io.BytesIO(value))
        for path in sorted(package.rglob('*')):
            if path.resolve() != path.absolute():
                raise ValueError('Runtime cache inputs cannot contain links')
            if path.is_file():
                output.add(path, arcname=path.relative_to(package).as_posix(), recursive=False)


def verify_attestation(archive, bundle, repository, repository_id):
    if not ordinary_file(archive) or not ordinary_file(bundle):
        raise ValueError('Runtime cache archive or attestation bundle is missing')
    # Use the embedded bundle and GitHub CLI trust roots. Pull requests use
    # the same checks as main without an attestation write permission.
    identity = f'https://github.com/{repository}/{PUBLISHER}@refs/heads/main'
    result = subprocess.run([
        'gh', 'attestation', 'verify', str(archive), '--bundle', str(bundle),
        '--repo', repository, '--hostname', 'github.com', '--cert-identity', identity,
        '--cert-oidc-issuer', OIDC_ISSUER, '--source-ref', 'refs/heads/main',
        '--deny-self-hosted-runners', '--format', 'json',
    ], check=True, capture_output=True, timeout=90)
    verified = json.loads(result.stdout)
    if not isinstance(verified, list) or len(verified) != 1:
        raise ValueError('Expected one verified Windows runtime attestation')
    attestation = verified[0]
    certificate = attestation['verificationResult']['signature']['certificate']
    event = certificate['buildTrigger']
    caller = next((path for path, events in PRODUCERS.items() if event in events
                   and certificate['buildConfigURI'] == f'https://github.com/{repository}/{path}@refs/heads/main'), None)
    if caller is None:
        raise ValueError('Unexpected Windows runtime producer')
    certificate_identity(attestation, repository, repository_id, runtime.digest(archive), event,
                         signer=PUBLISHER, config=caller)


def extract_package(archive, pending, key):
    with tarfile.open(archive, 'r:') as source:
        marker = source.next()
        if (marker is None or marker.name != MARKER or not marker.isfile()
                or marker.size != len(key) or source.extractfile(marker).read() != key.encode('ascii')):
            raise ValueError('Attested Windows runtime belongs to a different recipe')
        names = {MARKER}
        for member in iter(source.next, None):
            relative = PurePosixPath(member.name)
            name = relative.as_posix()
            if (not member.isfile() or name != member.name or relative.is_absolute()
                    or any(part in ('.', '..') or not re.fullmatch(r'[A-Za-z0-9_+.-]+', part)
                           or part.endswith('.') or PureWindowsPath(part).is_reserved()
                           for part in relative.parts)
                    or name.casefold() in names):
                raise ValueError('Unexpected member in attested runtime archive')
            names.add(name.casefold())
            source.extract(member, pending, filter='data')
    if any(not ordinary_file(pending / name) for name in REQUIRED):
        raise ValueError('Attested Windows runtime package is incomplete')


def restore(package, archive, bundle, key, repository, repository_id, check_package):
    verify_attestation(archive, bundle, repository, repository_id)
    if package.exists() or package.is_symlink():
        raise ValueError('Runtime restore requires a fresh package destination')
    package.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='runtime-restore-', dir=package.parent) as temporary:
        pending = Path(temporary) / 'package'
        pending.mkdir()
        extract_package(archive, pending, key)
        check_package(pending)
        pending.rename(package)


def check_runtime(package):
    from mon_inference_runtime import verify_whisper_protocol

    runtime.verify_unsigned_continuous_vad_libraries(package)
    verify_whisper_protocol(package / 'workers/whisper/mon-whisper-worker.exe')
    if (Path(os.environ['SystemRoot']) / 'System32/vulkan-1.dll').is_file():
        verify_whisper_protocol(package / 'workers/mon-whisper-vulkan-worker.exe')
    runtime.record_continuous_vad(package, verify_only=True)


def prepare(key, archive, bundle):
    started = time.monotonic()
    status = 'built'
    if os.environ.get('MON_WINDOWS_RUNTIME_CACHE_HIT') == 'true':
        try:
            restore(runtime.PACKAGE, archive, bundle, key, os.environ['GITHUB_REPOSITORY'],
                    os.environ['GITHUB_REPOSITORY_ID'], check_runtime)
            status = 'verified'
        except (OSError, ValueError, KeyError, TypeError, AttributeError,
                subprocess.SubprocessError, tarfile.TarError) as error:
            print(f'Windows runtime cache rejected ({type(error).__name__}); building from the recipe.', flush=True)
    if status == 'built':
        runtime.main()
    with Path(os.environ['GITHUB_OUTPUT']).open('a', encoding='utf8') as output:
        output.write(f'runtime-cache={status}\n')
    print(f'Windows runtime preparation: {status}, {time.monotonic() - started:.2f}s', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('operation', choices=('prepare', 'stage'))
    parser.add_argument('key')
    args = parser.parse_args()
    if (os.environ.get('GITHUB_ACTIONS') != 'true'
            or os.environ.get('MON_WINDOWS_RELEASE_SIGNING', '0') != '0'
            or not re.fullmatch(r'windows-runtime-package-v1-[0-9a-f]{64}', args.key)):
        parser.error('Expected an unsigned Actions build and a Windows runtime recipe key')
    archive = CACHE / (args.key + '.tar')
    if args.operation == 'stage':
        stage(runtime.PACKAGE, archive, args.key)
    else:
        prepare(args.key, archive, CACHE / 'attestation.jsonl')


if __name__ == '__main__':
    main()
