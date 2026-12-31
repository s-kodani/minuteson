use super::*;
use crate::audio_import::ImportOptions;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
use serde_json::{json, Value};
use std::sync::OnceLock;

// Cache only immutable archive bytes. Every caller still gets its own archive,
// validation workspace, writable database, and restored files.
pub(in crate::storage::backup) fn cached_archive(
    cache: &OnceLock<Vec<u8>>,
    path: &Path,
    populate: impl FnOnce(&Storage),
) {
    let bytes = cache.get_or_init(|| {
        let root = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        populate(&storage);
        let archive = output.path().join("fixture.monbackup");
        storage
            .create_backup_archive(&archive, &crate::storage::test_support::never_cancelled)
            .unwrap();
        std::fs::read(archive).unwrap()
    });
    std::fs::write(path, bytes).unwrap();
}

pub(in crate::storage) fn meeting(storage: &Storage, operation: &str) -> String {
    meeting_source(storage, operation, false)
}
pub(in crate::storage::backup) fn meeting_with_mix(storage: &Storage, operation: &str) -> String {
    meeting_source(storage, operation, true)
}
fn meeting_source(storage: &Storage, operation: &str, mixed: bool) -> String {
    let options = ImportOptions::default();
    let (import, _, _) =
        super::super::super::imports::tests::pending_configured(storage, operation, &options);
    let saved = storage.finalize_audio_import(&import.id).unwrap();
    let mixed_track = mixed.then(|| {
        storage
            .ensure_meeting_mix(&saved.meeting_id, &|| false, &|_, _| {})
            .unwrap()
            .tracks[0]
            .id
            .clone()
    });
    let db = storage.connection.lock().unwrap();
    let track: String = mixed_track.unwrap_or_else(|| {
        db.query_row(
            "SELECT id FROM audio_tracks WHERE meeting_id=?1",
            params![saved.meeting_id],
            |r| r.get(0),
        )
        .unwrap()
    });
    let manifest_hash: String = db
        .query_row(
            "SELECT manifest_hash FROM audio_import_commits WHERE import_id=?1",
            params![saved.id],
            |r| r.get(0),
        )
        .unwrap();
    drop(db);
    let analysis = storage.create_analysis_candidate(&saved.meeting_id,AnalysisInput {
        audio_manifest_hash:manifest_hash,
        profile_snapshot:json!({"model":{"path":"/Users/source-machine/models/model.gguf","size":7,"sha256":"b".repeat(64)}}),
        config:json!({"executable":{"path":"C:\\Users\\source-machine\\llama.exe","size":9,"sha256":"c".repeat(64)}}),
        speakers:vec![],segments:vec![],utterances:vec![UtteranceInput {track_id:track,start_us:0,end_us:1_000_000,text:"点検日を確認する。発言に含まれる /Users/fictional はそのまま保持。".into(),speaker_keys:vec![],confidence:None, char_times: None }],
    }).unwrap();
    let version = storage
        .get_meeting(&saved.meeting_id)
        .unwrap()
        .unwrap()
        .lock_version;
    storage
        .commit_analysis_candidate(&saved.meeting_id, &analysis, version, false)
        .unwrap();
    storage
        .create_transcript_draft(&saved.meeting_id, &analysis)
        .unwrap();
    storage
        .publish_single_wav(&saved.meeting_id, &|| false, &|_, _| {})
        .unwrap();
    saved.meeting_id
}

fn write(storage: &Storage, dir: &Path) -> (PathBuf, BackupReceipt) {
    let path = dir.join("meeting.monbackup");
    let receipt = storage
        .create_backup_archive(&path, &crate::storage::test_support::never_cancelled)
        .unwrap();
    (path, receipt)
}

