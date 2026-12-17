import hashlib
import io
import http.client
import json
from pathlib import Path
import stat
import sys
import subprocess
import tarfile
import socket
import ssl
import tempfile
import unittest
import urllib.error
from types import SimpleNamespace
from unittest.mock import Mock, patch

ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/'tools'))
import mon_windows_parity_assets as assets
import mon_llama_runtime_check as native


class NativeOutputTests(unittest.TestCase):
    def test_only_exact_json_booleans_and_existing_end_marker_are_accepted(self):
        for expected in (True, False):
            for suffix in ('', '\n', '\n[end of text]\n'):
                path = Mock()
                path.read_text.return_value = '  ' + json.dumps({'ok': expected}) + suffix
                native.result(path, expected)
            for value in (1, 0, 1.0, None, 'true', [], {}, not expected):
                path = Mock()
                path.read_text.return_value = json.dumps({'ok': value})
                with self.subTest(expected=expected, value=value), self.assertRaises(ValueError):
                    native.result(path, expected)
        for raw in ('{}', '{"ok":true,"extra":0}', 'true', '{"ok":true} trailing'):
            path = Mock()
            path.read_text.return_value = raw
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                native.result(path, True)

    def test_direct_and_all_three_resident_results_are_required(self):
        # Both the cold-start run and the three-request run go through the worker.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            model = root / 'model.gguf'; model.write_bytes(b'synthetic')
            choice = dict(id='llama-b11533-qwen3-4b-q4km', recipe=dict(manifest=dict(
                engineVersion='b12658', files=[dict(role='llm', expectedHash='model-sha')])) )
            runs = []
            def run(arguments, **kwargs):
                requests = [json.loads(row) for row in kwargs['input'].splitlines()]
                infer = [request for request in requests if request['op'] == 'infer']
                runs.append([request['id'] for request in infer])
                self.assertEqual(requests[0]['op'], 'init')
                self.assertEqual(requests[-1]['op'], 'shutdown')
                self.assertEqual(arguments[-2:], [str(root / 'worker'), '--mon-resident-v1'])
                expected = (True,) if len(runs) == 1 else (True, False, True)
                for request, ok in zip(infer, expected):
                    (Path(request['directory']) / 'result.json').write_text(json.dumps({'ok': ok}))
                return subprocess.CompletedProcess(arguments, 0, stdout=b'\n'.join(
                    json.dumps({'id': request['id'], 'op': 'done'}).encode() for request in infer),
                    stderr=b'  4096  maximum resident set size\n')
            with patch.object(native, 'prepare', return_value=(None, model)), \
                    patch.object(native.subprocess, 'run', side_effect=run):
                report = native.check(choice, root, None, None, root / 'worker', False)
            self.assertEqual(runs, [[2], [2, 3, 4]])
            self.assertEqual(report['engineVersion'], 'b12658')
            self.assertEqual(report['modelSha256'], 'model-sha')
            self.assertGreaterEqual(report['directSeconds'], 0)
            self.assertGreaterEqual(report['residentThreeRequestsSeconds'], 0)


class AcquisitionTimingTests(unittest.TestCase):
    def test_download_and_hash_measurements_preserve_the_budget_and_verified_bytes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            data = b'synthetic model'
            digest = hashlib.sha256(data).hexdigest()
            fetch = assets.Fetch(100, base=root)
            with patch.object(assets.urllib.request, 'urlopen', return_value=io.BytesIO(data)), \
                    patch.object(assets.time, 'monotonic', side_effect=[10.0, 12.0, 20.0, 23.0]):
                path = fetch.acquire('https://example.invalid/model', len(data), digest)
            self.assertEqual(path.read_bytes(), data)
            self.assertEqual(fetch.ledger['downloadedBytes'], len(data))
            self.assertEqual(fetch.ledger['attempts'][0]['state'], 'verified')
            self.assertEqual(fetch.timings['downloadSeconds'], 2.0)
            self.assertEqual(fetch.timings['verificationSeconds'], 3.0)
            downloaded = fetch.timings['downloadSeconds']
            with patch.object(assets.urllib.request, 'urlopen', side_effect=AssertionError('unexpected network')):
                self.assertEqual(fetch.acquire('https://example.invalid/model', len(data), digest), path)
            self.assertEqual(fetch.timings['downloadSeconds'], downloaded)

    def test_interrupted_download_retains_attempt_bytes_and_elapsed_time(self):
        with tempfile.TemporaryDirectory() as temporary:
            fetch = assets.Fetch(100, base=Path(temporary))
            response = Mock()
            response.__enter__ = Mock(return_value=response)
            response.__exit__ = Mock(return_value=False)
            response.read.side_effect = [b'part', OSError('disk failure')]
            with patch.object(assets.urllib.request, 'urlopen', return_value=response), \
                    patch.object(assets.time, 'monotonic', side_effect=[10.0, 12.0]), \
                    self.assertRaisesRegex(OSError, 'disk failure'):
                fetch.acquire('https://example.invalid/model', 20, '0' * 64)
            self.assertEqual(fetch.ledger['downloadedBytes'], 4)
            self.assertEqual(fetch.ledger['attempts'][0]['state'], 'failed')
            self.assertEqual(fetch.timings['downloadSeconds'], 2.0)


