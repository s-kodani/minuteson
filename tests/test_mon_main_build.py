"""Main output selection keeps the locally tested source and build immutable."""
from copy import deepcopy
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch
from urllib.parse import parse_qs, urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
import mon_main_build as main
import mon_ci_scope as scope

SHA = '1' * 40
ISSUE_TEMPLATE_FILES = (
    '.github/ISSUE_TEMPLATE/01-bug-report.yml',
    '.github/ISSUE_TEMPLATE/02-feature-request.yml',
    '.github/ISSUE_TEMPLATE/03-task.yml', '.github/ISSUE_TEMPLATE/config.yml',
)


# The browser job runs the frontend unit tests, so no plan adds the separate job beside it.
EVERY_CHECK = set(scope.CHECKS) - {'frontend'}


class CandidateTests(unittest.TestCase):
    def provider(self, *, count=1, expired=False, conclusion='success', event='push'):
        api = Mock()
        artifact = {'id': 7, 'name': main.PREFIX + SHA, 'expired': expired,
                    'workflow_run': {'id': 42, 'head_sha': SHA}}
        run = {'id': 42, 'path': main.WORKFLOW, 'head_sha': SHA, 'head_branch': 'main',
               'event': event, 'status': 'completed', 'conclusion': conclusion}
        api.call.side_effect = lambda endpoint: ({'artifacts': [deepcopy(artifact) for _ in range(count)]}
                                                if '/artifacts?' in endpoint else deepcopy(run))
        return api

    def test_exact_source_expiration_and_ambiguity(self):
        self.assertEqual(main.find_candidate(self.provider(), SHA), {'artifactId': 7, 'runId': 42, 'sourceSha': SHA})
        self.assertEqual(main.find_candidate(self.provider(event='workflow_dispatch'), SHA),
                         {'artifactId': 7, 'runId': 42, 'sourceSha': SHA})
        self.assertIsNone(main.find_candidate(self.provider(event='schedule'), SHA))
        self.assertIsNone(main.find_candidate(self.provider(count=0), SHA))
        self.assertIsNone(main.find_candidate(self.provider(conclusion='failure'), SHA))
        for provider in (self.provider(expired=True), self.provider(count=2)):
            with self.assertRaises(ValueError): main.find_candidate(provider, SHA)
        with self.assertRaises(ValueError):
            main.find_candidate(self.provider(conclusion='failure'), SHA, completed=False)

    def test_main_guard_keeps_existing_candidate_instead_of_rebuilding(self):
        with tempfile.TemporaryDirectory() as temporary, patch.dict(os.environ, {
            'GITHUB_REF': 'refs/heads/main', 'GITHUB_SHA': SHA, 'GITHUB_EVENT_NAME': 'workflow_dispatch',
            'MON_EXPECTED_SHA': SHA, 'MON_RELEASE_ENABLED': 'true',
            'GITHUB_REPOSITORY': 'owner/repo', 'GITHUB_STEP_SUMMARY': str(Path(temporary) / 'summary'),
            'GITHUB_OUTPUT': str(Path(temporary) / 'output'),
        }):
            main.guard(self.provider())
            values = dict(line.split('=', 1) for line in Path(os.environ['GITHUB_OUTPUT']).read_text().splitlines())
            self.assertEqual(values['build'], 'false')
            self.assertEqual(values['reuse'], 'true')
            self.assertEqual(values['source_sha'], SHA)
            self.assertIn('/actions/runs/42', Path(os.environ['GITHUB_STEP_SUMMARY']).read_text(encoding='utf-8'))

    def test_candidate_guard_rejects_non_main_wrong_sha_and_disabled_automation(self):
        api = Mock()
        correct = {'GITHUB_REF': 'refs/heads/main', 'GITHUB_SHA': SHA,
                   'GITHUB_EVENT_NAME': 'workflow_dispatch', 'MON_EXPECTED_SHA': SHA,
                   'MON_RELEASE_ENABLED': 'true'}
        for override in ({'GITHUB_REF': 'refs/heads/feature'}, {'GITHUB_EVENT_NAME': 'push'},
                         {'MON_EXPECTED_SHA': '2' * 40}, {'MON_EXPECTED_SHA': SHA[:7]},
                         {'MON_RELEASE_ENABLED': 'false'}):
            with self.subTest(override=override), patch.dict(os.environ, {**correct, **override}):
                with self.assertRaises(ValueError):
                    main.guard(api)
        api.call.assert_not_called()

    def test_candidate_guard_admits_dispatch_for_new_exact_sha(self):
        with tempfile.TemporaryDirectory() as temporary, patch.dict(os.environ, {
            'GITHUB_REF': 'refs/heads/main', 'GITHUB_SHA': SHA, 'GITHUB_EVENT_NAME': 'workflow_dispatch',
            'MON_EXPECTED_SHA': SHA, 'MON_RELEASE_ENABLED': 'true',
            'GITHUB_OUTPUT': str(Path(temporary) / 'output'),
        }):
            main.guard(self.provider(count=0))
            values = dict(line.split('=', 1) for line in Path(os.environ['GITHUB_OUTPUT']).read_text().splitlines())
            self.assertEqual(values['source_sha'], SHA)
            self.assertEqual(values['build'], 'true')
            self.assertEqual(values['reuse'], 'false')

    def test_release_form_targets_the_tested_commit_even_if_main_advances(self):
        with tempfile.TemporaryDirectory() as temporary, patch.dict(os.environ, {
            'GITHUB_REPOSITORY': 'owner/repo', 'GITHUB_RUN_ID': '42', 'MON_SOURCE_SHA': SHA,
            'MON_TAG': 'v1.2.3', 'MON_ARTIFACT_URL': 'https://github.com/owner/repo/actions/runs/42/artifacts/7',
            'GITHUB_STEP_SUMMARY': str(Path(temporary) / 'summary'),
        }):
            main.summary()
            text = Path(os.environ['GITHUB_STEP_SUMMARY']).read_text()
            url = next(part.split(')')[0] for part in text.split('](') if '/releases/new?' in part)
            values = parse_qs(urlsplit(url).query)
            self.assertEqual(values['target'], [SHA])
            self.assertEqual(values['tag'], ['v1.2.3'])


