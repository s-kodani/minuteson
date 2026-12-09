//! 用語辞書を廃止する会議DBの移行。旧DBと旧バックアップの受け入れに使う。
use super::{schema_40::Layout, *};

pub(super) const PREVIOUS_VERSION: usize = 42;
/// この版の会議DB形式。現行は schema_44 が受け持つ。
pub(super) const SCHEMA_VERSION: usize = 43;
const LF_CHECKSUM: &str = "09e91d52c89b17b48c03a03df261eaa38ecb9b088aa983b6877c119ad04598c7";
const CRLF_CHECKSUM: &str = "b8c9962af249b5a0ae2ac15dc3e8f10c568a9b75ecf6404ad05a1208af26e3cb";
pub(super) const TAGS_BEGIN: &str = "
-- schema 44 meeting_tags: begin
";
pub(super) const TAGS_END: &str = "-- schema 44 meeting_tags: end
";

/// 現行の定義から、schema 44 で足した会議のタグの表を除いたもの。
pub(super) fn schema_43_sql() -> String {
    let sql = super::schema_44::schema_44_sql();
    let start = sql.find(TAGS_BEGIN).expect("タグの表の開始位置");
    let end = sql[start..].find(TAGS_END).expect("タグの表の終了位置") + start + TAGS_END.len();
    format!("{}{}", &sql[..start], &sql[end..])
}
pub(super) const DIAGNOSTICS_SQL: &str = concat!(include_str!("schema_43/diagnostics.sql"), "\n");
pub(super) const DICTIONARY_SQL: &str = concat!(include_str!("schema_43/dictionary.sql"), "\n");
pub(super) const SNAPSHOT_TRIGGER_SQL: &str = include_str!("schema_43/snapshot_trigger.sql");
pub(crate) const RETIRED_JOB_CODE: &str = "transcription_legacy_hints_removed";
const RESTART_MESSAGE: &str =
    "アプリの更新で以前の文字起こし条件が使えなくなりました。会議の音声から文字起こしを新しく実行してください。";
pub(super) const OLD_DELETION_TABLES: &[(&str, &str, &str)] = &[
    ("job_checkpoints", "vocabulary_snapshots", "meeting_id=?1"),
    (
        "restore_provenance",
        "vocabulary_entries",
        "scope_id IN (SELECT id FROM vocabulary_scopes WHERE meeting_id=?1)",
    ),
    ("restore_provenance", "vocabulary_scopes", "meeting_id=?1"),
];

pub(super) fn schema_42_sql() -> String {
    let mut sql = schema_43_sql();
    for (marker, addition) in [
        ("CREATE TABLE analysis_flows", DIAGNOSTICS_SQL),
        ("CREATE TABLE voice_audio_operations", DICTIONARY_SQL),
    ] {
        let index = sql.find(marker).expect("旧版SQLの挿入位置");
        sql.insert_str(index, &addition.replace("\r\n", "\n"));
    }
    sql.push('\n');
    sql.push_str(&SNAPSHOT_TRIGGER_SQL.replace("\r\n", "\n"));
    sql
}

pub(super) fn current_sql(layout: Layout) -> String {
    layout.with_line_endings(&schema_43_sql())
}

pub(super) fn checksum_for(layout: Layout) -> String {
    match layout {
        Layout::Lf => LF_CHECKSUM.to_owned(),
        Layout::Crlf => CRLF_CHECKSUM.to_owned(),
    }
}

pub(super) fn current_layout(db: &Connection) -> Result<Layout, Box<dyn Error>> {
    let (version, checksum) = schema_40::record(db)?;
    if version == SCHEMA_VERSION as i64 {
        for layout in [Layout::Lf, Layout::Crlf] {
            if checksum == checksum_for(layout) {
                return Ok(layout);
            }
        }
    }
    Err(schema_40::UnsupportedSchema(format!("非対応の会議DB形式です。元のデータを保持しています（記録された形式版: {version}、対応形式版: {SCHEMA_VERSION}）")).into())
}

/// 検証済みの schema 43 の会議DB。schema 44 への移行元と、旧DBの読み取りに使う。
pub(super) fn verify_43(db: &Connection) -> Result<Layout, Box<dyn Error>> {
    let layout = current_layout(db)?;
    let sql = current_sql(layout);
    if mon_core::hash::sha256_hex(sql.as_bytes()) != checksum_for(layout) {
        return Err("schema 43 のSQL定義が固定チェックサムと一致しません".into());
    }
    schema_41::verify_objects(db, &sql)?;
    Ok(layout)
}

