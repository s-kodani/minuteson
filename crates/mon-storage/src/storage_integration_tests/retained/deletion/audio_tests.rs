use super::*;
use crate::storage::{
    analysis::tests as analysis_fixture, current_minutes_fixture as minutes_fixture,
};
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
use std::{cell::Cell, path::PathBuf};

pub struct Fixture {
    pub storage: Storage,
    pub meeting: String,
    pub(super) session: String,
    pub(super) track: String,
    pub(super) asset: String,
    pub path: PathBuf,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    pub(super) base: tempfile::TempDir,
}
impl Fixture {
    pub fn use_long_audio_path(&mut self) {
        let prefix = format!("meetings/{}/long/", self.meeting);
        let remaining = 256 - prefix.len() - "/a.caf".len();
        let padding = format!(
            "{}{}",
            "あ".repeat(remaining / 3),
            "a".repeat(remaining % 3)
        );
        let relative = format!("{prefix}{padding}/a.caf");
        assert_eq!(relative.len(), 256);
        let next = self.storage.root().join(&relative);
        std::fs::create_dir_all(next.parent().unwrap()).unwrap();
        std::fs::rename(&self.path, &next).unwrap();
        self.storage
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE file_assets SET relative_path=?2 WHERE id=?1",
                params![self.asset, relative],
            )
            .unwrap();
        self.path = next;
    }
    // Read-only fixture evidence; keep Storage's connection private to storage.
    pub fn original_deletion_record(&self, operation: &str) -> (String, String, i64, i64, i64) {
        self.storage.connection.lock().unwrap().query_row(
            "SELECT target_manifest_json,target_hash,consent_at,created_at,rowid FROM maintenance_operations WHERE id=?1",
            [operation], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
        ).unwrap()
    }
    pub fn corrupt_operation_header(&self, operation: &str, header: &str) {
        let mut db = self.storage.connection.lock().unwrap();
        // Fault injection on this fixture's private DB only. Restore the real
        // readonly fence before exposing the corrupt record to product code.
        db.authorizer(
            None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>,
        )
        .unwrap();
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER,
            false,
        )
        .unwrap();
        db.execute_batch("PRAGMA ignore_check_constraints=ON")
            .unwrap();
        db.execute(
            "UPDATE maintenance_operations SET target_manifest_json=?2 WHERE id=?1",
            params![operation, header],
        )
        .unwrap();
        db.execute_batch("PRAGMA ignore_check_constraints=OFF")
            .unwrap();
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER,
            true,
        )
        .unwrap();
        self.storage.deletion_fence.arm(&mut db).unwrap();
    }
    pub fn reopen(self) -> Self {
        let Self {
            base,
            storage,
            meeting,
            session,
            track,
            asset,
            path,
        } = self;
        let root = storage.root().to_path_buf();
        drop(storage);
        let storage = Storage::open(root).unwrap();
        Self {
            base,
            storage,
            meeting,
            session,
            track,
            asset,
            path,
        }
    }
    pub fn unregistered_audio(&self) -> PathBuf {
        self.file(&format!("audio/{}/system.caf", self.session), None)
    }
    pub fn operation_count(&self) -> i64 {
        self.storage
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM maintenance_operations WHERE kind='delete_assets'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }
    pub fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        let storage = Storage::open(base.path().join("root")).unwrap();
        let meeting = storage.create_meeting("PRIVATE MEETING TITLE").unwrap().id;
        let session = uuid::Uuid::new_v4().to_string();
        let track = uuid::Uuid::new_v4().to_string();
        let relative = PathBuf::from(format!("meetings/{meeting}/audio/{session}/microphone.caf"));
        let path = storage.root().join(&relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"PRIVATE AUDIO BODY").unwrap();
        let asset = storage
            .register_ready_meeting_asset(&meeting, &relative, "audio/x-caf")
            .unwrap()
            .id;
        {
            let db = storage.connection.lock().unwrap();
            db.execute("UPDATE meetings SET source_type='recording',lifecycle='recorded',duration_us=1000000 WHERE id=?1",params![meeting]).unwrap();
            db.execute("INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,audio_manifest_hash,created_at,updated_at) VALUES(?1,?2,'saved','system','{}',?1,?3,0,0)",params![session,meeting,"a".repeat(64)]).unwrap();
            db.execute("INSERT INTO audio_tracks(id,meeting_id,session_id,kind,format,sample_rate,channels,state,created_at,updated_at) VALUES(?1,?2,?3,'mic','caf',48000,1,'ready',0,0)",params![track,meeting,session]).unwrap();
            db.execute("INSERT INTO audio_chunks(id,meeting_id,track_id,file_asset_id,sequence,start_us,end_us,frame_count,sample_rate,channels,state,created_at) VALUES(?1,?2,?3,?4,0,0,1000000,48000,48000,1,'ready',0)",params![uuid::Uuid::new_v4().to_string(),meeting,track,asset]).unwrap();
        }
        Self {
            base,
            storage,
            meeting,
            session,
            track,
            asset,
            path,
        }
    }
    pub fn directory(&self) -> PathBuf {
        self.storage.root().join("meetings").join(&self.meeting)
    }
    pub fn file(&self, path: &str, media: Option<&str>) -> PathBuf {
        let full = self.directory().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, b"PRIVATE FILE CONTENT").unwrap();
        if let Some(media) = media {
            self.storage
                .register_ready_meeting_asset(
                    &self.meeting,
                    &mon_native::test_support::slash(
                        full.strip_prefix(self.storage.root()).unwrap(),
                    ),
                    media,
                )
                .unwrap();
        }
        full
    }
    pub(super) fn job(&self, kind: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.storage.connection.lock().unwrap().execute("INSERT INTO processing_jobs(id,meeting_id,kind,state,operation_id,input_hash,profile_snapshot_json,parameters_json,spec_hash,created_at,updated_at) VALUES(?1,?2,?3,'failed',?1,?4,'{}',CASE ?3 WHEN 'diarization' THEN '{\"schemaVersion\":3}' WHEN 'minutes_generation' THEN '{\"generation\":{\"schemaVersion\":9}}' ELSE '{\"schemaVersion\":4}' END,?4,1,1)",params![id,self.meeting,kind,"a".repeat(64)]).unwrap();
        id
    }
    pub(super) fn census(&self) -> Census {
        Census::capture(
            &self.storage,
            &self.meeting,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap()
    }
    pub(super) fn preview(&self) -> Preview {
        self.census()
            .preview(&uuid::Uuid::new_v4().to_string())
            .unwrap()
    }
    /// 計測用：登録済みの音声を、指定の大きさの WAV に差し替える。DB の大きさと
    /// ハッシュも合わせるので、登録内容と実体は一致したままになる。
    pub fn resize_audio(&self, bytes: u64) {
        use std::io::Write;
        let mut wave = crate::audio::wave::header(16000).unwrap();
        let mut file = std::fs::File::create(&self.path).unwrap();
        let block: Vec<u8> = (0..1_048_576u32)
            .map(|n| (n.wrapping_mul(31)) as u8)
            .collect();
        let mut remaining = bytes.saturating_sub(wave.len() as u64);
        file.write_all(&wave).unwrap();
        wave.clear();
        while remaining > 0 {
            let n = remaining.min(block.len() as u64) as usize;
            file.write_all(&block[..n]).unwrap();
            remaining -= n as u64;
        }
        file.sync_all().unwrap();
        drop(file);
        let (size, hash) = crate::storage::hash_file(&self.path).unwrap();
        self.storage
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE file_assets SET size_bytes=?2,content_hash=?3 WHERE id=?1",
                params![self.asset, size, hash],
            )
            .unwrap();
    }
    pub fn documents(&self) {
        // Analysis admission requires a committed canonical WAV. Keep this
        // deletion fixture's one audio asset and its identity, but replace the
        // placeholder PCM and register the same publication evidence as production.
        let mut wave = crate::audio::wave::header(16000).unwrap();
        wave.resize(wave.len() + 32000, 0);
        std::fs::write(&self.path, &wave).unwrap();
        let (bytes, hash) = crate::storage::hash_file(&self.path).unwrap();
        let relative = PathBuf::from(format!("meetings/{}/analysis-source.json", self.meeting));
        std::fs::write(self.storage.root().join(&relative), b"{}").unwrap();
        let manifest = self
            .storage
            .register_ready_meeting_asset(&self.meeting, &relative, "application/json")
            .unwrap();
        {
            let db = self.storage.connection.lock().unwrap();
            db.execute("UPDATE file_assets SET media_type='audio/wav',size_bytes=?2,content_hash=?3 WHERE id=?1", params![self.asset,bytes,hash]).unwrap();
            db.execute("UPDATE audio_tracks SET kind='processed',format='wav',sample_rate=16000 WHERE id=?1", [&self.track]).unwrap();
            db.execute(
                "UPDATE audio_chunks SET frame_count=16000,sample_rate=16000 WHERE track_id=?1",
                [&self.track],
            )
            .unwrap();
            db.execute(
                "UPDATE recording_sessions SET audio_manifest_hash=?2 WHERE id=?1",
                params![self.session, manifest.content_hash],
            )
            .unwrap();
            db.execute(
                "INSERT INTO meeting_audio_commits VALUES(?1,?2,?3,?4,16000,'{}','[]','cleaned',0)",
                params![self.meeting, self.track, manifest.id, manifest.content_hash],
            )
            .unwrap();
        }
        let mut input = analysis_fixture::input();
        input.audio_manifest_hash = manifest.content_hash;
        for segment in &mut input.segments {
            segment.track_id = self.track.clone();
        }
        for utterance in &mut input.utterances {
            utterance.track_id = self.track.clone();
            utterance.text = "PRIVATE TRANSCRIPT BODY".into();
        }
        let analysis = self
            .storage
            .create_analysis_candidate(&self.meeting, input)
            .unwrap();
        self.storage
            .commit_analysis_candidate(&self.meeting, &analysis, 0, false)
            .unwrap();
        self.storage
            .create_transcript_draft(&self.meeting, &analysis)
            .unwrap();
        minutes_fixture::save(
            &self.storage,
            &self.meeting,
            "# 音声削除後も保持する人間本文\n",
        );
    }
}

