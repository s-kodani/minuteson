"""Command boundary snapshots fail closed when native signatures change."""
import copy
import importlib.util
import json
from pathlib import Path
import tempfile
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location('mon_contracts_tool', ROOT / 'tools/mon_contracts.py')
contracts = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(contracts)

SOURCE = '''
#[tauri::command]
pub(crate) async fn inspect(
    window: tauri::WebviewWindow,
    state: State<'_, std::sync::Arc<Storage>>,
    operation_id: String,
    expected: Option<Vec<u64>>,
) -> Result<Vec<storage::Report>, mon_contracts::AppError> { todo!() }
'''


class CommandContractTests(unittest.TestCase):
    def test_repository_check_does_not_depend_on_windows_default_encoding(self):
        result = subprocess.run([sys.executable, '-X', 'utf8=0', str(ROOT / 'tools/mon_contracts.py'), '--check'],
                                cwd=ROOT, capture_output=True, text=True, encoding='utf8', errors='replace', timeout=60)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def fixture(self, source=SOURCE):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        native = root / 'app/src-tauri'
        (native / 'src').mkdir(parents=True)
        file = native / 'src/lib.rs'
        file.write_text(source)
        (native / 'permissions').mkdir()
        (root / 'app/src/generated').mkdir(parents=True)
        (root / 'crates/mon-contracts/src').mkdir(parents=True)
        (native / 'command_registry.json').write_text(json.dumps(dict(schemaVersion=1, commands=[dict(
            name='inspect', handler='inspect', roles=['main'], access='read')])))
        contracts.registry_commands(root, synchronize=True)
        return root, file

    def test_public_args_exclude_injection_and_preserve_optional_nested_types_and_error(self):
        signature = contracts.command_signatures(SOURCE)['inspect']
        self.assertEqual(signature, {
            'async': True,
            'arguments': [
                {'name': 'operation_id', 'wireName': 'operationId', 'type': 'String', 'optional': False},
                {'name': 'expected', 'wireName': 'expected', 'type': 'Option<Vec<u64>>', 'optional': True}],
            'response': {'type': 'Result<Vec<storage::Report>,mon_contracts::AppError>',
                         'ok': 'Vec<storage::Report>', 'error': 'mon_contracts::AppError'}})
        schema = contracts.typescript_commands([{'name': 'inspect', 'signature': signature}])
        self.assertIn('"operationId": string; "expected"?: (Array<number>) | null', schema)
        self.assertNotIn('"window":', schema)
        self.assertNotIn('"state":', schema)

    def test_signature_name_order_type_success_error_and_async_drift_each_fail(self):
        changes = [
            ('operation_id: String', 'operation_key: String'),
            ('operation_id: String,\n    expected: Option<Vec<u64>>,', 'expected: Option<Vec<u64>>,\n    operation_id: String,'),
            ('operation_id: String', 'operation_id: u64'),
            ('Vec<storage::Report>', 'Option<storage::Report>'),
            ('mon_contracts::AppError', 'String'),
            ('async fn', 'fn'),
            ('state: State<\'_, std::sync::Arc<Storage>>', 'state: std::sync::Arc<Storage>'),
        ]
        for before, after in changes:
            with self.subTest(after=after):
                root, source = self.fixture()
                source.write_text(SOURCE.replace(before, after))
                with self.assertRaisesRegex(ValueError, 'signature differs'):
                    contracts.products(root)

    def test_comments_layout_and_fake_string_attributes_cannot_change_snapshots(self):
        source = SOURCE.replace('operation_id: String', 'operation_id /* nested /* note */ comment */ : String')
        source = source.replace('todo!()', '''let fake = r###"#[tauri::command] fn fake(arg: String) -> Result<(), String> {}"###; todo!()''')
        self.assertEqual(contracts.command_signatures(source), contracts.command_signatures(SOURCE))
        self.assertEqual(contracts.command_signatures('// #[tauri::command] fn fake() {}\n' + source), contracts.command_signatures(SOURCE))

    def test_missing_attribute_and_new_unregistered_handler_fail(self):
        root, source = self.fixture()
        source.write_text(SOURCE.replace('#[tauri::command]', ''))
        with self.assertRaisesRegex(ValueError, 'lacks'):
            contracts.products(root)
        source.write_text(SOURCE + '\n#[tauri::command]\nfn ungranted() {}')
        with self.assertRaisesRegex(ValueError, 'absent from registry'):
            contracts.products(root)

    def test_unqualified_handler_can_move_to_feature_module_without_changing_products(self):
        root, source = self.fixture()
        before = contracts.products(root)
        registry = root / 'app/src-tauri/command_registry.json'
        registry_before = registry.read_bytes()
        moved = source.parent / 'feature/commands.rs'
        moved.parent.mkdir()
        moved.write_text(SOURCE)
        source.write_text('mod feature;\nuse feature::commands::inspect;\n')
        (source.parent / 'feature.rs').write_text('pub(crate) mod commands;\n')
        self.assertEqual(before, contracts.products(root))
        self.assertEqual(registry_before, registry.read_bytes())

        moved.write_text(SOURCE.replace('operation_id: String', 'operation_id: u64'))
        with self.assertRaisesRegex(ValueError, 'signature differs'):
            contracts.products(root)

        moved.write_text(SOURCE + '\n#[tauri::command]\nfn ungranted() {}')
        with self.assertRaisesRegex(ValueError, 'absent from registry'):
            contracts.products(root)

        moved.write_text(SOURCE)
        source.write_text(SOURCE)
        with self.assertRaisesRegex(ValueError, 'duplicate command declaration: inspect'):
            contracts.products(root)

    def test_qualified_handler_must_be_declared_in_its_registered_module(self):
        root, source = self.fixture()
        registry = root / 'app/src-tauri/command_registry.json'
        data = json.loads(registry.read_text())
        data['commands'][0]['handler'] = 'feature::inspect'
        registry.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, 'lacks.*feature::inspect'):
            contracts.products(root)

        source.rename(source.parent / 'feature.rs')
        source.write_text('mod feature;\n')
        contracts.products(root)

    def test_explicit_sync_changes_only_signature_and_retains_role_grants(self):
        root, source = self.fixture()
        path = root / 'app/src-tauri/command_registry.json'
        before = json.loads(path.read_text())
        source.write_text(SOURCE.replace('Option<Vec<u64>>', 'Option<String>'))
        contracts.registry_commands(root, synchronize=True)
        after = json.loads(path.read_text())
        before['commands'][0]['signature'] = copy.deepcopy(after['commands'][0]['signature'])
        self.assertEqual(before, after)
        products = contracts.products(root)
        self.assertIn('"expected"?: (string) | null', products[root / 'app/src/generated/commands.ts'])
        self.assertIn('"inspect" => CommandPolicy { roles: &["main"], read: true, while_read_only: true, during_reset: false, during_salvage: false },',
                      products[root / 'crates/mon-contracts/src/command_table.rs'])

    def test_every_command_needs_an_explicit_access_and_known_fields(self):
        for change, message in [
            (dict(access=None), 'access'),
            (dict(access='both'), 'access'),
            (dict(whileReadonly=True), 'unknown registry field'),
            (dict(duringReset='yes'), 'boolean'),
        ]:
            with self.subTest(change=change):
                root, _ = self.fixture()
                path = root / 'app/src-tauri/command_registry.json'
                data = json.loads(path.read_text())
                data['commands'][0].update(change)
                data['commands'][0] = {k: v for k, v in data['commands'][0].items() if v is not None}
                path.write_text(json.dumps(data))
                with self.assertRaisesRegex(ValueError, message):
                    contracts.products(root)

    def test_write_commands_are_closed_while_read_only_unless_declared(self):
        root, _ = self.fixture()
        path = root / 'app/src-tauri/command_registry.json'
        data = json.loads(path.read_text())
        data['commands'][0]['access'] = 'write'
        path.write_text(json.dumps(data))
        table = root / 'crates/mon-contracts/src/command_table.rs'
        self.assertIn('read: false, while_read_only: false,', contracts.products(root)[table])
        data['commands'][0]['whileReadOnly'] = True
        path.write_text(json.dumps(data))
        self.assertIn('read: false, while_read_only: true,', contracts.products(root)[table])

    def test_an_error_named_after_another_command_fails(self):
        for call in ['blocking("other", move || Ok(()))', 'AppError::from_command("other", message)']:
            with self.subTest(call=call):
                root, source = self.fixture()
                source.write_text(SOURCE.replace('todo!()', call))
                with self.assertRaisesRegex(ValueError, 'inspect names another command'):
                    contracts.products(root)
        root, source = self.fixture()
        source.write_text(SOURCE.replace('todo!()', 'blocking("inspect", move || Ok(())).await') + '\nfn helper() { blocking("free", work) }')
        contracts.products(root)

    def test_a_command_on_the_ui_thread_must_say_why(self):
        root, source = self.fixture()
        path = root / 'app/src-tauri/command_registry.json'
        source.write_text(SOURCE.replace('async fn', 'fn'))
        data = json.loads(path.read_text())
        data['commands'][0]['signature']['async'] = False
        path.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, 'inspect runs on the UI thread'):
            contracts.products(root)
        data['commands'][0]['mainThread'] = 'メモリの状態だけを読む'
        path.write_text(json.dumps(data))
        contracts.products(root)

        source.write_text(SOURCE)
        data['commands'][0]['signature']['async'] = True
        path.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, 'inspect is async'):
            contracts.products(root)

    def test_unsupported_syntax_and_wire_aliases_fail_instead_of_guessing(self):
        for source in [
            SOURCE.replace('fn inspect(', 'fn inspect<T>('),
            SOURCE.replace('#[tauri::command]', '#[tauri::command(rename_all="unknown")]'),
            SOURCE.replace('expected: Option<Vec<u64>>', 'operationId: Option<Vec<u64>>'),
            SOURCE.replace('operation_id: String', '(operation_id, other): (String, String)'),
        ]:
            with self.subTest(source=source):
                with self.assertRaises(ValueError):
                    contracts.command_signatures(source)
        snake = contracts.command_signatures(SOURCE.replace('#[tauri::command]', '#[tauri::command(rename_all="snake_case")]'))
        self.assertEqual(snake['inspect']['arguments'][0]['wireName'], 'operation_id')

    def test_repository_registry_matches_all_live_handler_signatures(self):
        commands = contracts.registry_commands(ROOT)
        self.assertTrue(commands)
        self.assertTrue(all('signature' in command for command in commands))
        self.assertTrue(all(command['signature']['response']['ok'] for command in commands))
        for path, generated in contracts.products(ROOT).items():
            self.assertEqual(path.read_text(encoding='utf8'), generated, str(path.relative_to(ROOT)))