fn verified(path: &Path, dir: &Path) -> VerifiedArchive {
    read(
        &mut File::open(path).unwrap(),
        dir,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap()
}

pub(in crate::storage::backup) fn pack(path: &Path, manifest: &Manifest, payloads: &[Vec<u8>]) {
    let bytes = serde_json::to_vec(manifest).unwrap();
    let mut file = File::create(path).unwrap();
    file.write_all(MAGIC).unwrap();
    file.write_all(&(bytes.len() as u32).to_le_bytes()).unwrap();
    file.write_all(&Sha256::digest(&bytes)).unwrap();
    file.write_all(&bytes).unwrap();
    for payload in payloads {
        file.write_all(payload).unwrap();
    }
}

fn payloads(archive: &VerifiedArchive) -> Vec<Vec<u8>> {
    archive
        .manifest
        .entries
        .iter()
        .map(|e| std::fs::read(archive.stage.path().join(&e.path)).unwrap())
        .collect()
}

#[test]
fn format8_schemas_39_through_42_portable_contents_restore_then_export_as_current() {
    let root = tempfile::tempdir().unwrap();
    let source = Storage::open(root.path().into()).unwrap();
    meeting(&source, "portable-schema39");
    let out = tempfile::tempdir().unwrap();
    let (current, _) = write(&source, out.path());
    let archive = verified(&current, out.path());
    assert_eq!(archive.manifest.schema_version, SCHEMA_VERSION);
    let mut old = archive.manifest.clone();
    old.format_version = 8;
    let mut old_payloads = payloads(&archive);
    let mut old_contents: Value = serde_json::from_slice(&old_payloads[0]).unwrap();
    let terms =
        json!([{"id":Uuid::new_v4(),"term":"点検日","reading":null,"note":null,"enabled":true}]);
    old_contents["vocabulary"] = terms.clone();
    old_contents["meetings"][0]["vocabulary"] = terms;
    for old_version in [39, 40, 41, 42] {
        old.schema_version = old_version;
        if old_version >= 41 {
            old_contents["meetings"][0]["ignoredHotwords"] =
                json!([{"term":"C#","reason":"reservedSyntax"}]);
        }
        old_payloads[0] = serde_json::to_vec(&old_contents).unwrap();
        old.entries[0].size = old_payloads[0].len() as u64;
        old.entries[0].sha256 = mon_core::hash::sha256_hex(&old_payloads[0]);
        let old_path = out.path().join(format!("schema{old_version}.monbackup"));
        pack(&old_path, &old, &old_payloads);
        let target_root = tempfile::tempdir().unwrap();
        let target = Storage::open(target_root.path().into()).unwrap();
        target.connection.lock().unwrap().execute(
            "INSERT INTO restore_provenance VALUES(?1,NULL,'vocabulary_entries','old-term',?2,'','old-source',?3,0)",
            params![Uuid::new_v4().to_string(), Uuid::new_v4().to_string(), Uuid::new_v4().to_string()],
        ).unwrap();
        let selection = target
            .prepare_additive_restore(&old_path, &|| false, &|_| {})
            .unwrap();
        let restored = selection
            .publish(
                &target,
                &selection.preview().confirmation_id,
                &|| false,
                &|_| {},
            )
            .unwrap();
        assert_eq!(restored.meeting_ids.len(), 1);
        target
            .verify_canonical_audio(&restored.meeting_ids[0], &|| false)
            .unwrap();
        verify_database_schema(&target.connection.lock().unwrap()).unwrap();
        let new_path = out
            .path()
            .join(format!("schema{old_version}-upgraded.monbackup"));
        target.create_backup_archive(&new_path, &|| false).unwrap();
        let new_archive = verified(&new_path, out.path());
        assert_eq!(
            new_archive.manifest.format_version,
            crate::current_formats::BACKUP
        );
        assert_eq!(new_archive.manifest.schema_version, SCHEMA_VERSION);
        assert!(!String::from_utf8_lossy(&payloads(&new_archive)[0]).contains("vocabulary"));
        verify_database_schema(&new_archive.database).unwrap();
    }
}

#[test]
fn format10_to_12_archives_restore_with_tags_and_other_pairs_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let source = Storage::open(root.path().into()).unwrap();
    let meeting_id = meeting(&source, "earlier-format");
    source.add_meeting_tag(&meeting_id, "定例").unwrap();
    let out = tempfile::tempdir().unwrap();
    let (current, _) = write(&source, out.path());
    let archive = verified(&current, out.path());
    assert_eq!(
        archive.manifest.format_version,
        crate::current_formats::BACKUP
    );
    assert_eq!(archive.manifest.schema_version, SCHEMA_VERSION);
    // 11/45 は、実行ファイルのないモデルを扱う前のアプリが書き出した組。
    for (format, schema) in [(10, 44), (11, 45), (12, 46)] {
        let mut old = archive.manifest.clone();
        old.format_version = format;
        old.schema_version = schema;
        let old_path = out.path().join(format!("format{format}.monbackup"));
        pack(&old_path, &old, &payloads(&archive));
        let target_root = tempfile::tempdir().unwrap();
        let target = Storage::open(target_root.path().into()).unwrap();
        let restored = restore_into(&target, &old_path).unwrap();
        assert_eq!(restored.len(), 1);
        target
            .verify_canonical_audio(&restored[0], &|| false)
            .unwrap();
        assert_eq!(
            target.list_meeting_tags().unwrap().by_meeting[&restored[0]],
            ["定例"]
        );
        verify_database_schema(&target.connection.lock().unwrap()).unwrap();
    }
    for (format, schema) in [
        (10, 45),
        (11, 44),
        (11, 46),
        (12, 45),
        (12, 47),
        (13, 46),
        (14, 47),
    ] {
        let mut manifest = archive.manifest.clone();
        manifest.format_version = format;
        manifest.schema_version = schema;
        let bad = out.path().join("mismatched.monbackup");
        pack(&bad, &manifest, &payloads(&archive));
        assert!(read(&mut File::open(bad).unwrap(), out.path(), &|| false).is_err());
    }
}