impl Default for Fixture {
    fn default() -> Self {
        Self::new()
    }
}

#[test]
fn documents_fixture_has_verified_canonical_audio_and_keeps_one_deletion_target() {
    let f = Fixture::new();
    f.documents();
    let plan = f
        .storage
        .verify_canonical_audio(&f.meeting, &crate::storage::test_support::never_cancelled)
        .unwrap();
    assert_eq!(plan.tracks[0].id, f.track);
    assert_eq!(plan.tracks[0].chunks[0].frames, 16000);
    assert_eq!(f.preview().audio_files, 1);
}

fn entry<'a>(preview: &'a Preview, suffix: &str) -> &'a Entry {
    preview
        .entries
        .iter()
        .find(|entry| entry.relative_path.ends_with(suffix))
        .unwrap()
}

#[cfg(feature = "test-support")]
pub(in crate::storage) fn audio_only_deletion_keeps_documents_and_originals_after_reopen() {
    use crate::analysis_worker::AnalysisController;
    let fixture = Fixture::new();
    fixture.documents();
    let retained = fixture.file(
        &format!("audio/{}/manifest.json", fixture.session),
        Some("application/json"),
    );
    let retained_bytes = std::fs::read(&retained).unwrap();
    let original = fixture.base.path().join("external-original.wav");
    std::fs::write(&original, b"KEEP EXTERNAL ORIGINAL").unwrap();
    let documents = || {
        let db = fixture.storage.connection.lock().unwrap();
        Scope::capture(&db, &fixture.meeting, "", &|| false)
            .unwrap()
            .tables
            .into_iter()
            .filter(|table| {
                !["audio_chunks", "audio_tracks", "file_assets"].contains(&table.name.as_str())
            })
            .collect::<Vec<_>>()
    };
    let before = documents();
    let lease = AnalysisController::default()
        .begin_data_maintenance(false, false, || false)
        .unwrap();
    let operation = uuid::Uuid::new_v4().to_string();
    intent::prepare(
        &fixture.storage,
        &operation,
        &fixture.census(),
        intent::Policy {
            include_unregistered_audio: false,
            retain_unclassified: true,
        },
        &lease,
        &|| false,
    )
    .unwrap();
    intent::removal::start(&fixture.storage, &operation, &lease, &|| false).unwrap();
    assert!(
        intent::removal::run(&fixture.storage, &operation, &lease, &|| false)
            .unwrap()
            .files_removed()
    );
    assert!(
        intent::removal::completion::finish(&fixture.storage, &operation, &lease, &|| false)
            .unwrap()
            .completed()
    );
    assert_eq!(documents(), before);
    assert!(!fixture.path.exists());
    assert_eq!(std::fs::read(&retained).unwrap(), retained_bytes);
    assert_eq!(std::fs::read(&original).unwrap(), b"KEEP EXTERNAL ORIGINAL");
    drop(lease);
    let fixture = fixture.reopen();
    assert!(fixture
        .storage
        .get_meeting(&fixture.meeting)
        .unwrap()
        .is_some());
    let availability = fixture
        .storage
        .meeting_deletion_availability(std::slice::from_ref(&fixture.meeting))
        .unwrap();
    assert_eq!(availability[0].audio_deleted, Some(true));
    assert!(!fixture.path.exists());
}

