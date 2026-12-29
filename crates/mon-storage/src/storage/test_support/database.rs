use crate::storage::{with_test_database, Storage};
use rusqlite::params;

#[cfg(any(unix, windows))]
pub use crate::storage::minutes_prompt_preferences::MinutesPromptPreferences;

#[cfg(any(unix, windows))]
pub fn table_count(storage: &Storage, table: &str) -> i64 {
    with_test_database(storage, |db| {
        db.query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name=?1",
            [table],
            |row| row.get(0),
        )
        .unwrap()
    })
}

#[cfg(any(unix, windows))]
pub fn minutes_markdown_count(storage: &Storage, meeting: &str) -> i64 {
    with_test_database(storage, |db| {
        db.query_row(
            "SELECT COUNT(*) FROM minutes_markdown WHERE meeting_id=?1",
            [meeting],
            |row| row.get(0),
        )
        .unwrap()
    })
}

#[cfg(any(unix, windows))]
pub fn minutes_draft_count(storage: &Storage) -> i64 {
    with_test_database(storage, |db| {
        db.query_row(
            "SELECT COUNT(*) FROM working_drafts WHERE target_kind='minutes'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    })
}

#[cfg(any(unix, windows))]
pub fn asset_relative_path(storage: &Storage, asset: &str) -> String {
    with_test_database(storage, |db| {
        db.query_row(
            "SELECT relative_path FROM file_assets WHERE id=?1",
            [asset],
            |row| row.get(0),
        )
        .unwrap()
    })
}

#[cfg(any(unix, windows))]
pub fn corrupt_minutes_prompt_preferences(storage: &Storage) {
    with_test_database(storage, |db| {
        db.execute(
            "UPDATE app_settings SET value_json='{}' WHERE key='minutes_prompt_preferences'",
            [],
        )
        .unwrap()
    });
}

pub fn seed_conflicting_deletion(
    storage: &Storage,
    operation: &str,
    meeting: &str,
    claimed_meeting: &str,
) {
    with_test_database(storage, |db| {
        let claim = serde_json::json!({"scope": {"meetingId": claimed_meeting}});
        db.execute("INSERT INTO maintenance_operations(id,meeting_id,kind,state,target_manifest_json,target_hash,progress_json,created_at,updated_at)
                VALUES(?4,?1,'delete_meeting','attention',?2,?3,'{}',0,0)",
        rusqlite::params![meeting, claim.to_string(), "a".repeat(64), operation]).unwrap();
    });
}

pub fn seed_unfinished_audio_deletion(storage: &Storage, operation: &str, meeting: &str) {
    with_test_database(storage, |db| {
        db.execute("INSERT INTO maintenance_operations(id,meeting_id,kind,state,target_manifest_json,target_hash,progress_json,created_at,updated_at)
                VALUES(?1,?2,'delete_assets','attention','{}',?3,'{}',1,1)",
        params![operation, meeting, "a".repeat(64)]).unwrap();
    });
}

pub fn recover_maintenance(storage: &Storage) {
    with_test_database(storage, |db| {
        db.execute("UPDATE maintenance_operations SET state='recovered'", [])
            .unwrap();
    });
}

pub fn seed_unavailable_old_model(storage: &Storage) {
    with_test_database(storage, |db| {
        db.execute("INSERT INTO model_packages(id,engine,model_name,model_version,source_type,manifest_json,manifest_hash,state) VALUES('old-model','whisper_cpp','old','1','download','{}',?1,'unavailable')", ["a".repeat(64)]).unwrap();
    });
}

pub fn seed_revision_prune_attention(storage: &Storage, operation: &str) {
    with_test_database(storage, |db| {
        db.execute("INSERT INTO maintenance_operations(id,kind,state,target_manifest_json,target_hash,progress_json,created_at,updated_at) VALUES(?1,'prune_revisions','attention','{}',?2,'{}',1,1)", rusqlite::params![operation, "a".repeat(64)]).unwrap();
    });
}

pub fn maintenance_state(storage: &Storage) -> String {
    with_test_database(storage, |db| {
        db.query_row("SELECT state FROM maintenance_operations", [], |r| r.get(0))
            .unwrap()
    })
}

pub fn disable_wal_autocheckpoint(storage: &Storage) {
    with_test_database(storage, |db| {
        db.execute_batch("PRAGMA wal_autocheckpoint=0;").unwrap()
    });
}

pub fn with_database_locked(storage: &Storage, action: impl FnOnce()) {
    with_test_database(storage, |_| action());
}

pub fn set_unrecognized_schema_checksum(storage: &Storage) {
    with_test_database(storage, |db| {
        db.execute("UPDATE schema_migrations SET checksum='unrecognized'", [])
            .unwrap();
    });
}

pub fn recording_session_id(storage: &Storage, meeting: &str) -> String {
    with_test_database(storage, |db| {
        db.query_row(
            "SELECT id FROM recording_sessions WHERE meeting_id=?1",
            [meeting],
            |row| row.get(0),
        )
        .unwrap()
    })
}

pub fn mark_recording_active(storage: &Storage, owner: &str) {
    with_test_database(storage, |db| {
        db.execute(
            "UPDATE recording_sessions SET state='recording' WHERE id=?1",
            [owner],
        )
        .unwrap();
    });
}

pub fn analysis_config(storage: &Storage, candidate: &str) -> rusqlite::Result<String> {
    with_test_database(storage, |db| {
        db.query_row(
            "SELECT config_json FROM analysis_revisions WHERE id=?1",
            [candidate],
            |row| row.get(0),
        )
    })
}

pub fn seed_missing_input_gap(storage: &Storage, track: &str) -> rusqlite::Result<usize> {
    with_test_database(storage, |db| {
        db.execute(
        "INSERT INTO audio_gaps(id,track_id,start_us,end_us,reason_code,recovered) VALUES('fixture-gap',?1,1000000,2000000,'meeting_input_missing',0)", [track],
    )
    })
}

pub fn seed_stale_capture_and_analysis(
    storage: &Storage,
    target: &str,
    lifecycle: &str,
    stale_analysis: &str,
) {
    with_test_database(storage, |db| {
        db.execute(
            "UPDATE meetings SET lifecycle=?2,source_type='recording' WHERE id=?1",
            params![target, lifecycle],
        )
        .unwrap();
        db.execute("INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,created_at,updated_at) VALUES(?1,?2,'recording','system','{}',?1,0,0)",params![uuid::Uuid::new_v4().to_string(),target]).unwrap();
        db.execute("INSERT INTO analysis_revisions(id,meeting_id,revision_no,origin,publication_state,audio_manifest_hash,profile_snapshot_json,config_json,content_hash,schema_version,created_at) VALUES(?1,?2,1,'engine','building',?3,'{}','{}',?3,1,0)",params![stale_analysis,target,"a".repeat(64)]).unwrap();
    });
}

pub fn assert_meeting_deletion_sql_guard(
    storage: &Storage,
    target: &str,
    other: &str,
    queued_id: &str,
    stale_analysis: &str,
) {
    with_test_database(storage, |db| {
        assert!(db
            .execute(
                "UPDATE meetings SET title='FORBIDDEN' WHERE id=?1",
                [target]
            )
            .is_err());
        assert!(db
            .execute(
                "UPDATE processing_jobs SET state='running' WHERE id=?1",
                [queued_id]
            )
            .is_err());
        assert!(db.execute("INSERT INTO job_checkpoints(id,job_id,sequence,completed_units,checkpoint_json,checkpoint_hash,created_at) VALUES('late',?1,1,0,'{}',?2,0)",params![queued_id,"a".repeat(64)]).is_err());
        assert!(db
            .execute("DELETE FROM temp.mon_meeting_deletion_guard", [])
            .is_err());
        assert!(db
            .execute_batch("DROP TRIGGER temp.mon_meeting_guard_meetings_UPDATE")
            .is_err());
        let foreign = db
            .execute(
                "UPDATE meetings SET current_analysis_id=?1 WHERE id=?2",
                params![stale_analysis, other],
            )
            .unwrap_err();
        assert!(
            foreign.to_string().contains("meeting_deletion_reserved"),
            "{foreign}"
        );
        assert!(db
            .execute(
                "UPDATE meetings SET title='別会議は保存可能' WHERE id=?1",
                [other]
            )
            .is_ok());
    });
}

pub fn edit_retained_meeting(storage: &Storage, other: &str) {
    with_test_database(storage, |db| {
        db.execute(
            "UPDATE meetings SET title='保持した別会議' WHERE id=?1",
            [other],
        )
        .unwrap();
    });
}

/// 解析版の発言に、発言の長さへ均等に並べた文字ごとの時刻を付ける。
/// 試験用の文字起こしのワーカーは時刻を返さない。
#[cfg(any(unix, windows))]
pub fn set_char_times(storage: &Storage, analysis: &str) {
    use mon_core::char_times::{CharTimes, TimeSource};
    with_test_database(storage, |db| {
        let trigger: String = db
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name='utterances_frozen_update'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        db.execute_batch("DROP TRIGGER utterances_frozen_update")
            .unwrap();
        let rows: Vec<(String, String, i64)> = db
            .prepare("SELECT id,recognized_text,end_us-start_us FROM utterances WHERE analysis_revision_id=?1")
            .unwrap()
            .query_map([analysis], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for (id, text, length) in rows {
            let letters: Vec<_> = text.chars().map(String::from).collect();
            let step = length / letters.len() as i64;
            let tokens = letters
                .iter()
                .enumerate()
                .map(|(index, letter)| (index as i64 * step, letter.as_str()));
            let times = CharTimes::from_tokens(TimeSource::SenseVoice, &text, tokens).unwrap();
            db.execute(
                "UPDATE utterances SET char_times=?1 WHERE id=?2",
                params![times.encode(), id],
            )
            .unwrap();
        }
        db.execute_batch(&trigger).unwrap();
    });
}

/// 解析版のIDと、その中身（発言・話者・区間・手の割り当て・声の照合結果）の行数。
#[cfg(any(unix, windows))]
pub fn analysis_contents(storage: &Storage) -> Vec<(String, i64)> {
    with_test_database(storage, |db| {
        db.prepare(
            "SELECT a.id,
               (SELECT COUNT(*) FROM utterances WHERE analysis_revision_id=a.id)
               +(SELECT COUNT(*) FROM speakers WHERE analysis_revision_id=a.id)
               +(SELECT COUNT(*) FROM speaker_segments WHERE analysis_revision_id=a.id)
               +(SELECT COUNT(*) FROM diarization_manual_assignments WHERE analysis_id=a.id)
               +(SELECT COUNT(*) FROM voice_matches WHERE analysis_revision_id=a.id)
             FROM analysis_revisions a ORDER BY a.rowid",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    })
}

/// 会議のフォルダー直下の `folder` にある、登録済みのファイルの数。
#[cfg(any(unix, windows))]
pub fn registered_files(storage: &Storage, folder: &str) -> i64 {
    with_test_database(storage, |db| {
        db.query_row(
            "SELECT COUNT(*) FROM file_assets WHERE relative_path LIKE 'meetings/%/'||?1||'/%'",
            [folder],
            |row| row.get(0),
        )
        .unwrap()
    })
}