fn verify_42(db: &Connection) -> Result<Layout, Box<dyn Error>> {
    let layout = schema_42::current_layout(db)?;
    let sql = schema_42::current_sql(layout);
    if mon_core::hash::sha256_hex(sql.as_bytes()) != schema_42::checksum_for(layout) {
        return Err("schema 42 のSQL定義が固定チェックサムと一致しません".into());
    }
    schema_41::verify_objects(db, &sql)?;
    Ok(layout)
}

pub(super) fn verify_startup(db: &Connection) -> Result<(), Box<dyn Error>> {
    match current_layout(db) {
        Ok(_) => Ok(()),
        Err(error) if error.is::<schema_40::UnsupportedSchema>() => {
            match schema_40::record(db)?.0 {
                42 => verify_42(db).map(|_| ()),
                39..=41 => schema_42::verify_startup(db),
                _ => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

pub(super) fn verify_readonly_previous(db: &Connection) -> Result<(usize, Layout), Box<dyn Error>> {
    if schema_40::record(db)?.0 != PREVIOUS_VERSION as i64 {
        return schema_42::verify_readonly_previous(db);
    }
    if !db.query_row("PRAGMA query_only", [], |row| row.get::<_, bool>(0))? {
        return Err("旧会議DBの履歴確認には読み取り専用接続が必要です".into());
    }
    Ok((PREVIOUS_VERSION, verify_42(db)?))
}

pub(super) fn migrate(db: &mut Connection) -> Result<(), Box<dyn Error>> {
    if current_layout(db).is_ok() {
        return Ok(());
    }
    if matches!(schema_40::record(db)?.0, 39..=41) {
        schema_42::migrate(db)?;
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if current_layout(&tx).is_ok() {
        return Ok(());
    }
    let layout = verify_42(&tx)?;
    let now = now_ms()?;
    tx.execute(
        "UPDATE processing_jobs
         SET state='failed',pause_reason=NULL,error_code=?1,updated_at=?2
         WHERE kind='transcription'
           AND state IN ('queued','running','pausing','paused','interrupted')
           AND (COALESCE(json_extract(parameters_json,'$.engine.prompt'),'') <> ''
             OR COALESCE(json_extract(parameters_json,'$.vocabulary.actualPrompt'),'') <> ''
             OR (json_type(parameters_json,'$.engine.prompt') IS NOT NULL
                 AND json_extract(parameters_json,'$.engine.backend.id') = 'sherpa-onnx-transducer'))",
        params![RETIRED_JOB_CODE, now],
    )?;
    tx.execute(
        "UPDATE analysis_flows
         SET stage='attention',error_message=?1,lock_version=lock_version+1,updated_at=?2
         WHERE stage='transcription' AND transcription_job_id IN
             (SELECT id FROM processing_jobs WHERE error_code=?3)",
        params![RESTART_MESSAGE, now, RETIRED_JOB_CODE],
    )?;
    tx.execute_batch(
        "DROP TABLE analysis_vocabulary_diagnostics;
         DROP TABLE vocabulary_snapshots;
         DROP TABLE vocabulary_entries;
         DROP TABLE vocabulary_scopes;",
    )?;
    tx.execute(
        "UPDATE schema_migrations SET version=?1, checksum=?2, applied_at=?3 WHERE version=?4",
        params![
            SCHEMA_VERSION as i64,
            checksum_for(layout),
            now,
            PREVIOUS_VERSION as i64
        ],
    )?;
    schema_41::verify_objects(&tx, &current_sql(layout))?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn verify_transcription_can_run(parameters: &serde_json::Value) -> Result<(), String> {
    // 旧 ReazonSpeech ワーカーは空のヒントでも引数を要求する。固定済み
    // バイナリを差し替えると再現条件が崩れるため、新規実行へ案内する。
    let old_reazon = parameters["engine"].get("prompt").is_some()
        && parameters["engine"]["backend"]["id"] == mon_models::manifest::TRANSDUCER;
    if old_reazon
        || [
            &parameters["engine"]["prompt"],
            &parameters["vocabulary"]["actualPrompt"],
        ]
        .into_iter()
        .any(|prompt| prompt.as_str().is_some_and(|text| !text.is_empty()))
    {
        return Err(RESTART_MESSAGE.into());
    }
    Ok(())
}

pub fn transcription_parameters(
    parameters: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    verify_transcription_can_run(parameters)?;
    let mut value = parameters.clone();
    if let Some(fields) = value.as_object_mut() {
        fields.remove("vocabulary");
        if fields
            .get("recognitionPolicy")
            .and_then(serde_json::Value::as_str)
            == Some("guardedVocabularyV2")
        {
            fields.insert(
                "recognitionPolicy".into(),
                serde_json::Value::String("guardedV2".into()),
            );
        }
        if let Some(engine) = fields
            .get_mut("engine")
            .and_then(serde_json::Value::as_object_mut)
        {
            engine.remove("prompt");
        }
    }
    Ok(value)
}

pub(crate) fn read_analysis_flow_plan(
    mut value: serde_json::Value,
) -> Result<crate::storage::analysis_flows::plan::Plan, String> {
    if let Some(engine) = value
        .get_mut("whisper")
        .and_then(serde_json::Value::as_object_mut)
    {
        if engine
            .remove("prompt")
            .is_some_and(|prompt| prompt.as_str() != Some(""))
        {
            return Err("以前の文字起こし条件が不正です".into());
        }
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

pub(super) fn read_old_backup(
    reader: impl std::io::Read,
) -> Result<super::backup::contents::Contents, String> {
    let mut contents: serde_json::Value =
        serde_json::from_reader(reader).map_err(|error| error.to_string())?;
    remove_old_backup_fields(&mut contents);
    serde_json::from_value(contents).map_err(|error| error.to_string())
}

fn remove_old_backup_fields(contents: &mut serde_json::Value) {
    if let Some(fields) = contents.as_object_mut() {
        fields.remove("vocabulary");
        if let Some(meetings) = fields
            .get_mut("meetings")
            .and_then(serde_json::Value::as_array_mut)
        {
            for meeting in meetings
                .iter_mut()
                .filter_map(serde_json::Value::as_object_mut)
            {
                meeting.remove("vocabulary");
                meeting.remove("ignoredHotwords");
            }
        }
    }
}

pub fn read_salvage_plan(bytes: &[u8]) -> Result<super::salvage::Plan, String> {
    match serde_json::from_slice(bytes) {
        Ok(plan) => Ok(plan),
        Err(error) => {
            let mut value: serde_json::Value =
                serde_json::from_slice(bytes).map_err(|_| error.to_string())?;
            let contents = value.get_mut("contents").ok_or_else(|| error.to_string())?;
            if contents.get("vocabulary").is_none() {
                return Err(error.to_string());
            }
            remove_old_backup_fields(contents);
            let mut plan: super::salvage::Plan =
                serde_json::from_value(value).map_err(|error| error.to_string())?;
            plan.remove_legacy_vocabulary();
            Ok(plan)
        }
    }
}

pub(super) fn read_import_options(
    text: &str,
) -> Result<crate::audio_import::ImportOptions, String> {
    let mut value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| error.to_string())?;
    if let Some(options) = value.as_object_mut() {
        options.remove("meetingVocabulary");
        options.remove("expectedGlobalVersion");
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

pub(super) fn remove_old_analysis_fields(config: &mut serde_json::Value) {
    if let Some(fields) = config.as_object_mut() {
        fields.remove("vocabulary");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    #[test]
    fn old_salvage_plan_excludes_retired_items_from_admission() {
        let stored = serde_json::json!({
            "preview": {"operationId":"recovery","sourceRoot":"/original","requiredBytes":1,
                "meetingTotal":0,"recoverableCount":1,
                "items":[{"kind":"vocabulary","sourceId":null,"label":"共通用語",
                    "status":"recoverable","reason":null}]},
            "sourceModels":null,
            "contents":{"version":1,"meetings":[],"people":[],"vocabulary":[{"term":"点検日"}]},
            "models":[],"settings":[],"assets":{}
        });
        let plan = read_salvage_plan(&serde_json::to_vec(&stored).unwrap()).unwrap();
        assert!(plan.preview.items.is_empty());
        assert_eq!(plan.preview.recoverable_count, 0);
        assert_eq!(plan.preview.required_bytes, 1);
    }

    #[test]
    fn schema_43_migrates_fixed_jobs_and_analyses_atomically() {
        for layout in [Layout::Lf, Layout::Crlf] {
            let mut db = Connection::open_in_memory().unwrap();
            db.execute_batch(&schema_42::current_sql(layout)).unwrap();
            db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
            db.execute(
                "INSERT INTO schema_migrations VALUES(42,?1,0)",
                [schema_42::checksum_for(layout)],
            )
            .unwrap();
            let hash = "a".repeat(64);
            let meeting = Uuid::new_v4().to_string();
            db.execute("INSERT INTO meetings(id,title,lifecycle,created_at,updated_at) VALUES(?1,'旧会議','draft',0,0)", [&meeting]).unwrap();
            db.execute(
                "INSERT INTO vocabulary_scopes VALUES('global',NULL,?1,1,0)",
                [&hash],
            )
            .unwrap();
            db.execute("INSERT INTO vocabulary_entries VALUES('term','global',0,'点検日',NULL,NULL,1,1,0,0)", []).unwrap();
            let snapshots = [
                ("v4", r#"{"schemaVersion":4,"engine":{"prompt":"点検日"}}"#),
                (
                    "v5",
                    r#"{"schemaVersion":5,"mode":"reazonSpeechContinuousVad","engine":{"prompt":"点検日"}}"#,
                ),
                ("plain", r#"{"schemaVersion":4,"engine":{"prompt":""}}"#),
            ];
            for (id, payload) in snapshots {
                db.execute(
                    "INSERT INTO processing_jobs(id,meeting_id,kind,state,operation_id,input_hash,profile_snapshot_json,parameters_json,spec_hash,total_units,created_at,updated_at) VALUES(?1,?2,'transcription','paused',?1,?3,'{}',?4,?3,2,0,0)",
                    params![id,meeting,hash,payload],
                ).unwrap();
            }
            db.execute(
                "INSERT INTO vocabulary_snapshots VALUES('snapshot',?1,'v4','{}',?2,0)",
                params![meeting, hash],
            )
            .unwrap();
            db.execute(
                "INSERT INTO job_checkpoints VALUES('point','v4',1,1,'{}',?1,0)",
                [&hash],
            )
            .unwrap();
            db.execute("INSERT INTO analysis_flows(id,meeting_id,stage,transcription_job_id,plan_json,plan_hash,created_at,updated_at) VALUES('flow',?1,'transcription','v4','{}',printf('%064d',1),0,0)", [&meeting]).unwrap();
            let config = r#"{"vocabulary":{"actualPrompt":"点検日"}}"#;
            let analysis_hash = {
                let tx = db.transaction().unwrap();
                tx.execute("INSERT INTO analysis_revisions(id,meeting_id,revision_no,origin,publication_state,audio_manifest_hash,profile_snapshot_json,config_json,content_hash,schema_version,created_at) VALUES('analysis',?1,1,'engine','building',?2,'{}',?3,?2,1,0)", params![meeting,hash,config]).unwrap();
                tx.execute(
                    "INSERT INTO analysis_vocabulary_diagnostics VALUES('analysis','[{}]')",
                    [],
                )
                .unwrap();
                let actual = revisions::analysis_content_hash(&tx, "analysis").unwrap();
                tx.execute("UPDATE analysis_revisions SET publication_state='committed',content_hash=?1 WHERE id='analysis'", [&actual]).unwrap();
                tx.commit().unwrap();
                actual
            };
            db.authorizer(Some(|context: AuthContext<'_>| match context.action {
                AuthAction::Update {
                    table_name: "schema_migrations",
                    ..
                } => Authorization::Deny,
                _ => Authorization::Allow,
            }))
            .unwrap();
            assert!(migrate(&mut db).is_err());
            db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
                .unwrap();
            assert_eq!(verify_42(&db).unwrap(), layout);
            assert_eq!(
                db.query_row("SELECT state FROM processing_jobs WHERE id='v4'", [], |r| r
                    .get::<_, String>(0))
                    .unwrap(),
                "paused"
            );

            migrate(&mut db).unwrap();
            migrate(&mut db).unwrap();
            assert_eq!(current_layout(&db).unwrap(), layout);
            for (id, payload) in snapshots {
                let (state, saved, code): (String, String, Option<String>) = db
                    .query_row(
                        "SELECT state,parameters_json,error_code FROM processing_jobs WHERE id=?1",
                        [id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .unwrap();
                assert_eq!(saved, payload);
                let retired = id != "plain";
                assert_eq!(state, if retired { "failed" } else { "paused" });
                assert_eq!(code.as_deref(), retired.then_some(RETIRED_JOB_CODE));
            }
            assert_eq!(
                db.query_row(
                    "SELECT checkpoint_hash FROM job_checkpoints WHERE id='point'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
                hash
            );
            assert_eq!(
                db.query_row(
                    "SELECT stage FROM analysis_flows WHERE id='flow'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
                "attention"
            );
            assert!(!db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name LIKE '%vocabulary%')",
                    [],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap());
            let tx = db.transaction().unwrap();
            assert_eq!(
                revisions::analysis_content_hash(&tx, "analysis").unwrap(),
                analysis_hash
            );
            assert_eq!(
                tx.query_row(
                    "SELECT config_json FROM analysis_revisions WHERE id='analysis'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
                config
            );
        }
    }
}