#[test]
fn current_contents_roundtrip_has_one_baseline_and_no_jobs_or_edits() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    meeting_source(&storage, "current-content", false);
    let out = tempfile::tempdir().unwrap();
    let (path, _) = write(&storage, out.path());
    let archive = verified(&path, out.path());
    assert_eq!(
        archive.manifest.format_version,
        crate::current_formats::BACKUP
    );
    assert_eq!(archive.manifest.schema_version, SCHEMA_VERSION);
    for table in [
        "processing_jobs",
        "job_checkpoints",
        "working_drafts",
        "model_packages",
        "model_profiles",
        "export_records",
    ] {
        assert_eq!(
            archive
                .database
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0,
            "{table}"
        );
    }
    assert_eq!(
        archive
            .database
            .query_row("SELECT count(*) FROM analysis_revisions", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        archive
            .database
            .query_row("SELECT effective_text FROM utterances", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "点検日を確認する。発言に含まれる /Users/fictional はそのまま保持。"
    );
    let body = std::fs::read(&path).unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("source-machine"));
    assert!(!serde_json::to_value(&archive.manifest)
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("tables"));
    let target_root = tempfile::tempdir().unwrap();
    let target = Storage::open(target_root.path().into()).unwrap();
    let selection = target
        .prepare_additive_restore(&path, &|| false, &|_| {})
        .unwrap();
    let receipt = selection
        .publish(
            &target,
            &selection.preview().confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    let published = target
        .load_current_analysis_presentation(&receipt.meeting_ids[0])
        .unwrap()
        .unwrap();
    assert_eq!(published.analysis.utterances.len(), 1);
}
#[test]
fn archive_reader_rejects_corruption_truncation_extra_bytes_and_old_versions() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    meeting(&storage, "corruption");
    let out = tempfile::tempdir().unwrap();
    let (path, _) = write(&storage, out.path());
    let body = std::fs::read(&path).unwrap();
    let mut manifest_corrupt = body.clone();
    manifest_corrupt[12] ^= 1;
    let mut payload_corrupt = body.clone();
    let last = payload_corrupt.len() - 1;
    payload_corrupt[last] ^= 1;
    for bytes in [
        body[..body.len() - 1].to_vec(),
        [body.as_slice(), b"extra"].concat(),
        manifest_corrupt,
        payload_corrupt,
    ] {
        let bad = out.path().join("bad.monbackup");
        std::fs::write(&bad, bytes).unwrap();
        assert!(read(&mut File::open(bad).unwrap(), out.path(), &|| false).is_err());
    }
    let archive = verified(&path, out.path());
    for (format, schema) in [
        (5, SCHEMA_VERSION),
        (6, SCHEMA_VERSION),
        (7, SCHEMA_VERSION),
        (8, 38),
    ] {
        let mut manifest = archive.manifest.clone();
        manifest.format_version = format;
        manifest.schema_version = schema;
        let bad = out.path().join("old.monbackup");
        pack(&bad, &manifest, &payloads(&archive));
        assert!(read(&mut File::open(bad).unwrap(), out.path(), &|| false)
            .err()
            .unwrap()
            .contains("対応"));
    }
}

