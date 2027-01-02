//! Durable, local person registry; source meetings do not own registered samples.
use super::*;
use mon_core::media::voice_identity::{self as voice, MatchingPolicy, Window};
use mon_models::engine::{embedding::ExtractorConfig, resident::Snapshot, sherpa::SherpaConfig};
use rusqlite::{Transaction, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet};
pub mod audio;
pub(crate) mod enrollment;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Plan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resident_runtime: Option<Snapshot>,
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matching_options: Option<super::voice_preferences::VoiceMatchingPreferences>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matching_policy: Option<MatchingPolicy>,
    pub engine: SherpaConfig,
    pub extractor: ExtractorConfig,
    pub book_hash: String,
    pub working_hash: String,
    pub audio_manifest_hash: String,
    pub person_id: Option<String>,
    pub person_name: Option<String>,
    pub windows: Vec<Window>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonMutation {
    pub audio_cleanup_pending: bool,
    pub audio_cleanup_error: Option<String>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStorageState {
    pub cleanup_pending: bool,
}
macro_rules! voice_views {
    ($visibility:vis) => {
        #[derive(Clone, Debug, Serialize)]
        #[serde(rename_all = "camelCase")]
        $visibility struct SampleView {
            pub id: String,
            pub model_hash: String,
            pub model_name: Option<String>,
            pub extractor_version: String,
            pub source_meeting_id: Option<String>,
            pub source_available: bool,
            pub audio_available: bool,
            pub audio_storage_state: String,
            pub start_us: i64,
            pub end_us: i64,
            pub created_at: i64,
        }
        // 製品の構成では、この型が参照する型は crate 内だけの可視性になる。外へは直列化した値だけを渡す。
        #[cfg_attr(not(feature = "test-support"), allow(private_interfaces))]
        #[derive(Clone, Debug, Serialize)]
        #[serde(rename_all = "camelCase")]
        pub struct Person {
            pub id: String,
            pub name: String,
            pub version: i64,
            pub samples: Vec<SampleView>,
        }
        #[derive(Clone, Debug, Serialize)]
        #[serde(rename_all = "camelCase")]
        $visibility struct Match {
            pub id: String,
            pub speaker_id: String,
            pub person_id: Option<String>,
            pub name_snapshot: String,
            pub state: String,
            pub similarity: Option<f64>,
            pub model_hash: String,
        }
    };
}

#[cfg(feature = "test-support")]
voice_views!(pub);
#[cfg(not(feature = "test-support"))]
voice_views!(pub(crate));
// 製品の構成では、この型が参照する型は crate 内だけの可視性になる。外へは直列化した値だけを渡す。
#[cfg_attr(not(feature = "test-support"), allow(private_interfaces))]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub supported: bool,
    pub analysis_id: String,
    pub working_hash: String,
    pub book_hash: String,
    pub people: Vec<Person>,
    pub matches: Vec<Match>,
    pub windows: Vec<Window>,
    pub registration_candidates: Vec<enrollment::Candidate>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Start {
    pub meeting_id: String,
    pub operation_id: String,
    pub analysis_id: String,
    pub working_hash: String,
    pub book_hash: String,
    pub speaker_id: Option<String>,
    pub person_id: Option<String>,
    pub person_name: Option<String>,
    // Omission must preserve the canonical JSON of existing fixed requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_windows: Option<Vec<Window>>,
}

fn people(db: &Connection) -> Result<Vec<Person>, String> {
    let mut query = db
        .prepare("SELECT id,name,version FROM voice_people ORDER BY name,id LIMIT 1001")
        .map_err(|e| e.to_string())?;
    let mut people = query
        .query_map([], |r| {
            Ok(Person {
                id: r.get(0)?,
                name: r.get(1)?,
                version: r.get(2)?,
                samples: vec![],
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if people.len() > 1000 {
        return Err("登録した人物が上限を超えています".into());
    }
    for person in &mut people {
        let mut q=db.prepare("SELECT s.id,s.model_hash,s.extractor_version,s.source_meeting_id,EXISTS(SELECT 1 FROM meeting_audio_commits a JOIN audio_chunks c ON c.track_id=a.track_id JOIN file_assets f ON f.id=c.file_asset_id WHERE a.meeting_id=s.source_meeting_id AND a.phase='cleaned' AND f.state='ready'),s.start_us,s.end_us,s.created_at,a.state FROM voice_samples s LEFT JOIN voice_sample_audio a ON a.id=s.id WHERE person_id=?1 ORDER BY s.created_at,s.id").map_err(|e|e.to_string())?;
        person.samples = q
            .query_map([&person.id], |r| {
                let state: String = r.get(8)?;
                let source_available: bool = r.get(4)?;
                let audio_available = state == "ready";
                Ok(SampleView {
                    id: r.get(0)?,
                    model_hash: r.get(1)?,
                    model_name: mon_models::voice_names::name(&r.get::<_, String>(1)?),
                    extractor_version: r.get(2)?,
                    source_meeting_id: r.get(3)?,
                    source_available,
                    start_us: r.get(5)?,
                    end_us: r.get(6)?,
                    created_at: r.get(7)?,
                    audio_available,
                    audio_storage_state: state,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
    }
    Ok(people)
}
fn matches(db: &Connection, analysis: &str) -> Result<Vec<Match>, String> {
    let mut q=db.prepare("SELECT id,speaker_id,person_id,name_snapshot,state,similarity,model_hash FROM voice_matches WHERE analysis_revision_id=?1 ORDER BY speaker_id").map_err(|e|e.to_string())?;
    let result = q
        .query_map([analysis], |r| {
            Ok(Match {
                id: r.get(0)?,
                speaker_id: r.get(1)?,
                person_id: r.get(2)?,
                name_snapshot: r.get(3)?,
                state: r.get(4)?,
                similarity: r.get(5)?,
                model_hash: r.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    Ok(result)
}
pub(crate) fn validate_registry(db: &Connection) -> Result<(), String> {
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM voice_samples", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if count > 8192 {
        return Err("登録した声が上限を超えています".into());
    }
    let mixed_dimensions:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM voice_samples GROUP BY model_hash,extractor_version HAVING MIN(dimension)!=MAX(dimension))",[],|r|r.get(0)).map_err(|e|e.to_string())?;
    if mixed_dimensions {
        return Err("同じモデルの声の特徴量の次元が一致しません".into());
    }
    let mut policy_query = db
        .prepare("SELECT model_hash,extractor_version,evaluation_hash FROM voice_policies")
        .map_err(|e| e.to_string())?;
    let mut policies = policy_query.query([]).map_err(|e| e.to_string())?;
    while let Some(r) = policies.next().map_err(|e| e.to_string())? {
        let model: String = r.get(0).map_err(|e| e.to_string())?;
        let extractor: String = r.get(1).map_err(|e| e.to_string())?;
        let evaluation: String = r.get(2).map_err(|e| e.to_string())?;
        if !jobs::valid_hash(&model)
            || !jobs::valid_hash(&evaluation)
            || extractor != voice::EXTRACTOR
        {
            return Err("声の自動識別の評価条件が不正です".into());
        }
    }
    for person in people(db)? {
        valid_name(&person.name)?;
        if person.samples.len() > 64 {
            return Err("一人の登録音声が上限を超えています".into());
        }
    }
    let mut q = db
        .prepare("SELECT dimension,vector,model_hash,extractor_version FROM voice_samples")
        .map_err(|e| e.to_string())?;
    let mut rows = q.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let dim: u32 = row.get(0).map_err(|e| e.to_string())?;
        let bytes: Vec<u8> = row.get(1).map_err(|e| e.to_string())?;
        voice::decode(&bytes, dim as usize)?;
        let hash: String = row.get(2).map_err(|e| e.to_string())?;
        let version: String = row.get(3).map_err(|e| e.to_string())?;
        if !jobs::valid_hash(&hash) || version != voice::EXTRACTOR {
            return Err("登録した声のモデル・抽出方式が不正です".into());
        }
    }
    Ok(())
}
pub(super) fn book_hash(db: &Connection) -> Result<String, String> {
    validate_registry(db)?;
    legacy_book_hash(db)
}

fn legacy_book_hash(db: &Connection) -> Result<String, String> {
    let mut bytes = serde_json::to_vec(&people(db)?).map_err(|e| e.to_string())?;
    for sql in ["SELECT id,hex(vector) FROM voice_samples ORDER BY id","SELECT id,model_hash,extractor_version,threshold,margin,evaluation_hash FROM voice_policies ORDER BY id"] {
        let mut q=db.prepare(sql).map_err(|e|e.to_string())?;let n=q.column_count();let mut rows=q.query([]).map_err(|e|e.to_string())?;
        while let Some(row)=rows.next().map_err(|e|e.to_string())? {
            let values=(0..n).map(|i|row.get::<_,rusqlite::types::Value>(i)).collect::<Result<Vec<_>,_>>().map_err(|e|e.to_string())?;
            bytes.extend_from_slice(format!("{values:?}").as_bytes());
        }
    }
    Ok(jobs::hash_bytes(b"mon-voice-book-v1", &bytes))
}

pub(super) fn matching_book_hash(db: &Connection) -> Result<String, String> {
    validate_registry(db)?;
    matching_book_hash_validated(db)
}

pub(super) fn matching_book_hash_matches(db: &Connection, expected: &str) -> Result<bool, String> {
    validate_registry(db)?;
    if matching_book_hash_validated(db)? == expected {
        return Ok(true);
    }
    // 保存済みの意図とジョブは、受付時のハッシュで引き続き照合する。
    Ok(legacy_book_hash(db)? == expected)
}

fn matching_book_hash_validated(db: &Connection) -> Result<String, String> {
    let mut hash = Sha256::new();
    hash.update(b"mon-voice-book-v2\0people\0");
    // 名前の表示は確定時に解決する。人物の版は利用者による登録編集を検出する。
    let mut query = db
        .prepare("SELECT id,version FROM voice_people ORDER BY id")
        .map_err(|e| e.to_string())?;
    let mut rows = query.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let person: (String, i64) = (
            row.get(0).map_err(|e| e.to_string())?,
            row.get(1).map_err(|e| e.to_string())?,
        );
        hash.update(serde_json::to_vec(&person).map_err(|e| e.to_string())?);
    }
    hash.update(b"\0samples\0");
    let mut query = db.prepare(
        "SELECT id,person_id,model_hash,extractor_version,dimension,vector FROM voice_samples ORDER BY id",
    ).map_err(|e| e.to_string())?;
    let samples = query
        .query_map([], |row| {
            let metadata = (
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, u32>(4)?,
            );
            Ok((metadata, row.get::<_, Vec<u8>>(5)?))
        })
        .map_err(|e| e.to_string())?;
    for sample in samples {
        let (metadata, vector) = sample.map_err(|e| e.to_string())?;
        hash.update(serde_json::to_vec(&metadata).map_err(|e| e.to_string())?);
        // 検証済みの特徴量は次元数 × 4 バイトの固定長。
        hash.update(vector);
    }
    Ok(mon_core::hash::sha256_output_hex(hash.finalize()))
}

pub(super) fn working_hash(
    view: &AnalysisView,
    draft: Option<&TranscriptDraft>,
) -> Result<String, String> {
    Ok(jobs::hash_bytes(
        b"mon-voice-working-v1",
        &serde_json::to_vec(&(view, draft)).map_err(|e| e.to_string())?,
    ))
}

type Working = (AnalysisView, Option<TranscriptDraft>, String);

/// 中身を照合した現在版と、声の処理の編集状態のハッシュ。受付と確定に使う。
pub(super) fn working(tx: &Transaction<'_>, meeting: &str) -> Result<Working, String> {
    with_hash(minutes_input::current_working(tx, meeting)?)
}

/// 中身を照合せずに読む。表示、下調べ、同じトランザクションで照合した後に使う。
pub(super) fn stored_working(tx: &Transaction<'_>, meeting: &str) -> Result<Working, String> {
    with_hash(minutes_input::stored_working(tx, meeting)?)
}

fn with_hash(
    (mut view, draft, _, _, _): (
        AnalysisView,
        Option<TranscriptDraft>,
        String,
        i64,
        Option<i64>,
    ),
) -> Result<Working, String> {
    let hash = working_hash(&view, draft.as_ref())?;
    if let Some(d) = &draft {
        minutes_input::apply_edits(&mut view, &d.payload);
    }
    Ok((view, draft, hash))
}
fn windows(tx: &Transaction<'_>, view: &AnalysisView) -> Result<Vec<Window>, String> {
    // Sweep physical segments, effective transcript assignments and saved audio
    // coverage together. Work grows with interval count, not all interval pairs.
    type Event = (i64, u8, String, i32);
    let mut tracks: BTreeMap<String, Vec<Event>> = BTreeMap::new();
    let mut interval = |track: String, start: i64, end: i64, kind: u8, speaker: String| {
        let events = tracks.entry(track).or_default();
        events.push((start, kind, speaker.clone(), 1));
        events.push((end, kind, speaker, -1));
    };
    let mut q=tx.prepare("SELECT COALESCE((SELECT a.track_id FROM meeting_audio_commits a WHERE a.meeting_id=s.meeting_id),s.track_id),COALESCE(speaker_id,''),start_us,end_us FROM speaker_segments s WHERE analysis_revision_id=?1").map_err(|e|e.to_string())?;
    let mut rows = q.query([&view.id]).map_err(|e| e.to_string())?;
    let mut count = 0;
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        count += 1;
        if count > 100_000 {
            return Err("声の登録区間が上限を超えています".into());
        }
        interval(
            r.get(0).map_err(|e| e.to_string())?,
            r.get(2).map_err(|e| e.to_string())?,
            r.get(3).map_err(|e| e.to_string())?,
            0,
            r.get(1).map_err(|e| e.to_string())?,
        );
    }
    for u in &view.utterances {
        if u.speaker_ids.is_empty() {
            interval(u.track_id.clone(), u.start_us, u.end_us, 1, String::new());
        }
        for speaker in &u.speaker_ids {
            interval(u.track_id.clone(), u.start_us, u.end_us, 1, speaker.clone());
        }
    }
    let mut q=tx.prepare("SELECT c.track_id,c.start_us,c.end_us FROM audio_chunks c JOIN file_assets f ON f.id=c.file_asset_id WHERE c.meeting_id=?1 AND c.state='ready' AND f.state='ready'").map_err(|e|e.to_string())?;
    let mut rows = q.query([&view.meeting_id]).map_err(|e| e.to_string())?;
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        interval(
            r.get(0).map_err(|e| e.to_string())?,
            r.get(1).map_err(|e| e.to_string())?,
            r.get(2).map_err(|e| e.to_string())?,
            3,
            String::new(),
        );
    }
    let mut q=tx.prepare("SELECT g.track_id,g.start_us,g.end_us FROM audio_gaps g JOIN audio_tracks t ON t.id=g.track_id WHERE t.meeting_id=?1 AND g.recovered=0").map_err(|e|e.to_string())?;
    let mut rows = q.query([&view.meeting_id]).map_err(|e| e.to_string())?;
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        interval(
            r.get(0).map_err(|e| e.to_string())?,
            r.get(1).map_err(|e| e.to_string())?,
            r.get(2).map_err(|e| e.to_string())?,
            2,
            String::new(),
        );
    }
    let mut spans: Vec<Window> = vec![];
    for (track, mut events) in tracks {
        events.sort();
        let mut active = [BTreeMap::<String, i32>::new(), BTreeMap::new()];
        let mut gaps = 0;
        let mut coverage = 0;
        let mut previous = 0;
        for (time, kind, speaker, delta) in events {
            if time > previous
                && gaps == 0
                && coverage > 0
                && active[0].len() == 1
                && active[1].len() == 1
            {
                let physical = active[0].keys().next().unwrap();
                let effective = active[1].keys().next().unwrap();
                if !physical.is_empty() && physical == effective {
                    if let Some(last) = spans.last_mut().filter(|w| {
                        w.track_id == track && w.speaker_id == *physical && w.end_us == previous
                    }) {
                        last.end_us = time;
                    } else {
                        spans.push(Window {
                            track_id: track.clone(),
                            speaker_id: physical.clone(),
                            start_us: previous,
                            end_us: time,
                        });
                    }
                }
            }
            if kind < 2 {
                let values = &mut active[kind as usize];
                let n = values.get(&speaker).copied().unwrap_or(0) + delta;
                if n == 0 {
                    values.remove(&speaker);
                } else {
                    values.insert(speaker, n);
                }
            } else if kind == 2 {
                gaps += delta;
            } else {
                coverage += delta;
            }
            previous = time;
        }
    }
    let mut result = vec![];
    for speaker in &view.speakers {
        let mut selected = spans
            .iter()
            .filter(|w| w.speaker_id == speaker.id && w.end_us - w.start_us >= 1_000_000)
            .cloned()
            .collect::<Vec<_>>();
        selected.sort_by_key(|w| {
            (
                std::cmp::Reverse(w.end_us - w.start_us),
                w.start_us,
                w.track_id.clone(),
            )
        });
        for mut w in selected.into_iter().take(2) {
            let length = (w.end_us - w.start_us).min(30_000_000);
            w.start_us += (w.end_us - w.start_us - length) / 2;
            w.end_us = w.start_us + length;
            result.push(w);
        }
    }
    Ok(result)
}

impl Storage {
    // 試験用（test・test-support）でだけ使う。製品の構成では使われない。
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub(crate) fn has_voice_matching(
        &self,
        analysis: &str,
        book: &str,
        model: &str,
    ) -> Result<bool, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let options = super::voice_preferences::load(&db)?.payload;
        db.query_row("SELECT EXISTS(SELECT 1 FROM processing_jobs WHERE kind='voice_matching' AND input_analysis_id=?1 AND state NOT IN ('failed','cancelled') AND json_extract(parameters_json,'$.voice.bookHash')=?2 AND json_extract(parameters_json,'$.voice.matchingOptions.similarityThresholdMilli')=?3 AND json_extract(parameters_json,'$.voice.matchingOptions.marginThresholdMilli')=?4 AND json_extract(parameters_json,'$.voice.engine.embeddingModel.sha256')=?5)",params![analysis,book,options.similarity_threshold_milli,options.margin_threshold_milli,model],|r|r.get(0)).map_err(|e|e.to_string())
    }
    pub fn prepare_voice_sample_audio_cancellable(
        &self,
        sample_id: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<crate::playback::PreparedAudio, String> {
        self.saved_voice_playback(sample_id, cancelled)
    }

    pub fn voice_people(&self) -> Result<Vec<Person>, String> {
        people(
            &*self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?,
        )
    }
    pub fn voice_context(&self, meeting: &str) -> Result<Context, String> {
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        let (view, _, working_hash) = stored_working(&tx, meeting)?;
        Ok(Context {
            supported: cfg!(any(target_os = "macos", windows)),
            analysis_id: view.id.clone(),
            working_hash,
            book_hash: matching_book_hash(&tx)?,
            people: people(&tx)?,
            matches: matches(&tx, &view.id)?,
            windows: windows(&tx, &view)?,
            registration_candidates: enrollment::candidates(&tx, &view)?,
        })
    }
    pub fn manage_voice_person(
        &self,
        id: &str,
        expected_version: i64,
        name: Option<String>,
        sample_id: Option<String>,
    ) -> Result<PersonMutation, String> {
        self.require_data_writable()?;
        let _voice_lock = self.lock_voice_audio()?;
        self.recover_voice_audio()?;
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        if tx
            .query_row("SELECT version FROM voice_people WHERE id=?1", [id], |r| {
                r.get::<_, i64>(0)
            })
            .optional()
            .map_err(|e| e.to_string())?
            != Some(expected_version)
        {
            return Err("人物登録が変更されています。再読込してください".into());
        }
        if sample_id.is_some() || name.is_none() {
            self.journal_voice_deletion(&tx, id, sample_id.as_deref())?;
        }
        if let Some(sample) = sample_id {
            if tx
                .execute(
                    "DELETE FROM voice_samples WHERE id=?1 AND person_id=?2",
                    params![sample, id],
                )
                .map_err(|e| e.to_string())?
                != 1
            {
                return Err("登録した声が見つかりません".into());
            }
            tx.execute(
                "UPDATE voice_people SET version=version+1 WHERE id=?1",
                [id],
            )
            .map_err(|e| e.to_string())?;
        } else if let Some(name) = name {
            let name = valid_name(&name)?;
            tx.execute(
                "UPDATE voice_people SET name=?1,version=version+1 WHERE id=?2",
                params![name, id],
            )
            .map_err(|e| e.to_string())?;
        } else {
            tx.execute("DELETE FROM voice_people WHERE id=?1", [id])
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        drop(db);
        let error = self.recover_voice_audio().err();
        Ok(PersonMutation {
            audio_cleanup_pending: error.is_some(),
            audio_cleanup_error: error,
        })
    }
    pub fn start_voice(
        &self,
        request: Start,
        prepare: impl FnOnce() -> Result<post_analysis::Execution, String>,
    ) -> Result<JobSnapshot, String> {
        self.start_voice_observed(request, false, None, prepare)
    }
    pub(crate) fn start_automatic_voice_intent(
        &self,
        request: Start,
        intent: &post_analysis::Intent,
    ) -> Result<JobSnapshot, String> {
        self.start_voice_observed(request, true, Some(intent), || intent.verified_execution())
    }
    fn start_voice_observed(
        &self,
        request: Start,
        automatic: bool,
        intent: Option<&post_analysis::Intent>,
        prepare: impl FnOnce() -> Result<post_analysis::Execution, String>,
    ) -> Result<JobSnapshot, String> {
        self.require_data_writable()?;
        Uuid::parse_str(&request.operation_id).map_err(|_| "声の処理の操作IDが不正です")?;
        // Read-back of an uncertain submission must not create a second person/job.
        {
            let db = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            if let Some(id) = db
                .query_row(
                    "SELECT id FROM processing_jobs WHERE operation_id=?1",
                    [&request.operation_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
            {
                let (spec, _) = jobs::read_fixed_input(&db, &id)?;
                if spec.parameters["voiceRequest"]
                    != serde_json::to_value(&request).map_err(|e| e.to_string())?
                {
                    return Err("同じ操作IDの声の処理条件が異なります".into());
                }
                return jobs::load_job(&db, &id)?.ok_or("声の処理がありません".into());
            }
            self.require_meeting_writable(&db, &request.meeting_id)?;
        }
        self.require_model_storage()?;
        let post_analysis::Execution {
            engine,
            extractor,
            managed,
            runtime,
        } = prepare()?;
        let source = self.recorded_analysis_input(&request.meeting_id)?.0;
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        // モデルの確認の間に始まった保守・削除もここで断る。
        self.require_meeting_writable(&tx, &request.meeting_id)?;
        let (view, _, hash) = working(&tx, &request.meeting_id)?;
        if let Some(intent) = intent {
            intent.check(&tx, &view.id, &hash)?;
        }
        if view.id != request.analysis_id
            || hash != request.working_hash
            || match intent {
                Some(intent) => request.book_hash != intent.policy.book_hash,
                None => !matching_book_hash_matches(&tx, &request.book_hash)?,
            }
        {
            return Err("会議または人物登録が変更されています。再確認してください".into());
        }
        let registration = request.speaker_id.is_some();
        if !registration && request.selected_windows.is_some() {
            return Err("照合には登録区間を指定できません".into());
        }
        if !registration && (request.person_id.is_some() || request.person_name.is_some()) {
            return Err("照合には登録する人物を指定できません".into());
        }
        if registration {
            if let Some(person) = &request.person_id {
                if !people(&tx)?.iter().any(|p| &p.id == person) || request.person_name.is_some() {
                    return Err("追加登録する人物の指定が不正です".into());
                }
            } else {
                valid_name(request.person_name.as_deref().unwrap_or(""))?;
            }
        }
        let selected: Vec<_> = if let Some(selected) = &request.selected_windows {
            enrollment::validate_selection(
                &enrollment::candidates(&tx, &view)?,
                request
                    .speaker_id
                    .as_deref()
                    .ok_or("登録する話者がありません")?,
                selected,
            )?;
            selected.clone()
        } else {
            windows(&tx, &view)?
                .into_iter()
                .filter(|w| {
                    request
                        .speaker_id
                        .as_ref()
                        .is_none_or(|s| s == &w.speaker_id)
                })
                .collect()
        };
        if selected.is_empty() {
            return Err(
                "登録・照合に使える単独の発言がありません。話者分離の結果と音声を確認してください"
                    .into(),
            );
        }
        let plan = Plan {
            resident_runtime: runtime,
            matching_options: if registration {
                None
            } else {
                Some(if let Some(intent) = intent {
                    intent.policy.matching
                } else {
                    super::voice_preferences::load(&tx)?.payload
                })
            },
            matching_policy: (!registration).then(voice::MatchingPolicy::fixed),
            schema_version: crate::current_formats::VOICE,
            engine,
            extractor,
            book_hash: request.book_hash.clone(),
            working_hash: hash,
            audio_manifest_hash: source.manifest_hash,
            person_id: request.person_id.clone(),
            person_name: request.person_name.clone(),
            windows: selected,
        };
        let spec = JobSpec {
            meeting_id: request.meeting_id.clone(),
            kind: if registration {
                JobKind::VoiceRegistration
            } else {
                JobKind::VoiceMatching
            },
            operation_id: request.operation_id.clone(),
            input_analysis_id: Some(view.id),
            input_hash: view.content_hash,
            profile_snapshot: model_profiles::jobs::attach(
                serde_json::json!({"profile":"standard","engine":"sherpa-onnx"}),
                managed,
            )?,
            parameters: serde_json::json!({"voice":plan,"voiceRequest":request,"automaticAnalysisProgress":automatic}),
            total_units: Some(1),
        };
        let job = jobs::enqueue_in_transaction(&tx, &spec)?;
        if let Some(intent) = intent {
            intent.enqueued(&tx, &job.id, false)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(job)
    }
    pub fn check_voice_plan(&self, spec: &JobSpec, plan: &Plan) -> Result<(), String> {
        self.require_data_writable()?;
        if self
            .recorded_analysis_input(&spec.meeting_id)?
            .0
            .manifest_hash
            != plan.audio_manifest_hash
        {
            return Err("声の処理に使用する音声が変更されています".into());
        }
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        check_plan(&tx, spec, plan)
    }
    pub fn publish_voice_result(
        &self,
        spec: &JobSpec,
        plan: &Plan,
        features: Vec<(Window, Vec<f32>)>,
        job_id: &str,
    ) -> Result<JobSnapshot, String> {
        self.require_data_writable()?;
        let _voice_lock = self.lock_voice_audio()?;
        self.recover_voice_audio()?;
        let _clip_cleanup = audio::Cleanup(self);
        let registration_person = plan
            .person_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut clips = Vec::new();
        let cancellation = self.job_cancellation(job_id, &|| false);
        if spec.kind == JobKind::VoiceRegistration {
            self.check_voice_plan(spec, plan)?;
            for (window, vector) in &features {
                voice::normalize(vector)?;
                if !plan.windows.contains(window) {
                    return Err("登録音声の区間が一致しません".into());
                }
                let id = Uuid::new_v4().to_string();
                clips.push(self.stage_voice_clip(
                    &registration_person,
                    &id,
                    &spec.meeting_id,
                    &window.track_id,
                    window.start_us,
                    window.end_us,
                    &|| cancellation.requested(),
                )?);
            }
        }
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        check_plan(&tx, spec, plan)?;
        let job = jobs::load_job(&tx, job_id)?.ok_or("声の処理がありません")?;
        if job.state != "running" {
            return Err("声の処理が停止しています".into());
        }
        if jobs::read_fixed_input(&tx, job_id)?.0 != *spec {
            return Err("声の処理の固定ジョブが一致しません".into());
        }
        let mut seen = BTreeSet::new();
        for (window, vector) in &features {
            if !plan.windows.iter().any(|w| {
                w.speaker_id == window.speaker_id
                    && w.track_id == window.track_id
                    && w.start_us == window.start_us
                    && w.end_us == window.end_us
            }) || !seen.insert((
                window.speaker_id.clone(),
                window.track_id.clone(),
                window.start_us,
                window.end_us,
            )) {
                return Err("抽出した声の音声区間が固定条件と一致しません".into());
            }
            voice::normalize(vector)?;
        }
        if spec.kind == JobKind::VoiceRegistration {
            if features.is_empty() {
                return Err("この音声から声の特徴を取得できませんでした".into());
            }
            let person = registration_person;
            if plan.person_id.is_none() {
                if people(&tx)?.len() >= 1000 {
                    return Err("登録した人物は1000人までです".into());
                }
                tx.execute(
                    "INSERT INTO voice_people(id,name,created_at) VALUES(?1,?2,?3)",
                    params![
                        person,
                        valid_name(plan.person_name.as_deref().unwrap_or(""))?,
                        now_ms()?
                    ],
                )
                .map_err(|e| e.to_string())?;
            }
            let count: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM voice_samples WHERE person_id=?1",
                    [&person],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            if count + features.len() as i64 > 64 {
                return Err("一人につき登録した声は64区間までです".into());
            }
            for ((window, vector), clip) in features.into_iter().zip(&clips) {
                tx.execute("INSERT INTO voice_samples(id,person_id,model_hash,extractor_version,dimension,vector,source_meeting_id,source_analysis_id,source_track_id,start_us,end_us,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",params![clip.id,person,plan.engine.embedding_model.sha256,voice::EXTRACTOR,vector.len() as i64,voice::encode(&vector)?,spec.meeting_id,spec.input_analysis_id,window.track_id,window.start_us,window.end_us,now_ms()?]).map_err(|e|e.to_string())?;
            }
            for clip in &clips {
                clip.insert(&tx)?;
            }
            tx.execute(
                "UPDATE voice_people SET version=version+1 WHERE id=?1",
                [&person],
            )
            .map_err(|e| e.to_string())?;
            validate_registry(&tx)?;
            let speaker = &plan
                .windows
                .first()
                .ok_or("登録する話者がありません")?
                .speaker_id;
            let name = people(&tx)?
                .into_iter()
                .find(|p| p.id == person)
                .ok_or("人物登録がありません")?
                .name;
            apply_names(
                &tx,
                &spec.meeting_id,
                spec.input_analysis_id
                    .as_deref()
                    .ok_or("解析版がありません")?,
                &[(speaker.clone(), Some(name.clone()))],
            )?;
            // A speaker added only in the working draft is not a row of the
            // immutable analysis. Save its name in that draft and its voice in
            // the independent registry, without inventing an analysis FK.
            let persisted: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM speakers WHERE analysis_revision_id=?1 AND id=?2)",
                    params![spec.input_analysis_id, speaker],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            if persisted {
                tx.execute("INSERT INTO voice_matches(id,meeting_id,analysis_revision_id,speaker_id,person_id,name_snapshot,state,similarity,model_hash,policy_version,created_at) VALUES(?1,?2,?3,?4,?5,?6,'confirmed',NULL,?7,'manual_enrollment_v1',?8) ON CONFLICT(analysis_revision_id,speaker_id) DO UPDATE SET person_id=excluded.person_id,name_snapshot=excluded.name_snapshot,state='confirmed',similarity=NULL,model_hash=excluded.model_hash,policy_version=excluded.policy_version,created_at=excluded.created_at",params![Uuid::new_v4().to_string(),spec.meeting_id,spec.input_analysis_id,speaker,person,name,plan.engine.embedding_model.sha256,now_ms()?]).map_err(|e|e.to_string())?;
            }
        } else {
            publish_matches_observed(&tx, spec, plan, features, &|done, total| {
                self.job_store
                    .record_voice_match_progress(job_id, || ExecutionProgress {
                        phase: if done == total { "saving" } else { "matching" }.into(),
                        completed: plan.windows.len() + done,
                        total: plan.windows.len() + total + 1,
                        phase_completed: done,
                        phase_total: total,
                    });
            })?;
        }
        for clip in &clips {
            tx.execute(
                "DELETE FROM voice_audio_operations WHERE sample_key=?1 AND kind='install'",
                [&clip.id],
            )
            .map_err(|e| e.to_string())?;
        }
        let checkpoint = "{\"voiceResult\":true}";
        let sequence: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(sequence),0)+1 FROM job_checkpoints WHERE job_id=?1",
                [job_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        tx.execute("INSERT INTO job_checkpoints(id,job_id,sequence,completed_units,checkpoint_json,checkpoint_hash,created_at) VALUES(?1,?2,?3,1,?4,?5,?6)",params![Uuid::new_v4().to_string(),job_id,sequence,checkpoint,jobs::checkpoint_hash(&job.spec_hash,1,checkpoint),now_ms()?]).map_err(|e|e.to_string())?;
        // Side effects and completion are one transaction: no half-registered person.
        tx.execute("UPDATE processing_jobs SET state='succeeded',completed_units=1,finished_at=?1,updated_at=?1 WHERE id=?2 AND state='running'",params![now_ms()?,job_id]).map_err(|e|e.to_string())?;
        let result = jobs::load_job(&tx, job_id)?.ok_or("声の処理がありません")?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(result)
    }
    pub fn decide_voice_match(
        &self,
        meeting: &str,
        analysis: &str,
        speaker: &str,
        person: Option<String>,
        expected_working_hash: &str,
    ) -> Result<(), String> {
        self.require_data_writable()?;
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        self.require_meeting_writable(&tx, meeting)?;
        let (view, _, hash) = working(&tx, meeting)?;
        if view.id != analysis
            || hash != expected_working_hash
            || !view.speakers.iter().any(|s| s.id == speaker)
        {
            return Err("文字起こしが変更されています。再読込してください".into());
        }
        let existing = matches(&tx, analysis)?
            .into_iter()
            .find(|m| m.speaker_id == speaker);
        let Some(existing) = existing else {
            // 照合結果のない話者にも、登録した人物を選んで名前を適用できる。
            // 声の特徴量は使わないので、登録した声は変えない。
            let person = person.ok_or("照合結果がありません")?;
            return link_person_manually(tx, meeting, analysis, speaker, &person);
        };
        if let Some(person) = person {
            let name = people(&tx)?
                .into_iter()
                .find(|p| p.id == person)
                .ok_or("人物登録がありません")?
                .name;
            apply_names(
                &tx,
                meeting,
                analysis,
                &[(speaker.to_string(), Some(name.clone()))],
            )?;
            tx.execute("UPDATE voice_matches SET person_id=?1,name_snapshot=?2,state='confirmed',similarity=NULL WHERE id=?3",params![person,name,existing.id]).map_err(|e|e.to_string())?;
        } else {
            // Clear only a name that still matches this identity's applied snapshot.
            if matches!(existing.state.as_str(), "confirmed" | "automatic")
                && view.speakers.iter().any(|s| {
                    s.id == speaker && s.display_name.as_deref() == Some(&existing.name_snapshot)
                })
            {
                apply_names(&tx, meeting, analysis, &[(speaker.to_string(), None)])?;
            }
            tx.execute(
                "UPDATE voice_matches SET person_id=NULL,state='dismissed' WHERE id=?1",
                [existing.id],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }
}
/// 手動の対応は声の照合に基づかないので、照合に使ったモデルはない。列の制約のため0を入れる。
const MANUAL_LINK_MODEL_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";
const MANUAL_LINK_POLICY: &str = "manual_link_v1";

/// 照合結果のない話者を、登録した人物に結び付けて名前を適用する。
/// 解析の話者は確認済みの対応として記録し、後の照合で上書きされない。
/// 下書きだけにある話者（手動で追加した話者）は解析の行がないので、名前だけを適用する。
fn link_person_manually(
    tx: Transaction<'_>,
    meeting: &str,
    analysis: &str,
    speaker: &str,
    person: &str,
) -> Result<(), String> {
    let name = people(&tx)?
        .into_iter()
        .find(|p| p.id == person)
        .ok_or("人物登録がありません")?
        .name;
    apply_names(
        &tx,
        meeting,
        analysis,
        &[(speaker.to_string(), Some(name.clone()))],
    )?;
    let persisted: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM speakers WHERE analysis_revision_id=?1 AND id=?2)",
            params![analysis, speaker],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if persisted {
        tx.execute("INSERT INTO voice_matches(id,meeting_id,analysis_revision_id,speaker_id,person_id,name_snapshot,state,similarity,model_hash,policy_version,created_at) VALUES(?1,?2,?3,?4,?5,?6,'confirmed',NULL,?7,?8,?9)",params![Uuid::new_v4().to_string(),meeting,analysis,speaker,person,name,MANUAL_LINK_MODEL_HASH,MANUAL_LINK_POLICY,now_ms()?]).map_err(|e|e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}
pub(super) fn valid_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
        Err("人物名を1〜200文字で入力してください".into())
    } else {
        Ok(name.into())
    }
}
fn check_plan(tx: &Transaction<'_>, spec: &JobSpec, plan: &Plan) -> Result<(), String> {
    let (view, _, hash) = working(tx, &spec.meeting_id)?;
    if Some(&view.id) != spec.input_analysis_id.as_ref()
        || view.content_hash != spec.input_hash
        || hash != plan.working_hash
        || !matching_book_hash_matches(tx, &plan.book_hash)?
    {
        return Err("会議・編集・人物登録が変更されています。新しく照合してください".into());
    }
    if serde_json::to_value(plan).map_err(|e| e.to_string())? != spec.parameters["voice"] {
        return Err("声の処理の固定条件が一致しません".into());
    }
    if plan.resident_runtime.is_none() {
        return Err(mon_models::engine::resident::MISSING_RUNTIME.into());
    }
    if plan.schema_version != crate::current_formats::VOICE {
        return Err("非対応の声の処理形式です".into());
    }
    if spec.kind == JobKind::VoiceMatching {
        plan.matching_options
            .ok_or("照合の閾値がありません")?
            .validate()?;
        if plan.matching_policy != Some(voice::MatchingPolicy::fixed()) {
            return Err("声の自動適用方針が不正です".into());
        }
    } else if plan.matching_options.is_some() || plan.matching_policy.is_some() {
        return Err("登録の計画に照合条件を混在させることはできません".into());
    }
    if spec.kind == JobKind::VoiceRegistration
        && spec.parameters["voiceRequest"]["selectedWindows"].is_array()
    {
        let request: Start = serde_json::from_value(spec.parameters["voiceRequest"].clone())
            .map_err(|e| e.to_string())?;
        if request.selected_windows.as_ref() != Some(&plan.windows) {
            return Err("選択した登録区間と固定条件が一致しません".into());
        }
        return enrollment::validate_selection(
            &enrollment::candidates(tx, &view)?,
            request
                .speaker_id
                .as_deref()
                .ok_or("登録する話者がありません")?,
            &plan.windows,
        );
    }
    if plan.schema_version != crate::current_formats::VOICE {
        return Err("声の処理の計画形式が不正です".into());
    }
    let allowed = windows(tx, &view)?;
    if plan.windows.iter().any(|w| {
        !allowed.iter().any(|a| {
            a.speaker_id == w.speaker_id
                && a.track_id == w.track_id
                && a.start_us == w.start_us
                && a.end_us == w.end_us
        })
    }) {
        return Err("声の音声区間が変更されています".into());
    }
    Ok(())
}
fn apply_names(
    tx: &Transaction<'_>,
    meeting: &str,
    analysis: &str,
    names: &[(String, Option<String>)],
) -> Result<(), String> {
    let mut draft = if let Some(d) = drafts::load_draft(tx, meeting)? {
        d
    } else {
        let id = Uuid::new_v4().to_string();
        let payload = TranscriptDraftPayload::default();
        let json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        let hash = drafts::draft_hash(&json);
        tx.execute("INSERT INTO working_drafts(id,meeting_id,target_kind,base_analysis_id,schema_version,payload_json,content_hash,lock_version,created_at,updated_at) VALUES(?1,?2,'transcript',?3,4,?4,?5,0,?6,?6)",params![id,meeting,analysis,json,hash,now_ms()?]).map_err(|e|e.to_string())?;
        drafts::load_draft(tx, meeting)?.ok_or("下書きがありません")?
    };
    for (speaker, name) in names {
        draft
            .payload
            .speaker_names
            .retain(|e| &e.speaker_id != speaker);
        draft.payload.speaker_names.push(drafts::SpeakerNameEdit {
            speaker_id: speaker.clone(),
            display_name: name.clone(),
        });
    }
    drafts::save_in_transaction(tx, &draft.id, draft.lock_version, draft.payload)?;
    Ok(())
}
#[cfg(any(test, feature = "test-support"))]
fn publish_matches(
    tx: &Transaction<'_>,
    spec: &JobSpec,
    plan: &Plan,
    features: Vec<(Window, Vec<f32>)>,
) -> Result<(), String> {
    publish_matches_observed(tx, spec, plan, features, &|_, _| {})
}
fn publish_matches_observed(
    tx: &Transaction<'_>,
    spec: &JobSpec,
    plan: &Plan,
    features: Vec<(Window, Vec<f32>)>,
    observe: &impl Fn(usize, usize),
) -> Result<(), String> {
    // 呼び出し元が同じトランザクションの check_plan で照合している。
    let (view, _, _) = stored_working(tx, &spec.meeting_id)?;
    let old = matches(tx, &view.id)?;
    let mut q=tx.prepare("SELECT person_id,dimension,vector FROM voice_samples WHERE model_hash=?1 AND extractor_version=?2 ORDER BY person_id,id").map_err(|e|e.to_string())?;
    let mut rows = q
        .query(params![
            plan.engine.embedding_model.sha256,
            voice::EXTRACTOR
        ])
        .map_err(|e| e.to_string())?;
    let mut registered: BTreeMap<String, Vec<Vec<f32>>> = BTreeMap::new();
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        registered
            .entry(r.get(0).map_err(|e| e.to_string())?)
            .or_default()
            .push(voice::decode(
                &r.get::<_, Vec<u8>>(2).map_err(|e| e.to_string())?,
                r.get::<_, u32>(1).map_err(|e| e.to_string())? as usize,
            )?);
    }
    let mut centroids = BTreeMap::new();
    for (person, samples) in registered {
        if let Ok(c) = voice::centroid(&samples) {
            centroids.insert(person, c);
        }
    }
    let people = people(tx)?;
    let mut queries: BTreeMap<String, Vec<Vec<f32>>> = BTreeMap::new();
    let mut clean_speakers = BTreeSet::new();
    for (w, v) in features {
        if w.end_us - w.start_us
            >= plan
                .matching_policy
                .as_ref()
                .map_or(3_000_000, |p| p.min_query_duration_us)
        {
            clean_speakers.insert(w.speaker_id.clone());
        }
        queries.entry(w.speaker_id).or_default().push(v);
    }
    let mut ranked = Vec::new();
    let speakers = plan
        .windows
        .iter()
        .map(|w| w.speaker_id.clone())
        .collect::<BTreeSet<_>>();
    let total = speakers.len();
    observe(0, total);
    for (index, speaker) in speakers.into_iter().enumerate() {
        struct Observation<'a, F: Fn(usize, usize)>(&'a F, usize, usize);
        impl<F: Fn(usize, usize)> Drop for Observation<'_, F> {
            fn drop(&mut self) {
                (self.0)(self.1, self.2);
            }
        }
        let _observation = Observation(observe, index + 1, total);
        let vectors = queries.remove(&speaker).unwrap_or_default();
        if old.iter().any(|m| {
            m.speaker_id == speaker
                && (matches!(m.state.as_str(), "confirmed" | "dismissed")
                    || spec.kind == JobKind::VoiceMatching
                        && m.state == "automatic"
                        && view
                            .speakers
                            .iter()
                            .any(|s| s.id == speaker && s.display_name.is_some()))
        }) {
            continue;
        }
        let vector = match voice::centroid(&vectors) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let mut scores = centroids
            .iter()
            .filter_map(|(id, c)| voice::similarity(&vector, c).ok().map(|s| (id, s)))
            .collect::<Vec<_>>();
        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
        let Some((person, score)) = scores.first() else {
            continue;
        };
        let options = plan.matching_options.ok_or("声の照合設定がありません")?;
        let automatic = options.accepts(
            *score,
            scores.get(1).map(|s| s.1),
            clean_speakers.contains(&speaker),
        ) && view
            .speakers
            .iter()
            .any(|s| s.id == speaker && s.display_name.is_none());
        if !automatic && *score < 0.5 {
            continue;
        }
        ranked.push((speaker, (*person).clone(), *score, automatic));
    }
    // If distinct overlapping voices nominate the same identity, neither is automatic.
    let mut conflicts = BTreeSet::new();
    for (a, person, _, _) in &ranked {
        for (b, other, _, _) in &ranked {
            if a != b && person == other {
                let overlap:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM speaker_segments a JOIN speaker_segments b ON a.analysis_revision_id=b.analysis_revision_id AND a.track_id=b.track_id AND a.start_us<b.end_us AND b.start_us<a.end_us WHERE a.analysis_revision_id=?1 AND a.speaker_id=?2 AND b.speaker_id=?3)",params![view.id,a,b],|r|r.get(0)).map_err(|e|e.to_string())?;
                if overlap {
                    conflicts.insert(a.clone());
                    conflicts.insert(b.clone());
                }
            }
        }
    }
    for speaker in plan
        .windows
        .iter()
        .map(|w| &w.speaker_id)
        .collect::<BTreeSet<_>>()
    {
        tx.execute("DELETE FROM voice_matches WHERE analysis_revision_id=?1 AND speaker_id=?2 AND state='candidate'",params![view.id,speaker]).map_err(|e|e.to_string())?;
    }
    for (speaker, person, _, _) in &ranked {
        for existing in old.iter().filter(|m| {
            m.speaker_id != *speaker
                && m.person_id.as_ref() == Some(person)
                && matches!(m.state.as_str(), "confirmed" | "automatic")
        }) {
            let overlap:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM speaker_segments a JOIN speaker_segments b ON a.analysis_revision_id=b.analysis_revision_id AND a.track_id=b.track_id AND a.start_us<b.end_us AND b.start_us<a.end_us WHERE a.analysis_revision_id=?1 AND a.speaker_id=?2 AND b.speaker_id=?3)",params![view.id,speaker,existing.speaker_id],|r|r.get(0)).map_err(|e|e.to_string())?;
            if overlap {
                conflicts.insert(speaker.clone());
            }
        }
    }
    let policy_version = plan
        .matching_options
        .ok_or("声の照合設定がありません")?
        .policy_version();
    let mut names = Vec::new();
    for (speaker, person, score, automatic) in ranked {
        let name = people
            .iter()
            .find(|p| p.id == person)
            .ok_or("人物登録がありません")?
            .name
            .clone();
        let automatic = automatic && !conflicts.contains(&speaker);
        tx.execute("INSERT INTO voice_matches(id,meeting_id,analysis_revision_id,speaker_id,person_id,name_snapshot,state,similarity,model_hash,policy_version,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT(analysis_revision_id,speaker_id) DO UPDATE SET person_id=excluded.person_id,name_snapshot=excluded.name_snapshot,state=excluded.state,similarity=excluded.similarity,model_hash=excluded.model_hash,policy_version=excluded.policy_version,created_at=excluded.created_at",params![Uuid::new_v4().to_string(),spec.meeting_id,view.id,speaker,person,name,if automatic{"automatic"}else{"candidate"},score,plan.engine.embedding_model.sha256,policy_version,now_ms()?]).map_err(|e|e.to_string())?;
        if automatic {
            names.push((speaker, Some(name)));
        }
    }
    if !names.is_empty() {
        apply_names(tx, &spec.meeting_id, &view.id, &names)?;
    }
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_support;