class BrokenResponse(io.BytesIO):
    """Delivers its bytes (honouring the read size), then loses the connection."""
    def __init__(self, data, error):
        super().__init__(data)
        self.error = error

    def read(self, size=-1):
        data = super().read(size)
        if not data:
            raise self.error
        return data


def broken_response(data, error):
    return BrokenResponse(data, error)


class AcquisitionRetryTests(unittest.TestCase):
    URL = 'https://example.invalid/model'
    DATA = b'synthetic model'
    DIGEST = hashlib.sha256(DATA).hexdigest()

    def fetch(self, root, budget=1000, delays=(5, 15, 45)):
        self.sleeps = []
        return assets.Fetch(budget, base=root, retry_delays=delays, sleep=self.sleeps.append)

    def test_each_transient_failure_is_retried_until_the_input_verifies(self):
        failures = (
            urllib.error.URLError(socket.gaierror(8, 'nodename nor servname provided, or not known')),
            urllib.error.URLError(OSError(101, 'Network is unreachable')),
            urllib.error.HTTPError(self.URL, 503, 'Service Unavailable', {}, None),
            urllib.error.HTTPError(self.URL, 429, 'Too Many Requests', {}, None),
            TimeoutError('timed out'),
            ConnectionResetError('reset'),
            http.client.RemoteDisconnected('closed'),
        )
        for failure in failures:
            with self.subTest(failure=repr(failure)), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                fetch = self.fetch(root)
                with patch.object(assets.urllib.request, 'urlopen',
                                  side_effect=[failure, io.BytesIO(self.DATA)]) as opened:
                    path = fetch.acquire(self.URL, len(self.DATA), self.DIGEST)
                self.assertEqual(opened.call_count, 2)
                self.assertEqual(self.sleeps, [5])
                self.assertEqual(path.read_bytes(), self.DATA)
                self.assertEqual([a['state'] for a in fetch.ledger['attempts']], ['failed', 'verified'])
                self.assertFalse(path.with_suffix('.partial').exists())

    def test_a_connection_lost_midway_restarts_from_empty_and_counts_every_byte(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fetch = self.fetch(root)
            dropped = broken_response(b'synthetic', http.client.IncompleteRead(b'', 6))
            with patch.object(assets.urllib.request, 'urlopen', side_effect=[dropped, io.BytesIO(self.DATA)]):
                path = fetch.acquire(self.URL, len(self.DATA), self.DIGEST)
            self.assertEqual(path.read_bytes(), self.DATA)
            self.assertEqual(fetch.ledger['downloadedBytes'], 9 + len(self.DATA))
            saved = json.loads((root / 'download-ledger.json').read_text())
            self.assertEqual(saved['downloadedBytes'], 9 + len(self.DATA))
            self.assertEqual([a['receivedBytes'] for a in saved['attempts']], [9, len(self.DATA)])
            self.assertEqual([a['state'] for a in saved['attempts']], ['failed', 'verified'])
            self.assertFalse(list(root.rglob('*.pending')))

    def test_retries_stop_at_the_limit_and_raise_the_last_error(self):
        with tempfile.TemporaryDirectory() as temporary:
            fetch = self.fetch(Path(temporary))
            error = urllib.error.URLError(socket.gaierror(8, 'nodename nor servname provided, or not known'))
            with patch.object(assets.urllib.request, 'urlopen', side_effect=error) as opened, \
                    self.assertRaises(urllib.error.URLError):
                fetch.acquire(self.URL, len(self.DATA), self.DIGEST)
            self.assertEqual(opened.call_count, 4)
            self.assertEqual(self.sleeps, [5, 15, 45])
            self.assertEqual([a['state'] for a in fetch.ledger['attempts']], ['failed'] * 4)

    def test_failures_that_retrying_cannot_fix_are_raised_at_once(self):
        permanent = (
            urllib.error.HTTPError(self.URL, 404, 'Not Found', {}, None),
            urllib.error.HTTPError(self.URL, 403, 'Forbidden', {}, None),
            urllib.error.URLError(ssl.SSLCertVerificationError('certificate verify failed')),
            ssl.SSLCertVerificationError('certificate verify failed'),
            OSError(28, 'No space left on device'),
            PermissionError('denied'),
        )
        for failure in permanent:
            with self.subTest(failure=repr(failure)), tempfile.TemporaryDirectory() as temporary:
                fetch = self.fetch(Path(temporary))
                with patch.object(assets.urllib.request, 'urlopen', side_effect=failure) as opened, \
                        self.assertRaises(type(failure)):
                    fetch.acquire(self.URL, len(self.DATA), self.DIGEST)
                self.assertEqual(opened.call_count, 1)
                self.assertEqual(self.sleeps, [])

    def test_checksum_size_and_budget_failures_are_never_retried(self):
        cases = (
            ('checksum', io.BytesIO(b'tampered bytes'), len(b'tampered bytes'), self.DIGEST, 1000, 'checksum mismatch'),
            ('short', io.BytesIO(b'short'), len(self.DATA), self.DIGEST, 1000, 'checksum mismatch'),
            ('oversize', io.BytesIO(self.DATA + b'extra'), len(self.DATA), self.DIGEST, 1000, 'expected size'),
            ('budget', io.BytesIO(self.DATA), len(self.DATA), self.DIGEST, 4, 'budget exhausted'),
        )
        for name, body, size, digest, budget, message in cases:
            with self.subTest(name), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                fetch = self.fetch(root, budget)
                with patch.object(assets.urllib.request, 'urlopen', return_value=body) as opened, \
                        self.assertRaisesRegex(ValueError, message):
                    fetch.acquire(self.URL, size, digest)
                self.assertEqual(opened.call_count, 1)
                self.assertEqual(self.sleeps, [])
                self.assertFalse((root / 'assets' / digest).exists())
                self.assertEqual(fetch.ledger['attempts'][0]['state'], 'failed')

    def test_a_plain_http_url_is_rejected_before_any_request(self):
        with tempfile.TemporaryDirectory() as temporary:
            fetch = self.fetch(Path(temporary))
            with patch.object(assets.urllib.request, 'urlopen') as opened, self.assertRaisesRegex(ValueError, 'HTTPS'):
                fetch.acquire('http://example.invalid/model', len(self.DATA), self.DIGEST)
            opened.assert_not_called()
            self.assertEqual(fetch.ledger['attempts'], [])

    def test_retries_share_the_one_budget_and_stop_when_it_is_used_up(self):
        with tempfile.TemporaryDirectory() as temporary:
            fetch = self.fetch(Path(temporary), budget=12)
            responses = [broken_response(b'12345678', ConnectionResetError('reset')) for _ in range(2)]
            with patch.object(assets.urllib.request, 'urlopen', side_effect=responses), \
                    self.assertRaisesRegex(ValueError, 'budget exhausted'):
                fetch.acquire(self.URL, len(self.DATA), self.DIGEST)
            self.assertEqual(fetch.ledger['downloadedBytes'], 12)
            self.assertEqual(self.sleeps, [5])

    def test_a_verified_download_is_reused_without_a_request_or_wait(self):
        with tempfile.TemporaryDirectory() as temporary:
            fetch = self.fetch(Path(temporary))
            with patch.object(assets.urllib.request, 'urlopen', return_value=io.BytesIO(self.DATA)):
                path = fetch.acquire(self.URL, len(self.DATA), self.DIGEST)
            with patch.object(assets.urllib.request, 'urlopen', side_effect=AssertionError('unexpected network')):
                self.assertEqual(fetch.acquire(self.URL, len(self.DATA), self.DIGEST), path)
            self.assertEqual(self.sleeps, [])

    def test_the_default_wait_is_bounded(self):
        self.assertEqual(assets.RETRY_DELAYS, (5, 15, 45))
        self.assertLessEqual(sum(assets.RETRY_DELAYS), 120)


class NativeArchiveTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.archive = self.root / 'runtime.tar'
        self.weights = self.root / 'weights.gguf'
        self.weights.write_bytes(b'synthetic model')
        self.payloads = {'bin/program': b'program bytes', 'lib/runtime.dll': b'runtime bytes'}
        self.make_archive()
        self.destination = self.root / 'extracted'
        self.destination.mkdir()

    def make_archive(self, link=False):
        with tarfile.open(self.archive, 'w') as archive:
            for index, (name, payload) in enumerate(self.payloads.items()):
                member = tarfile.TarInfo(name)
                if link and index == 0:
                    member.type = tarfile.SYMTYPE
                    member.linkname = '../outside'
                else:
                    member.size = len(payload)
                archive.addfile(member, None if member.issym() else io.BytesIO(payload))

    def choice(self):
        archive = dict(expectedSize=self.archive.stat().st_size,
                       expectedHash=hashlib.sha256(self.archive.read_bytes()).hexdigest())
        files = []
        sources = []
        for index, (name, payload) in enumerate(self.payloads.items()):
            files.append(dict(role='executable' if index == 0 else 'runtime_library',
                              relativePath=name, expectedSize=len(payload),
                              expectedHash=hashlib.sha256(payload).hexdigest()))
            sources.append(dict(url='https://example.invalid/runtime.tar',
                                archive={**archive, 'memberPath': name}))
        files.append(dict(role='llm', expectedSize=self.weights.stat().st_size,
                          expectedHash=hashlib.sha256(self.weights.read_bytes()).hexdigest()))
        sources.append(dict(url='https://example.invalid/model.gguf'))
        return dict(id='llama-b11533-qwen3-4b-q4km', recipe=dict(
            manifest=dict(engineVersion='b12658', files=files), sources=sources))

    def fetch(self):
        return Mock(timings={}, acquire=Mock(side_effect=lambda url, size, sha:
                    self.archive if url.endswith('.tar') else self.weights))

    def test_shared_archive_is_acquired_opened_and_checked_once_per_prepare(self):
        fetch = self.fetch()
        digest = native.hashlib.file_digest
        with patch.object(native.hashlib, 'file_digest', wraps=digest) as hashes, \
                patch.object(native.tarfile, 'open', wraps=tarfile.open) as opens:
            executable, model = native.prepare(self.choice(), self.destination, fetch, None)
        self.assertEqual(executable.read_bytes(), self.payloads['bin/program'])
        self.assertEqual(model, self.weights)
        self.assertEqual(opens.call_count, 1)
        self.assertEqual(hashes.call_count, 3)  # archive plus both extracted members
        self.assertEqual(fetch.acquire.call_count, 2)  # archive plus model
        again = self.root / 'again'
        again.mkdir()
        native.prepare(self.choice(), again, fetch, None)
        self.assertEqual(fetch.acquire.call_count, 4)

    def test_weights_only_package_is_prepared_without_a_program(self):
        choice = self.choice()
        choice['recipe']['manifest']['files'] = choice['recipe']['manifest']['files'][2:]
        choice['recipe']['sources'] = choice['recipe']['sources'][2:]
        fetch = self.fetch()
        executable, model = native.prepare(choice, self.destination, fetch, None)
        self.assertIsNone(executable)
        self.assertEqual(model, self.weights)
        self.assertEqual(fetch.acquire.call_count, 1)
        with self.assertRaisesRegex(ValueError, 'model missing'):
            native.prepare(dict(id=choice['id'], recipe=dict(manifest=dict(files=[]), sources=[])),
                           self.destination, fetch, None)

    def test_reviewed_catalog_representatives_are_weights_only_packages(self):
        # The check must follow the shipped definitions, which hold no program.
        catalog = json.loads((ROOT / 'app/model-catalog/macos.json').read_text(encoding='utf8'))
        for ident in native.REPRESENTATIVES:
            choice = next(c for c in catalog if c['id'] == ident)
            roles = {f['role'] for f in choice['recipe']['manifest']['files']}
            self.assertIn('llm', roles)
            self.assertFalse(roles & {'executable', 'runtime_library'})

    def test_changed_expected_hash_is_not_reused_for_the_same_url(self):
        choice = self.choice()
        choice['recipe']['sources'][1]['archive']['expectedHash'] = '0' * 64
        fetch = self.fetch()
        with self.assertRaisesRegex(ValueError, 'SHA'):
            native.prepare(choice, self.destination, fetch, None)
        self.assertEqual(fetch.acquire.call_count, 2)

    def test_archive_and_member_corruption_fail(self):
        for corrupt_archive in (False, True):
            choice = self.choice()
            if corrupt_archive:
                for source in choice['recipe']['sources'][:2]:
                    source['archive']['expectedHash'] = '0' * 64
            else:
                choice['recipe']['manifest']['files'][0]['expectedHash'] = '0' * 64
            with self.subTest(archive=corrupt_archive), self.assertRaisesRegex(ValueError, 'SHA'):
                native.prepare(choice, self.destination, self.fetch(), None)

    def test_missing_member_and_correctly_hashed_invalid_tar_report_extraction_failure(self):
        for invalid_tar in (False, True):
            self.make_archive()
            if invalid_tar:
                self.archive.write_bytes(b'not an archive')
            choice = self.choice()
            choice['recipe']['sources'][0]['archive']['memberPath'] = 'absent'
            metrics = {}
            with self.subTest(invalid_tar=invalid_tar), self.assertRaises((KeyError, tarfile.ReadError)):
                native.prepare(choice, self.destination, self.fetch(), None, metrics)
            self.assertEqual(metrics['stage'], 'extraction')
            self.assertGreaterEqual(metrics['phaseSeconds']['extraction'], 0)

    def test_links_and_unsafe_destinations_fail(self):
        for name in ('../outside', '/outside', 'C:/outside', 'bin\\outside', 'bin/./outside'):
            choice = self.choice()
            choice['recipe']['manifest']['files'][0]['relativePath'] = name
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, 'destination'):
                native.prepare(choice, self.destination, self.fetch(), None)
        self.make_archive(link=True)
        with self.assertRaisesRegex(ValueError, 'member shape'):
            native.prepare(self.choice(), self.destination, self.fetch(), None)

    def test_in_place_archive_mutation_is_detected(self):
        copy = native.shutil.copyfileobj
        def changed(source, destination):
            copy(source, destination)
            with self.archive.open('ab') as archive:
                archive.write(b'changed')
        with patch.object(native.shutil, 'copyfileobj', side_effect=changed), \
                self.assertRaisesRegex(ValueError, 'changed during extraction'):
            native.prepare(self.choice(), self.destination, self.fetch(), None)

    def test_change_time_differences_are_not_a_change_but_a_moved_mtime_is(self):
        opened = SimpleNamespace(st_dev=1, st_ino=2, st_size=self.archive.stat().st_size,
                                 st_mtime_ns=20, st_ctime_ns=30, st_birthtime_ns=10,
                                 st_mode=stat.S_IFREG | 0o600)
        current = SimpleNamespace(**{**vars(opened), 'st_ctime_ns': 10})
        fake_os = SimpleNamespace(name='nt', fstat=Mock(return_value=opened))
        digest = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        with patch.object(native, 'os', fake_os), patch.object(Path, 'lstat', return_value=current):
            self.assertEqual(native.verify(self.archive, opened.st_size, digest), self.archive)
            with native.checked_archive(self.archive, opened.st_size, digest, None) as archive:
                self.assertEqual(set(archive.getnames()), set(self.payloads))
        # The change time also moves when only permissions or extended attributes
        # change, so a difference in it alone is accepted.
        later = SimpleNamespace(**{**vars(opened), 'st_ctime_ns': 31})
        fake_os.fstat.side_effect = [opened, later]
        with patch.object(native, 'os', fake_os), patch.object(Path, 'lstat', return_value=later):
            self.assertEqual(native.verify(self.archive, opened.st_size, digest), self.archive)
        changed = SimpleNamespace(**{**vars(opened), 'st_mtime_ns': 21})
        fake_os.fstat.side_effect = [opened, changed]
        with patch.object(native, 'os', fake_os), patch.object(Path, 'lstat', return_value=current), \
                self.assertRaisesRegex(ValueError, 'changed during verification'):
            native.verify(self.archive, opened.st_size, digest)


class NativeFailureReportTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.report = self.root / 'output/report.json'
        package = self.root / ('.cache/windows-runtime/package/workers'
                               if native.os.name == 'nt' else '.cache/inference-runtime/package')
        package.mkdir(parents=True)
        worker = package / ('llama/mon-llama-worker.exe' if native.os.name == 'nt' else 'mon-llama-worker')
        worker.parent.mkdir(exist_ok=True)
        worker.write_bytes(b'worker')
        (package / 'runtime-index.json').write_text(json.dumps([dict(
            engine='llama', bytes=6, sha256=hashlib.sha256(b'worker').hexdigest())]))
        catalog = self.root / ('.cache/windows-runtime/package/catalog.json'
                               if native.os.name == 'nt' else 'app/model-catalog/macos.json')
        catalog.parent.mkdir(parents=True, exist_ok=True)
        catalog.write_text(json.dumps([
            dict(id=ident, recipe=dict(manifest=dict(engineVersion='b12658')))
            for ident in native.REPRESENTATIVES]))

    def invoke(self):
        with patch.object(native, 'ROOT', self.root):
            return native.main(['--report', str(self.report)])

    def test_startup_failure_is_recorded_before_the_model_loop(self):
        next(self.root.rglob('runtime-index.json')).unlink()
        with self.assertRaises(FileNotFoundError):
            self.invoke()
        record, = json.loads(self.report.read_text())
        self.assertIsNone(record['choice'])
        self.assertEqual(record['status'], 'failed')
        self.assertEqual(record['stage'], 'startup')
        self.assertEqual(record['exitCode'], 1)

    def test_each_failed_phase_preserves_prior_results_and_stops_later_models(self):
        for phase in ('acquisition', 'verification', 'extraction', 'direct', 'resident'):
            calls = []
            def check(choice, root, fetch, models, worker, metal, metrics, *, calls=calls, phase=phase):
                calls.append(root)
                if len(calls) == 1:
                    return dict(directSeconds=0.1, residentThreeRequestsSeconds=0.2)
                with native.measured(metrics, phase):
                    raise subprocess.TimeoutExpired('synthetic check', 1)
            with self.subTest(phase=phase), patch.object(native, 'check', side_effect=check), \
                    self.assertRaises(subprocess.TimeoutExpired):
                self.invoke()
            records = json.loads(self.report.read_text())
            self.assertEqual(len(records), 2)
            self.assertEqual(records[0]['status'], 'passed')
            self.assertEqual(records[0]['directSeconds'], 0.1)
            self.assertEqual(records[1]['status'], 'failed')
            self.assertEqual(records[1]['stage'], phase)
            self.assertGreaterEqual(records[1]['phaseSeconds'][phase], 0)
            self.assertGreaterEqual(records[1]['totalSeconds'], records[1]['phaseSeconds'][phase])
            self.assertTrue(all(not directory.exists() for directory in calls))

    def test_successful_representatives_keep_the_existing_report_fields(self):
        with patch.object(native, 'check', return_value=dict(directSeconds=1.0,
                residentThreeRequestsSeconds=2.0, directPeakRssBytes=None)) as check:
            self.assertEqual(self.invoke(), 0)
        records = json.loads(self.report.read_text())
        self.assertEqual(check.call_count, len(native.REPRESENTATIVES))
        self.assertEqual([record['choice'] for record in records], list(native.REPRESENTATIVES))
        self.assertTrue(all(record['status'] == 'passed' and record['exitCode'] == 0 for record in records))
        self.assertTrue(all(record['runTotalSeconds'] >= record['totalSeconds'] for record in records))