#[test]
fn audio_only_census_keeps_documents_history_external_originals_and_neighbors_without_payloads() {
    let f = Fixture::new();
    f.documents();
    let manifest = f.file(
        &format!("audio/{}/manifest.json", f.session),
        Some("application/json"),
    );
    let external = f.base.path().join("external.md");
    let original = f.base.path().join("original.m4a");
    std::fs::write(&external, b"PRIVATE EXTERNAL EXPORT").unwrap();
    std::fs::write(&original, b"PRIVATE EXTERNAL ORIGINAL").unwrap();
    let other = f.storage.create_meeting("NEIGHBOR").unwrap().id;
    let other_file = f
        .storage
        .root()
        .join(format!("meetings/{other}/untouched.caf"));
    std::fs::create_dir_all(other_file.parent().unwrap()).unwrap();
    std::fs::write(&other_file, b"PRIVATE NEIGHBOR AUDIO").unwrap();
    // Export destinations are counted but never copied into the review or opened.
    f.storage.connection.lock().unwrap().execute("INSERT INTO export_records(id,meeting_id,request_hash,exported_content_hash,output_content_hash,output_size_bytes,format,destination_path,state,created_at,updated_at,exported_at) VALUES(?1,?2,?3,?3,?3,1,'markdown',?4,'succeeded',1,1,1)",params![uuid::Uuid::new_v4().to_string(),f.meeting,"b".repeat(64),external.to_str().unwrap()]).unwrap();
    let census = f.census();
    let preview = census.preview(&uuid::Uuid::new_v4().to_string()).unwrap();
    assert!(!preview.execute_allowed);
    assert_eq!(preview.audio_files, 1);
    assert_eq!(preview.tracks[0].id, f.track);
    assert_eq!(
        (preview.tracks[0].chunks, preview.tracks[0].duration_us),
        (1, 1_000_000)
    );
    assert_eq!(preview.retained.minutes_revisions, 1);
    assert_eq!(preview.retained.analysis_revisions, 1);
    assert_eq!(preview.retained.utterances, 1);
    assert_eq!(preview.retained.drafts, 1);
    assert_eq!(preview.retained.jobs, 0);
    assert!(f
        .storage
        .get_minutes_markdown(&f.meeting)
        .unwrap()
        .is_some());
    assert_eq!(preview.retained.external_export_records, 1);
    assert_eq!(
        entry(&preview, "manifest.json").disposition,
        Disposition::Retain
    );
    let encoded = serde_json::to_string(&preview).unwrap();
    for secret in [
        "PRIVATE",
        external.to_str().unwrap(),
        original.to_str().unwrap(),
        other.as_str(),
    ] {
        assert!(!encoded.contains(secret));
    }
    census
        .verify(&f.storage, &crate::storage::test_support::never_cancelled)
        .unwrap();
    assert_eq!(f.preview().census_hash, preview.census_hash);
    for file in [&f.path, &manifest, &external, &original, &other_file] {
        assert!(file.is_file());
    }
    assert_eq!(f.storage.list_meetings().unwrap().len(), 2);
    assert!(f
        .storage
        .get_minutes_markdown(&f.meeting)
        .unwrap()
        .is_some());
}

