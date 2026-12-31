import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
const source = readFileSync(new URL("../../crates/mon-storage/src/storage.rs", import.meta.url), "utf8");
const adapter = readFileSync(new URL("../../crates/mon-storage/src/storage/schema_40.rs", import.meta.url), "utf8");
const diagnostics = readFileSync(new URL("../../crates/mon-storage/src/storage/schema_41.rs", import.meta.url), "utf8");
const jobFormat = readFileSync(new URL("../../crates/mon-storage/src/storage/schema_42.rs", import.meta.url), "utf8");

test("database startup admits only current or exact prior layouts before journal and recovery writes", () => {
  const journal = source.search(/connection\s*\.execute_batch\(\s*"PRAGMA journal_mode = WAL;/u);
  const admission = source.indexOf("empty_or_current_database(&connection)?");
  const initialization = source.indexOf("initialize_database_with_guidance(&mut connection, true)");
  assert(journal >= 0 && admission >= 0 && admission < journal);
  assert(initialization >= 0 && initialization < source.search(/deletion::startup::inspect\(\s*&connection/u));
  assert.match(source, /current_schema::verify_startup\(connection\)\?/);
  assert.doesNotMatch(source + adapter + diagnostics + jobFormat, /apply_migrations|skip\(applied\)|pending upgrade|PRAGMA writable_schema/);
});

test("fresh current schema is canonical and legacy upgrades are atomic and verified", () => {
  // 現在の形式は、自分の番号と固定の照合値を持つ。schema.sql だけの変更は Rust の試験が拒否する。
  const current = source.match(/use schema_(\d+) as current_schema;/)?.[1];
  assert(current);
  const module = readFileSync(new URL(`../../crates/mon-storage/src/storage/schema_${current}.rs`, import.meta.url), "utf8");
  assert(module.includes(`pub(super) const SCHEMA_VERSION: usize = ${current};`));
  for (const constant of ["LF_CHECKSUM", "CRLF_CHECKSUM"]) assert.match(module, new RegExp(`const ${constant}: &str = "[0-9a-f]{64}";`));
  assert.match(source, /SCHEMA_VERSION: usize = current_schema::SCHEMA_VERSION;/);
  assert.match(source, /current_schema::current_layout\(connection\)\.map\(\|_\| \(\)\)/);
  assert.match(source, /transaction\.execute_batch\(canonical_schema_sql\(\)\)\?/);
  assert.match(source, /if !empty_or_current_database\(&transaction\)\?/);
  assert.match(source, /transaction\.commit\(\)\?/);
  assert.match(adapter, /PREVIOUS_VERSION: usize = 39/);
  for (const origin of ["PREVIOUS_CHECKSUM", "PREVIOUS_CRLF_CHECKSUM"]) {
    assert(adapter.includes(`${origin} if version == PREVIOUS_VERSION as i64 =>`));
  }
  assert.match(adapter, /version == SCHEMA_VERSION as i64/);
  for (const current of ["CURRENT_LF_CHECKSUM", "CURRENT_CRLF_CHECKSUM"]) {
    assert(adapter.includes(`checksum == ${current}`));
  }
  assert.match(adapter, /objects\(db\)\? != objects\(&expected\)\?/);
  assert.match(adapter, /transaction_with_behavior\(rusqlite::TransactionBehavior::Immediate\)/);
  assert.match(adapter, /verify_previous\(&tx\)\? != layout/);
  assert.match(adapter, /DROP TRIGGER \{TRIGGER\}/);
  assert.match(adapter, /tx\.commit\(\)\?/);
  assert.match(diagnostics, /PREVIOUS_VERSION: usize = 40/);
  assert.match(diagnostics, /let layout = verify_40\(&tx\)\?/);
  assert.match(diagnostics, /verify_objects\(&tx, &current_sql\(layout\)\)\?/);
  assert.match(diagnostics, /tx\.commit\(\)\?/);
  assert.match(jobFormat, /PREVIOUS_VERSION: usize = 41/);
  assert.match(jobFormat, /transaction_with_behavior\(rusqlite::TransactionBehavior::Immediate\)/);
  assert.match(jobFormat, /let layout = verify_41\(&tx\)\?/);
  assert.match(jobFormat, /DROP TRIGGER \{TRIGGER\}/);
  assert.match(jobFormat, /tx\.execute_batch\(job_format_trigger\(&sql\)\)\?/);
  assert.match(jobFormat, /schema_41::verify_objects\(&tx, &sql\)\?/);
  assert.match(jobFormat, /tx\.commit\(\)\?/);
  assert.doesNotMatch(source + adapter, /schema_upgrade|MIGRATIONS|upgrade_voice_registry|upgrade_speaker_completion/);
});