class ScopeTests(unittest.TestCase):
    def test_docs_skip_all_expensive_checks_and_runtime_markdown_does_not(self):
        self.assertFalse(scope.select(['README.md', 'docs/spec/storage.md'])['has_codeql'])
        for path in ('app/src/prompt.md', 'third-party/LICENSE.md', '.github/workflows/new.yml', 'unknown.txt'):
            self.assertTrue(scope.select([path])['code'])

    def test_development_docs_and_agent_metadata_skip_expensive_pr_and_main_checks(self):
        paths = (
            'AGENTS.md', '.github/pull_request_template.md',
            *ISSUE_TEMPLATE_FILES,
            '.agents/skills/desktop-ui-quality/SKILL.md',
            '.agents/skills/desktop-app-updates/references/macos.md',
            '.agents/skills/desktop-ui-quality/agents/openai.yaml',
            '.apm/skills/desktop-ui-quality/SKILL.md',
            '.apm/skills/desktop-ui-quality/agents/openai.yaml',
            '.claude/skills/desktop-ui-quality/SKILL.md',
            '.claude/skills/desktop-ui-quality/agents/openai.yaml',
            'apm.yml', 'apm.lock.yaml',
            'tests/fixtures/audio-import/README.md',
            'third-party/model-licenses/README.md',
            'third-party/notices/README.md',
            'third-party/runtime-notices/README.md',
            'evaluation/runs/.gitkeep',
            'orca.yaml', '.worktreeinclude',
            'tools/orca-worktree-setup.mjs', 'tools/orca-worktree-setup.sh',
        )
        for path in paths:
            for on_main in (False, True):
                with self.subTest(path=path, main=on_main):
                    result = scope.select([path], main=on_main)
                    for key in (*scope.CHECKS, 'code', 'has_codeql'):
                        self.assertFalse(result[key], key)
                    self.assertEqual(result['codeql']['include'], [])

    def test_documentation_exceptions_keep_executable_assets_and_unknown_paths_checked(self):
        paths = (
            '.agents/skills/example/scripts/check.py',
            '.agents/skills/example/agents/settings.yaml',
            '.apm/skills/example/scripts/check.py',
            '.claude/skills/example/scripts/check.py', '.claude/settings.json',
            '.agents/skills/example/scripts/agents/openai.yaml',
            '.github/ISSUE_TEMPLATE/04-other.yml',
            '.github/ISSUE_TEMPLATE/check.py',
            '.github/ISSUE_TEMPLATE/nested/config.yml',
            '.github/workflows/security.yml', '.github/security-exceptions.json',
            'app/model-catalog/model-license-policy.json', 'app/package-lock.json',
            'tests/fixtures/audio-import/structure-chapter.m4a',
            'third-party/notices/objc2-7b1abfd-LICENSE.md',
            'third-party/notices/index.json', 'third-party/runtime-notices/index.json',
            'third-party/model-licenses/model.txt',
            'third-party/new-materials/README.md', 'unknown/AGENTS.md',
            'app/orca.yaml', 'tools/.worktreeinclude',
            'evaluation/config.toml',
        )
        for path in paths:
            with self.subTest(path=path):
                result = scope.select([path])
                self.assertEqual({key for key in scope.CHECKS if result[key]}, EVERY_CHECK)
                self.assertEqual(len(result['codeql']['include']), 6)
        for path in ('app/src/prompt.md', 'app/src-tauri/prompt.md',
                     'tests/fixtures/audio-import/manifest.json'):
            with self.subTest(path=path):
                self.assertTrue(scope.select([path])['code'])

    def test_docs_do_not_hide_code_changes_or_explicit_full_validation(self):
        for document in ('AGENTS.md', *ISSUE_TEMPLATE_FILES):
            for path in ('app/src/main.tsx', 'app/src-tauri/src/storage.rs',
                         'tools/mon_ci_scope.py', '.github/workflows/security.yml'):
                for on_main in (False, True):
                    with self.subTest(document=document, path=path, main=on_main):
                        self.assertEqual(scope.select([document, path], main=on_main),
                                         scope.select([path], main=on_main))
            with self.subTest(document=document, full=True):
                result = scope.select([document], full=True)
                self.assertEqual({key for key in scope.CHECKS if result[key]}, EVERY_CHECK)
                self.assertTrue(result['code'] and result['has_codeql'])
                self.assertEqual(len(result['codeql']['include']), 6)

    def test_python_frontend_rust_and_contracts_select_corresponding_languages(self):
        cases = {'tools/mon_release.py': {'python'}, 'app/src/main.tsx': {'javascript-typescript'},
                 'app/src-tauri/src/storage.rs': {'rust'},
                 'crates/mon-contracts/src/model.rs': {'rust', 'javascript-typescript'}}
        for path, expected in cases.items():
            result = scope.select([path])
            self.assertEqual({entry['language'] for entry in result['codeql']['include']}, expected)
        self.assertEqual(len(scope.select(['app/src/main.tsx'], main=True)['codeql']['include']), 6)
        self.assertTrue(scope.select(['app/src-tauri/src/storage.rs', 'docs/moved.md'])['native'])