#[test]
fn audio_only_census_includes_processed_tracks_and_registered_audio_outside_producer_layout() {
    let f = Fixture::new();
    let file = f.file("arbitrary/nested/processed.flac", Some("audio/flac"));
    let db = f.storage.connection.lock().unwrap();
    let asset: String = db
        .query_row(
            "SELECT id FROM file_assets WHERE relative_path=?1",
            params![file
                .strip_prefix(f.storage.root())
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/")],
            |r| r.get(0),
        )
        .unwrap();
    let track = uuid::Uuid::new_v4().to_string();
    db.execute("INSERT INTO audio_tracks(id,meeting_id,session_id,kind,format,sample_rate,channels,state,created_at,updated_at) VALUES(?1,?2,?3,'processed','flac',48000,1,'ready',0,0)",params![track,f.meeting,f.session]).unwrap();
    db.execute("INSERT INTO audio_chunks(id,meeting_id,track_id,file_asset_id,sequence,start_us,end_us,frame_count,sample_rate,channels,state,created_at) VALUES(?1,?2,?3,?4,0,0,1000000,48000,48000,1,'ready',0)",params![uuid::Uuid::new_v4().to_string(),f.meeting,track,asset]).unwrap();
    db.execute(
        "INSERT INTO track_inputs VALUES(?1,?2,?3,'source')",
        params![f.meeting, track, f.track],
    )
    .unwrap();
    drop(db);
    f.file("not-a-chunk/orphan.wav", Some("audio/wav"));
    let preview = f.preview();
    assert_eq!(preview.tracks.len(), 2);
    assert_eq!(preview.audio_files, 3);
    assert_eq!(
        entry(&preview, "processed.flac").disposition,
        Disposition::RegisteredAudio
    );
    assert_eq!(
        entry(&preview, "orphan.wav").disposition,
        Disposition::RegisteredAudio
    );
}

#[test]
fn audio_only_census_accounts_for_recording_leftovers_and_pcm_but_not_result_text_or_logs() {
    let f = Fixture::new();
    let job = f.job("transcription");
    let diarization = f.job("diarization");
    for id in [&job, &diarization] {
        let unit = format!("analysis/{id}/unit-0-{}", uuid::Uuid::new_v4());
        for leaf in ["input.wav", "result.json", "stdout.log", "stderr.log"] {
            f.file(&format!("{unit}/{leaf}"), None);
        }
    }
    f.file(&format!("audio/{}/system.caf", f.session), None);
    f.file(&format!("audio/{}/manifest.json", f.session), None);
    f.file(&format!("audio/{}/input-events.json", f.session), None);
    f.file(&format!("audio/{}/input-notices.json", f.session), None);
    f.file(&format!("audio/{}/input-notices.lock", f.session), None);
    f.file(
        &format!("audio/{}/.input-notices-unowned.tmp", f.session),
        None,
    );
    f.file(
        &format!("audio/{}/.input-events-unowned.tmp", f.session),
        None,
    );
    f.file("audio/unknown-speaker.wav", None);
    let preview = f.preview();
    assert_eq!(preview.audio_files, 4);
    assert_eq!(preview.unregistered_audio_files, 3);
    assert_eq!(
        preview
            .entries
            .iter()
            .filter(|e| e.disposition == Disposition::AnalysisPcm)
            .count(),
        2
    );
    assert_eq!(
        entry(&preview, "system.caf").disposition,
        Disposition::ProducerAudioLeftover
    );
    assert_eq!(
        entry(&preview, "manifest.json").disposition,
        Disposition::Retain
    );
    assert_eq!(
        entry(&preview, "input-events.json").disposition,
        Disposition::Retain
    );
    for name in ["input-notices.json", "input-notices.lock"] {
        assert_eq!(entry(&preview, name).disposition, Disposition::Retain);
    }
    assert_eq!(
        entry(&preview, ".input-notices-unowned.tmp").disposition,
        Disposition::Unclassified
    );
    assert_eq!(
        entry(&preview, ".input-events-unowned.tmp").disposition,
        Disposition::Unclassified
    );
    for e in &preview.entries {
        if e.relative_path.ends_with("result.json") || e.relative_path.ends_with(".log") {
            assert_eq!(e.disposition, Disposition::Retain);
        }
    }
    assert_eq!(
        entry(&preview, "unknown-speaker.wav").disposition,
        Disposition::Unclassified
    );
    assert_eq!(preview.unclassified_files, 3);
}

#[test]
fn audio_only_census_accounts_for_current_import_files_and_retains_unknown_leftovers() {
    let f = Fixture::new();
    // An independent import-source meeting; the external source is not in DB.
    let meeting = f.storage.create_meeting("IMPORT").unwrap().id;
    let import = uuid::Uuid::new_v4().to_string();
    let db = f.storage.connection.lock().unwrap();
    db.execute(
        "UPDATE meetings SET source_type='audio_import',lifecycle='imported' WHERE id=?1",
        params![meeting],
    )
    .unwrap();
    db.execute("INSERT INTO audio_imports(id,meeting_id,state,original_file_name,detected_format,created_at,updated_at) VALUES(?1,?2,'failed','PRIVATE ORIGINAL NAME','flac',1,1)",params![import,meeting]).unwrap();
    drop(db);
    let directory = f
        .storage
        .root()
        .join(format!("meetings/{meeting}/imports/{import}"));
    std::fs::create_dir_all(&directory).unwrap();
    for leaf in [
        "original.flac",
        "audio.flac",
        ".mon-flac-fixture.part",
        "decoded.caf",
        "manifest.json",
    ] {
        std::fs::write(directory.join(leaf), b"PRIVATE IMPORT").unwrap();
    }
    let original = f
        .storage
        .register_ready_meeting_asset(
            &meeting,
            &mon_native::test_support::slash(
                directory
                    .join("original.flac")
                    .strip_prefix(f.storage.root())
                    .unwrap(),
            ),
            "audio/flac",
        )
        .unwrap();
    f.storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE audio_imports SET original_asset_id=?2 WHERE id=?1",
            params![import, original.id],
        )
        .unwrap();
    let preview = Census::capture(
        &f.storage,
        &meeting,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap()
    .preview(&uuid::Uuid::new_v4().to_string())
    .unwrap();
    assert_eq!(preview.audio_files, 2);
    assert_eq!(preview.unclassified_files, 2);
    assert_eq!(
        entry(&preview, "original.flac").disposition,
        Disposition::RegisteredAudio
    );
    assert_eq!(
        entry(&preview, "decoded.caf").disposition,
        Disposition::ProducerAudioLeftover
    );
    assert_eq!(
        entry(&preview, "manifest.json").disposition,
        Disposition::Retain
    );
    for unknown in ["audio.flac", ".mon-flac-fixture.part"] {
        assert_eq!(
            entry(&preview, unknown).disposition,
            Disposition::Unclassified
        );
        assert_eq!(
            std::fs::read(directory.join(unknown)).unwrap(),
            b"PRIVATE IMPORT"
        );
    }
    assert!(!serde_json::to_string(&preview).unwrap().contains("PRIVATE"));
}

#[test]
fn audio_only_census_distinguishes_missing_and_changed_audio_and_keeps_the_original_registration() {
    let f = Fixture::new();
    let missing = f.file("missing.flac", Some("audio/flac"));
    std::fs::remove_file(&missing).unwrap();
    std::fs::write(&f.path, b"CHANGED AUDIO").unwrap();
    let preview = f.preview();
    assert_eq!(
        (
            preview.audio_files,
            preview.missing_audio_files,
            preview.changed_audio_files
        ),
        (2, 1, 1)
    );
    let missing = entry(&preview, "missing.flac");
    assert!(!missing.present && !missing.changed);
    assert!(missing.bytes.is_none() && missing.sha256.is_none() && missing.asset_id.is_some());
    let changed = entry(&preview, "microphone.caf");
    assert!(changed.present && changed.changed);
    let state: String = f
        .storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT state FROM file_assets WHERE id=?1",
            params![f.asset],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "ready");
}