class RepresentativeAssetIsolationTests(unittest.TestCase):
    def test_private_verification_assets_do_not_enter_the_shared_ci_cache(self):
        with tempfile.TemporaryDirectory() as temporary:
            root=Path(temporary);shared=root/'public-cache';private=root/'verification-only'
            data=b'synthetic weights';digest=hashlib.sha256(data).hexdigest()
            (private/'assets').mkdir(parents=True);(private/'assets'/digest).write_bytes(data)
            (private/'download-ledger.json').write_text(json.dumps(dict(downloadedBytes=7,attempts=[])))
            with patch.object(assets,'BASE',shared),patch.object(assets,'LEDGER',shared/'download-ledger.json'):
                fetch=assets.Fetch(8,base=private)
                self.assertEqual(fetch.acquire('https://example.invalid/model',len(data),digest),private/'assets'/digest)
                self.assertEqual(fetch.ledger['downloadedBytes'],7)
                self.assertFalse(shared.exists())
                with self.assertRaisesRegex(ValueError,'budget'):assets.Fetch(6,base=private)

    def test_native_validation_reports_only_json_and_keeps_weights_out_of_cache_paths(self):
        import yaml
        workflow=yaml.safe_load((ROOT/'.github/workflows/desktop-platform-build.yml').read_text())
        steps=workflow['jobs']['native']['steps']
        for step in steps:
            if 'actions/cache/' in step.get('uses','') or 'actions/upload-artifact' in step.get('uses',''):
                self.assertNotIn('.cache/llama-runtime-check',step.get('with',{}).get('path',''))
        check=next(step for step in steps if step.get('name')=='Validate upgraded LLM runtimes with representative weights')
        self.assertEqual(check['if'],"env.MON_CI_FULL == 'true'")
        self.assertIn('--report output/rust-tests/llama-runtime-',check['run'])