class EventNameTests(unittest.TestCase):
    NATIVE = '''
const CHANGED: &str = "records-changed";
fn send(app: &AppHandle) {
    let _ = app.emit_to("main", CHANGED, ());
    let _ = app.emit_to(
        "main",
        "job-finished",
        Progress { done: 1 },
    );
}
'''
    SCREEN = '''
// listen("only-in-a-comment", changed)
listen<Progress>("job-finished", changed);
subscribeInvalidations(["records-changed"], changed);
getCurrentWebviewWindow().listen("tauri://focus", changed);
'''

    def check(self, native=NATIVE, screen=SCREEN):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for relative, text in (('app/src-tauri/src/lib.rs', native), ('app/src/main.ts', screen)):
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                (root / relative).write_text(text, encoding='utf8')
            contracts.check_events(root, native_forwarders={}, screen_forwarders={})

    def test_names_written_on_both_sides_pass(self):
        self.check()

    def test_renaming_either_side_fails(self):
        for side, before, after in (('native', '"job-finished"', '"job-done"'), ('native', '"records-changed"', '"rows-changed"'),
                                    ('screen', '"job-finished"', '"job-done"'), ('screen', '"records-changed"', '"rows-changed"')):
            with self.subTest(side=side, before=before):
                source = {'native': self.NATIVE, 'screen': self.SCREEN}
                source[side] = source[side].replace(before, after)
                with self.assertRaisesRegex(ValueError, '(?s)sent but no screen listens.*listened for but never sent'):
                    self.check(**source)

    def test_name_in_an_unlisted_variable_fails(self):
        with self.assertRaisesRegex(ValueError, 'event name in a variable'):
            self.check(native=self.NATIVE + 'fn forward(app: &AppHandle, event: &str) { let _ = app.emit(event, ()); }')
        with self.assertRaisesRegex(ValueError, 'event name in a variable'):
            self.check(screen=self.SCREEN + 'listen(event, changed);')
        with self.assertRaisesRegex(ValueError, 'array of literal names'):
            self.check(screen=self.SCREEN + 'subscribeInvalidations(events, changed);')


if __name__ == '__main__':
    unittest.main()