#[test]
fn audio_only_census_reads_no_content_and_checks_registered_audio_by_size_and_metadata() {
    let f = Fixture::new();
    let retained = f.file("notes.json", Some("application/json"));
    let _measure = crate::operation_observation::Scope::enter("test", |_| {});
    let census = f.census();
    // 消す音声も残すファイルも、中身は読まない。
    assert_eq!(crate::operation_observation::measurements(), (0, 0));
    let preview = census.preview(&uuid::Uuid::new_v4().to_string()).unwrap();
    assert!(preview
        .entries
        .iter()
        .all(|entry| entry.present && entry.sha256.is_none() && !entry.changed));
    // 大きさが同じで中身だけが違う登録音声は、変更とは判定しない。
    let modified = std::fs::metadata(&f.path).unwrap().modified().unwrap();
    std::fs::write(&f.path, b"PRIVATE AUDIO BODX").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&f.path)
        .unwrap()
        .set_modified(modified + std::time::Duration::from_secs(2))
        .unwrap();
    assert_eq!(f.preview().changed_audio_files, 0);
    // 大きさが違えば変更と判定する。
    std::fs::write(&f.path, b"PRIVATE AUDIO").unwrap();
    assert_eq!(f.preview().changed_audio_files, 1);
    // 確認の後で更新日時が変わった音声と、残すファイルは、確認と一致しなくなる。
    assert!(census
        .verify(&f.storage, &crate::storage::test_support::never_cancelled)
        .is_err());
    let census = f.census();
    let modified = std::fs::metadata(&retained).unwrap().modified().unwrap();
    std::fs::File::options()
        .write(true)
        .open(&retained)
        .unwrap()
        .set_modified(modified + std::time::Duration::from_secs(2))
        .unwrap();
    assert!(census
        .verify(&f.storage, &crate::storage::test_support::never_cancelled)
        .is_err());
}