#[test]
fn written_archive_readback_matches_receipt_and_rejects_changed_payload() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open(root.path().into()).unwrap();
    meeting(&storage, "output-readback");
    let out = tempfile::tempdir().unwrap();
    let (path, receipt) = write(&storage, out.path());
    let mut bytes = std::fs::read(&path).unwrap();
    assert_eq!(receipt.sha256, mon_core::hash::sha256_hex(&bytes));
    assert_eq!(receipt.size, bytes.len() as u64);
    let header_size = HEADER_BYTES as usize;
    let manifest_size = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let data_start = header_size + manifest_size;
    let manifest = serde_json::from_slice::<Manifest>(&bytes[header_size..data_start]).unwrap();
    let mut changed_file = tempfile::tempfile().unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    changed_file.write_all(&bytes).unwrap();
    let error = verify_written_archive(
        &mut changed_file,
        &bytes[..header_size],
        &bytes[header_size..data_start],
        &manifest.entries,
        receipt.size,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap_err();
    assert!(error.contains("ハッシュ"));
}

#[test]
fn archive_rejects_wrong_paths_and_audio_even_with_recomputed_hashes() {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    meeting(&s, "typed-tamper");
    let out = tempfile::tempdir().unwrap();
    let (path, _) = write(&s, out.path());
    let source = verified(&path, out.path());
    let mut m = source.manifest.clone();
    let mut data = payloads(&source);
    m.entries[1].path = "../outside".into();
    let bad = out.path().join("path.monbackup");
    pack(&bad, &m, &data);
    assert!(read(&mut File::open(bad).unwrap(), out.path(), &|| false).is_err());
    m = source.manifest.clone();
    let mut contents: Value = serde_json::from_slice(&data[0]).unwrap();
    let aid = contents["meetings"][0]["audio"]["asset"]["id"]
        .as_str()
        .unwrap();
    let index = m
        .entries
        .iter()
        .position(|e| e.asset_id.as_deref() == Some(aid))
        .unwrap();
    data[index][..4].copy_from_slice(b"NOPE");
    let hash = mon_core::hash::sha256_hex(&data[index]);
    m.entries[index].sha256 = hash.clone();
    m.entries[index].source_sha256 = Some(hash.clone());
    contents["meetings"][0]["audio"]["asset"]["hash"] = Value::String(hash);
    data[0] = serde_json::to_vec(&contents).unwrap();
    m.entries[0].size = data[0].len() as u64;
    m.entries[0].sha256 = mon_core::hash::sha256_hex(&data[0]);
    let bad = out.path().join("audio.monbackup");
    pack(&bad, &m, &data);
    assert!(read(&mut File::open(bad).unwrap(), out.path(), &|| false).is_err());
}

fn repack(
    archive: &VerifiedArchive,
    dir: &Path,
    name: &str,
    (format, schema): (u32, usize),
    edit: impl FnOnce(&mut Value),
) -> PathBuf {
    let mut manifest = archive.manifest.clone();
    manifest.format_version = format;
    manifest.schema_version = schema;
    let mut all = payloads(archive);
    let mut contents: Value = serde_json::from_slice(&all[0]).unwrap();
    edit(&mut contents);
    all[0] = serde_json::to_vec(&contents).unwrap();
    manifest.entries[0].size = all[0].len() as u64;
    manifest.entries[0].sha256 = mon_core::hash::sha256_hex(&all[0]);
    let path = dir.join(name);
    pack(&path, &manifest, &all);
    path
}

