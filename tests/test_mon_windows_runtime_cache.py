import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
try:
    import mon_windows_runtime_cache as cache
finally:
    sys.path.pop(0)


class WindowsRuntimeCacheTests(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.root = Path(workspace.name).resolve()
        self.key = 'windows-runtime-package-v1-' + '1' * 64
        self.archive = self.root / (self.key + '.tar')
        self.bundle = self.root / 'attestation.jsonl'
        self.bundle.write_text('{}', encoding='utf8')
        self.package = self.root / 'restored' / 'package'
        self.repository = 'owner/project'
        self.repository_id = '12345'
        original = self.root / 'original'
        for name in cache.REQUIRED:
            path = original / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(name.encode('utf8'))
        cache.stage(original, self.archive, self.key)

    def attestation(self):
        url = f'https://github.com/{self.repository}'
        workflow = f'{url}/{cache.WORKFLOW}@refs/heads/main'
        sha = 'a' * 40
        certificate = {
            'issuer': cache.OIDC_ISSUER, 'subjectAlternativeName': workflow,
            'buildSignerURI': workflow, 'buildConfigURI': workflow, 'sourceRepositoryURI': url,
            'sourceRepositoryIdentifier': self.repository_id, 'sourceRepositoryRef': 'refs/heads/main',
            'buildTrigger': 'push', 'sourceRepositoryDigest': sha, 'buildSignerDigest': sha,
            'buildConfigDigest': sha, 'runInvocationURI': f'{url}/actions/runs/12/attempts/1',
        }
        statement = {'predicateType': 'https://slsa.dev/provenance/v1',
                     'subject': [{'digest': {'sha256': cache.runtime.digest(self.archive)}}]}
        return subprocess.CompletedProcess([], 0, json.dumps([{'verificationResult': {
            'signature': {'certificate': certificate}, 'statement': statement,
        }}]).encode('utf8'))

    def test_pr_can_reuse_main_package_without_build_or_write_permissions(self):
        output = self.root / 'step-output'
        with (
            patch.dict('os.environ', {
                'GITHUB_EVENT_NAME': 'pull_request', 'GITHUB_REPOSITORY': self.repository,
                'GITHUB_REPOSITORY_ID': self.repository_id, 'GITHUB_OUTPUT': str(output),
                'MON_WINDOWS_RUNTIME_CACHE_HIT': 'true',
            }),
            patch.object(cache.runtime, 'PACKAGE', self.package),
            patch.object(cache.subprocess, 'run', return_value=self.attestation()) as verify,
            patch.object(cache.runtime, 'main') as build,
            patch.object(cache, 'check_runtime') as smoke,
        ):
            cache.prepare(self.key, self.archive, self.bundle)
        command = verify.call_args.args[0]
        self.assertEqual(command[:3], ['gh', 'attestation', 'verify'])
        self.assertIn('refs/heads/main', command)
        self.assertIn('--deny-self-hosted-runners', command)
        self.assertIn('--bundle', command)
        self.assertEqual(output.read_text(encoding='utf8'), 'runtime-cache=verified\n')
        self.assertEqual((self.package / 'catalog.json').read_bytes(), b'catalog.json')
        smoke.assert_called_once()
        build.assert_not_called()

    def test_wrong_recipe_hash_or_repository_does_not_publish_or_execute_package(self):
        attestation = self.attestation()
        wrong_key = 'windows-runtime-package-v1-' + '2' * 64
        with (
            patch.object(cache.subprocess, 'run', return_value=attestation),
            patch.object(cache, 'check_runtime') as smoke,
        ):
            with self.assertRaisesRegex(ValueError, 'different recipe'):
                cache.restore(self.package, self.archive, self.bundle, wrong_key, self.repository,
                              self.repository_id, smoke)
            with self.assertRaises(ValueError):
                cache.restore(self.package, self.archive, self.bundle, self.key, self.repository, '67890', smoke)
            with self.archive.open('ab') as stream:
                stream.write(b'tampered')
            with self.assertRaises(ValueError):
                cache.restore(self.package, self.archive, self.bundle, self.key, self.repository,
                              self.repository_id, smoke)
        self.assertFalse(self.package.exists())
        smoke.assert_not_called()

    def test_miss_or_verification_error_runs_regular_build(self):
        for hit in ('false', 'true'):
            with (
                self.subTest(hit=hit),
                patch.dict('os.environ', {
                    'GITHUB_REPOSITORY': self.repository, 'GITHUB_REPOSITORY_ID': self.repository_id,
                    'MON_WINDOWS_RUNTIME_CACHE_HIT': hit, 'GITHUB_OUTPUT': str(self.root / hit),
                }),
                patch.object(cache, 'restore', side_effect=ValueError('invalid cache')) as restore,
                patch.object(cache.runtime, 'main') as build,
            ):
                cache.prepare(self.key, self.archive, self.bundle)
                self.assertEqual(restore.call_count, int(hit == 'true'))
                build.assert_called_once_with()
                self.assertEqual((self.root / hit).read_text(encoding='utf8'), 'runtime-cache=built\n')