#[test]
fn native_raw_audio_census_uses_exact_names_and_session_membership_and_retains_evidence() {
    let f = Fixture::new();
    let mut raw_paths = Vec::new();
    for lane in ["microphone", "system"] {
        // Highest canonical sequence is admitted too; no reading of raw JSON
        // is needed to request deletion of damaged/unsealed private audio.
        for sequence in [1, 32768] {
            raw_paths.push(f.file(
                &format!("audio/{}/raw-{lane}-{sequence:08}.caf", f.session),
                None,
            ));
            f.file(
                &format!("audio/{}/raw-{lane}-{sequence:08}.json", f.session),
                None,
            );
        }
        f.file(&format!("audio/{}/raw-{lane}.json", f.session), None);
    }
    for leaf in ["partial-flac.json", ".final-flac.lock"] {
        f.file(&format!("audio/{}/{leaf}", f.session), None);
    }
    let unknown = [
        "raw-system-00000000.caf",
        "raw-system-00032769.caf",
        "raw-system-1.caf",
        "raw-system-000000001.caf",
        "raw-system-0000000x.caf",
        "raw-system-00000001.caf.part",
        "raw-other-00000001.caf",
        // Do not alias the existing lowercase sequence 1 on case-insensitive
        // macOS volumes: an alias is one object, not another unknown file.
        "RAW-system-00000005.caf",
    ];
    let mut unknown_paths = Vec::new();
    for leaf in unknown {
        unknown_paths.push(f.file(&format!("audio/{}/{leaf}", f.session), None));
    }
    f.file(
        &format!("audio/{}/raw-system-00000002.caf", uuid::Uuid::new_v4()),
        None,
    );
    f.file(
        &format!("audio/{}/nested/raw-system-00000003.caf", f.session),
        None,
    );
    f.file(
        &format!("audio/{}/raw-system-00000004.caf", f.session),
        Some("text/plain"),
    );
    let preview = f.preview();
    assert_eq!(preview.audio_files, 5);
    assert_eq!(preview.unregistered_audio_files, 4);
    assert_eq!(preview.unclassified_files, unknown.len() + 2);
    for path in unknown_paths {
        let item = preview
            .entries
            .iter()
            .find(|item| f.storage.root().join(&item.relative_path) == path)
            .unwrap();
        assert_eq!(item.disposition, Disposition::Unclassified);
    }
    for path in raw_paths {
        let item = preview
            .entries
            .iter()
            .find(|item| f.storage.root().join(&item.relative_path) == path)
            .unwrap();
        assert_eq!(item.disposition, Disposition::ProducerAudioLeftover);
    }
    for item in preview.entries.iter().filter(|item| {
        item.relative_path.ends_with(".json")
            || item.relative_path.ends_with(".lock")
            || item.relative_path.ends_with("00000004.caf")
    }) {
        assert_eq!(item.disposition, Disposition::Retain);
    }
}

#[test]
fn single_wav_audio_census_requires_session_membership_and_retains_recovery_proofs() {
    let f = Fixture::new();
    f.file(&format!("audio/{}/recording.wav", f.session), None);
    for leaf in [
        "single-wav-owner.json",
        "single-wav.json",
        "wav-00000001.json",
        "wav-00032768.json",
        "wav-00032769.json",
        "wav-00065536.json",
    ] {
        f.file(&format!("audio/{}/{leaf}", f.session), None);
    }
    for leaf in [
        "recording.wav.part",
        "wav-00000000.json",
        "wav-00065537.json",
        "wav-1.json",
    ] {
        f.file(&format!("audio/{}/{leaf}", f.session), None);
    }
    f.file(
        &format!("audio/{}/recording.wav", uuid::Uuid::new_v4()),
        None,
    );
    f.file(&format!("audio/{}/nested/recording.wav", f.session), None);
    let preview = f.preview();
    assert_eq!(preview.audio_files, 2);
    assert_eq!(preview.unregistered_audio_files, 1);
    assert_eq!(preview.unclassified_files, 6);
    let expected = format!("meetings/{}/audio/{}/recording.wav", f.meeting, f.session);
    assert_eq!(
        preview
            .entries
            .iter()
            .find(|item| item.relative_path == expected)
            .unwrap()
            .disposition,
        Disposition::ProducerAudioLeftover
    );
    for leaf in [
        "single-wav-owner.json",
        "single-wav.json",
        "wav-00000001.json",
        "wav-00032768.json",
        "wav-00032769.json",
        "wav-00065536.json",
    ] {
        assert_eq!(entry(&preview, leaf).disposition, Disposition::Retain);
    }
}