fn restore_into(target: &Storage, path: &Path) -> Result<Vec<String>, String> {
    let selection = target.prepare_additive_restore(path, &|| false, &|_| {})?;
    selection
        .publish(
            target,
            &selection.preview().confirmation_id,
            &|| false,
            &|_| {},
        )
        .map(|restored| restored.meeting_ids)
}

#[test]
fn tags_round_trip_through_backup_and_merge_into_existing_spellings_without_orphans() {
    let root = tempfile::tempdir().unwrap();
    let source = Storage::open(root.path().into()).unwrap();
    let meeting_id = meeting(&source, "tagged-meeting");
    source.add_meeting_tag(&meeting_id, "QBR").unwrap();
    source.add_meeting_tag(&meeting_id, "定例").unwrap();
    let out = tempfile::tempdir().unwrap();
    let (path, _) = write(&source, out.path());
    let archive = verified(&path, out.path());
    assert_eq!(
        archive.manifest.format_version,
        crate::current_formats::BACKUP
    );
    let contents: Value = serde_json::from_slice(&payloads(&archive)[0]).unwrap();
    assert_eq!(contents["meetings"][0]["tags"], json!(["QBR", "定例"]));

    let target_root = tempfile::tempdir().unwrap();
    let target = Storage::open(target_root.path().into()).unwrap();
    let existing = target.create_meeting("既存の会議").unwrap().id;
    target.add_meeting_tag(&existing, "ｑｂｒ").unwrap();
    let restored = restore_into(&target, &path).unwrap();
    assert_eq!(restored.len(), 1);
    let tags = target.list_meeting_tags().unwrap();
    // 同じタグは既存の綴りに寄せ、無いタグは作る。
    assert_eq!(tags.by_meeting[&restored[0]], ["ｑｂｒ", "定例"]);
    assert_eq!(tags.by_meeting[&existing], ["ｑｂｒ"]);
    assert_eq!(
        tags.registry
            .iter()
            .map(|tag| (tag.name.as_str(), tag.count))
            .collect::<Vec<_>>(),
        [("ｑｂｒ", 2), ("定例", 1)]
    );
    let db = target.connection.lock().unwrap();
    let orphans: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM tags WHERE tag_key NOT IN (SELECT tag_key FROM meeting_tags)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(orphans, 0);
    drop(db);
    // 復元した会議を再びバックアップすると、タグも一緒に出る。
    let (again, _) = write(&target, out.path());
    let contents: Value =
        serde_json::from_slice(&payloads(&verified(&again, out.path()))[0]).unwrap();
    let tagged = contents["meetings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["tags"].is_array())
        .count();
    assert_eq!(tagged, 2);
}

#[test]
fn character_times_round_trip_and_damaged_or_misplaced_ones_are_rejected() {
    let root = tempfile::tempdir().unwrap();
    let source = Storage::open(root.path().into()).unwrap();
    let meeting_id = meeting(&source, "timed-meeting");
    let current = source.load_current_analysis(&meeting_id).unwrap().unwrap();
    let times = |storage: &Storage| -> Option<Vec<u8>> {
        storage
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT char_times FROM utterances", [], |r| r.get(0))
            .unwrap()
    };
    let out = tempfile::tempdir().unwrap();
    // 時刻のない会議の内容は、以前の形のまま。
    let (path, _) = write(&source, out.path());
    let contents: Value =
        serde_json::from_slice(&payloads(&verified(&path, out.path()))[0]).unwrap();
    assert!(contents["meetings"][0].get("charTimes").is_none());

    crate::storage::test_support::database::set_char_times(&source, &current.id);
    let timed = out.path().join("timed");
    std::fs::create_dir(&timed).unwrap();
    let (path, _) = write(&source, &timed);
    let target_root = tempfile::tempdir().unwrap();
    let target = Storage::open(target_root.path().into()).unwrap();
    assert_eq!(restore_into(&target, &path).unwrap().len(), 1);
    assert!(times(&source).is_some());
    assert_eq!(times(&target), times(&source));

    let archive = verified(&path, out.path());
    let id = &current.utterances[0].id;
    let encoded = serde_json::from_slice::<Value>(&payloads(&archive)[0]).unwrap()["meetings"][0]
        ["charTimes"][id]
        .clone();
    for (name, version, value) in [
        ("old", (12, 46), json!({ id: encoded })),
        ("other", (13, 47), json!({ "missing": encoded })),
        ("text", (13, 47), json!({ id: "?" })),
        ("short", (13, 47), json!({ id: "AQIA" })),
    ] {
        let bad = repack(&archive, out.path(), name, version, |contents| {
            contents["meetings"][0]["charTimes"] = value;
        });
        let error = read(&mut File::open(bad).unwrap(), out.path(), &|| false)
            .err()
            .unwrap();
        assert!(error.contains("文字ごとの時刻"), "{name}: {error}");
    }
}

#[test]
fn older_backups_restore_without_tags_and_malformed_tags_are_rejected() {
    let root = tempfile::tempdir().unwrap();
    let source = Storage::open(root.path().into()).unwrap();
    meeting(&source, "untagged-meeting");
    let out = tempfile::tempdir().unwrap();
    let (path, _) = write(&source, out.path());
    let archive = verified(&path, out.path());
    let contents: Value = serde_json::from_slice(&payloads(&archive)[0]).unwrap();
    assert!(contents["meetings"][0].get("tags").is_none());

    for (format, schema) in [(9, 43), (8, 42)] {
        let old = repack(
            &archive,
            out.path(),
            &format!("format{format}.monbackup"),
            (format, schema),
            |_| {},
        );
        let target_root = tempfile::tempdir().unwrap();
        let target = Storage::open(target_root.path().into()).unwrap();
        let restored = restore_into(&target, &old).unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(
            target.list_meeting_tags().unwrap(),
            crate::storage::meeting_tags::MeetingTags::default()
        );
    }

    let read_error = |name: &str, version: (u32, usize), tags: Value| {
        let bad = repack(&archive, out.path(), name, version, |contents| {
            contents["meetings"][0]["tags"] = tags;
        });
        read(&mut File::open(bad).unwrap(), out.path(), &|| false)
            .err()
            .unwrap()
    };
    assert!(
        read_error("old-with-tags.monbackup", (9, 43), json!(["定例"]))
            .contains("タグを含められません")
    );
    let too_long = "あ".repeat(21);
    assert!(read_error("long.monbackup", (10, 44), json!([too_long])).contains("20文字"));
    assert!(read_error("blank.monbackup", (10, 44), json!([" "])).contains("タグ"));
    assert!(read_error("unpadded.monbackup", (10, 44), json!([" 定例"])).contains("未整形"));
    assert!(read_error("duplicate.monbackup", (10, 44), json!(["QBR", "ｑｂｒ"])).contains("重複"));
    let many: Vec<String> = (0..21).map(|index| format!("タグ{index}")).collect();
    assert!(read_error("many.monbackup", (10, 44), json!(many)).contains("20個"));
}

#[test]
fn restoring_past_the_tag_kind_limit_is_refused_and_leaves_the_destination_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let source = Storage::open(root.path().into()).unwrap();
    let meeting_id = meeting(&source, "over-limit");
    source.add_meeting_tag(&meeting_id, "新しい種類").unwrap();
    let out = tempfile::tempdir().unwrap();
    let (path, _) = write(&source, out.path());

    let target_root = tempfile::tempdir().unwrap();
    let target = Storage::open(target_root.path().into()).unwrap();
    let meetings: Vec<_> = (0..25)
        .map(|index| target.create_meeting(&format!("会議{index}")).unwrap().id)
        .collect();
    for index in 0..crate::storage::meeting_tags::MAX_TAGS_TOTAL {
        target
            .add_meeting_tag(&meetings[index / 20], &format!("既存{index}"))
            .unwrap();
    }
    let before = target.list_meeting_tags().unwrap();
    let meeting_count = target.list_meetings().unwrap().len();
    let error = restore_into(&target, &path).unwrap_err();
    assert!(error.contains("500種類"), "{error}");
    assert_eq!(target.list_meeting_tags().unwrap(), before);
    assert_eq!(target.list_meetings().unwrap().len(), meeting_count);
}