#[test]
fn audio_only_census_never_promotes_unknown_files_from_extensions_or_neighbor_session_ids() {
    let f = Fixture::new();
    f.file("notes/audio.wav", None);
    f.file(
        &format!("audio/{}/microphone.caf", uuid::Uuid::new_v4()),
        None,
    );
    f.file(
        &format!(
            "analysis/{}/unit-0-{}/input.wav",
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4()
        ),
        None,
    );
    f.file("registered-document.wav", Some("text/plain"));
    let preview = f.preview();
    assert_eq!(preview.audio_files, 1);
    assert_eq!(preview.unclassified_files, 3);
    assert_eq!(
        entry(&preview, "registered-document.wav").disposition,
        Disposition::Retain
    );
}

#[test]
fn audio_only_census_rejects_audio_reference_to_non_audio_asset() {
    let f = Fixture::new();
    f.storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE file_assets SET media_type='text/plain' WHERE id=?1",
            params![f.asset],
        )
        .unwrap();
    assert!(Census::capture(
        &f.storage,
        &f.meeting,
        &crate::storage::test_support::never_cancelled
    )
    .unwrap_err_string()
    .contains("種類"));
    assert!(f.path.is_file());
}

#[test]
fn audio_only_census_rejects_manifest_misclassification_instead_of_erasing_provenance() {
    let f = Fixture::new();
    let manifest = f.file(
        &format!("audio/{}/manifest.json", f.session),
        Some("application/json"),
    );
    let db = f.storage.connection.lock().unwrap();
    let (id, hash): (String, String) = db
        .query_row(
            "SELECT id,content_hash FROM file_assets WHERE relative_path=?1",
            params![manifest
                .strip_prefix(f.storage.root())
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/")],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    db.execute(
        "UPDATE recording_sessions SET audio_manifest_hash=?2 WHERE id=?1",
        params![f.session, hash],
    )
    .unwrap();
    drop(db);
    assert_eq!(
        entry(&f.preview(), "manifest.json").disposition,
        Disposition::Retain
    );
    f.storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE file_assets SET media_type='audio/wav' WHERE id=?1",
            params![id],
        )
        .unwrap();
    assert!(Census::capture(
        &f.storage,
        &f.meeting,
        &crate::storage::test_support::never_cancelled
    )
    .unwrap_err_string()
    .contains("manifest"));
    assert!(manifest.is_file() && f.path.is_file());
}

#[test]
fn audio_only_census_makes_no_sql_changes_even_with_saved_document_edits_and_failed_jobs() {
    let f = Fixture::new();
    f.documents();
    f.job("diarization");
    let changes = f.storage.connection.lock().unwrap().total_changes();
    let census = f.census();
    let preview = census.preview(&uuid::Uuid::new_v4().to_string()).unwrap();
    census
        .verify(&f.storage, &crate::storage::test_support::never_cancelled)
        .unwrap();
    assert_eq!(
        f.storage.connection.lock().unwrap().total_changes(),
        changes
    );
    assert!(!preview.execute_allowed);
    assert!(f.path.is_file());
}

#[test]
fn audio_only_census_invalidates_changed_audio_retained_document_unknown_file_and_track_state() {
    for mode in 0..4 {
        let f = Fixture::new();
        let retained = f.file("notes.json", Some("application/json"));
        let census = f.census();
        match mode {
            0 => std::fs::write(&f.path, b"CHANGED AUDIO").unwrap(),
            1 => std::fs::write(&retained, b"CHANGED RETAINED NOTES").unwrap(),
            2 => {
                f.file("new-unknown.wav", None);
            }
            _ => {
                f.storage
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE audio_tracks SET state='interrupted' WHERE id=?1",
                        params![f.track],
                    )
                    .unwrap();
            }
        }
        assert!(census
            .verify(&f.storage, &crate::storage::test_support::never_cancelled)
            .is_err());
        assert!(f.path.is_file() && retained.is_file());
    }
}

#[test]
fn audio_only_census_requires_new_review_after_edits_to_retained_text() {
    let f = Fixture::new();
    f.documents();
    let census = f.census();
    let draft = f
        .storage
        .load_transcript_draft(&f.meeting)
        .unwrap()
        .unwrap();
    let mut payload = draft.payload.clone();
    let analysis = f
        .storage
        .load_current_analysis(&f.meeting)
        .unwrap()
        .unwrap();
    payload
        .utterances
        .push(crate::storage::drafts::UtteranceEdit {
            utterance_id: analysis.utterances[0].id.clone(),
            effective_text: "CHANGED PRIVATE TRANSCRIPT".into(),
            speaker_ids: vec![],
        });
    f.storage
        .save_transcript_draft(&draft.id, draft.lock_version, payload)
        .unwrap();
    assert!(census
        .verify(&f.storage, &crate::storage::test_support::never_cancelled)
        .is_err());
}

#[test]
fn audio_only_census_rejects_links_aliases_special_objects_and_registered_path_escape() {
    #[cfg(unix)]
    for mode in (0..4).filter(|mode| *mode != 0 || cfg!(unix)) {
        let f = Fixture::new();
        let external = f.base.path().join("external.caf");
        std::fs::write(&external, b"EXTERNAL AUDIO").unwrap();
        match mode {
            0 => {
                std::fs::remove_file(&f.path).unwrap();
                #[cfg(unix)]
                mon_native::symlink_or_return!(&external, &f.path);
            }
            1 => {
                std::fs::hard_link(&external, f.directory().join("alias.caf")).unwrap();
            }
            2 => {
                std::fs::remove_file(&f.path).unwrap();
                std::fs::create_dir(&f.path).unwrap();
            }
            _ => {
                f.storage
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE file_assets SET relative_path='../external.caf' WHERE id=?1",
                        params![f.asset],
                    )
                    .unwrap();
            }
        }
        assert!(Census::capture(
            &f.storage,
            &f.meeting,
            &crate::storage::test_support::never_cancelled
        )
        .is_err());
        assert_eq!(std::fs::read(&external).unwrap(), b"EXTERNAL AUDIO");
    }
}

#[test]
fn audio_only_census_rejects_replaced_root_and_database_without_adopting_them() {
    for database in [false, true] {
        let f = Fixture::new();
        let from = if database {
            f.storage.root().join("meetings.sqlite3")
        } else {
            f.storage.root().to_owned()
        };
        let to = if database {
            f.storage.root().join("original.sqlite3")
        } else {
            f.base.path().join("old-root")
        };
        let replaced = std::fs::rename(&from, to);
        #[cfg(windows)]
        if replaced.is_err() {
            // SQLite/native handles may prevent the replacement itself.
            // The unchanged original remains usable and is never adopted
            // as a different database or root through an alternate path.
            f.storage.managed_anchor.verify().unwrap();
            f.census();
            continue;
        }
        replaced.unwrap();
        if database {
            std::fs::write(&from, b"REPLACEMENT DATABASE").unwrap();
        } else {
            std::fs::create_dir(&from).unwrap();
        }
        assert!(Census::capture(
            &f.storage,
            &f.meeting,
            &crate::storage::test_support::never_cancelled
        )
        .is_err());
    }
}

#[test]
fn audio_only_census_blocks_active_work_pending_maintenance_and_invalid_ids() {
    let f = Fixture::new();
    let job = f.job("transcription");
    f.storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE processing_jobs SET state='running' WHERE id=?1",
            params![job],
        )
        .unwrap();
    assert!(Census::capture(
        &f.storage,
        &f.meeting,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    f.storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE processing_jobs SET state='failed' WHERE id=?1",
            params![job],
        )
        .unwrap();
    let census = f.census();
    assert!(census.preview("inspection").is_err());
    assert!(Census::capture(
        &f.storage,
        "../meeting",
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    f.storage.connection.lock().unwrap().execute("INSERT INTO maintenance_operations VALUES(?1,?2,'delete_meeting','prepared',NULL,'{}',?3,1,'{}',NULL,1,1)",params![uuid::Uuid::new_v4().to_string(),f.meeting,"a".repeat(64)]).unwrap();
    assert!(Census::capture(
        &f.storage,
        &f.meeting,
        &crate::storage::test_support::never_cancelled
    )
    .is_err());
    assert!(f.path.is_file());
}

#[test]
fn audio_only_census_cancellation_and_mid_inspection_mutation_leave_all_rows_and_files() {
    let f = Fixture::new();
    assert!(Census::capture(&f.storage, &f.meeting, &|| true).is_err());
    // Measure the real first observation rather than assuming a fixed number
    // of schema/FK cancellation checkpoints. Audio capture has two entry
    // checks instead of MeetingCensus's one, then starts its record checks.
    let first_pass_checks = Cell::new(0);
    MeetingCensus::capture_audio_unlocked(&f.storage, &f.meeting, &|| {
        first_pass_checks.set(first_pass_checks.get() + 1);
        false
    })
    .unwrap();
    let mutation_checkpoint = first_pass_checks.get() + 2;
    let calls = Cell::new(0);
    let check = || {
        calls.set(calls.get() + 1);
        if calls.get() == mutation_checkpoint {
            std::fs::write(&f.path, b"CHANGED DURING CENSUS").unwrap();
        }
        false
    };
    assert!(Census::capture(&f.storage, &f.meeting, &check).is_err());
    assert!(calls.get() >= mutation_checkpoint);
    assert!(f.storage.get_meeting(&f.meeting).unwrap().is_some());
    assert_eq!(std::fs::read(&f.path).unwrap(), b"CHANGED DURING CENSUS");
}

// Result::unwrap_err requires Debug on the private observation. Avoid exposing
// internal file proofs merely to render an error in this test.
trait ErrorString {
    fn unwrap_err_string(self) -> String;
}
impl ErrorString for Result<Census, String> {
    fn unwrap_err_string(self) -> String {
        match self {
            Err(error) => error,
            Ok(_) => panic!("expected rejection"),
        }
    }
}
