//! Completed and interrupted-prefix publication. Durable plans bind original evidence,
//! output UUIDs and staging inodes; a DB rollback never removes raw audio.
use super::manifest::{insert_capture_asset, CapturedFile};
use super::*;
use crate::audio::flac::{encode_segment_file_pending, SavedFlac};
use crate::audio_clock::ClockSegment;
use crate::recording_segments::{FlacGroup, Prefix};
#[cfg(windows)]
use mon_native::windows_io as libc;
#[cfg(windows)]
use mon_native::windows_io::AsRawFd;
use std::io::Seek;
#[cfg(unix)]
use std::os::fd::AsRawFd;

use super::super::publication_files as files;
mod inventory;
#[cfg(any(target_os = "macos", windows))]
pub(in crate::storage) mod relocation;
use files::{Directory, Identity, Stamp};
pub(in crate::storage) use inventory::{inspect_workspaces, WorkspaceFiles};
#[cfg(all(test, target_os = "macos"))]
#[path = "../../storage_integration_tests/retained/recordings/flac/dense_tests.rs"]
mod dense_tests;
#[cfg(any(test, feature = "test-support"))]
#[path = "../../storage_integration_tests/retained/recordings/flac/tests.rs"]
pub(in crate::storage) mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    schema_version: u32,
    pub(super) input_hash: String,
    pub(super) recording_directory: Identity,
    pub tracks: Vec<TrackPlan>,
}
#[cfg(target_os = "macos")]
impl Plan {
    pub(super) fn has_review_shape(&self, lanes: usize) -> bool {
        self.schema_version == 1
            && inventory::valid_hash(&self.input_hash)
            && self.tracks.len() == lanes
            && self.tracks.iter().all(|track| {
                uuid(&track.id)
                    && track.directory.validate(true).is_ok()
                    && !track.chunks.is_empty()
                    && track.chunks.len() <= 1024
                    && track.chunks.iter().all(|chunk| uuid(chunk))
            })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackPlan {
    pub id: String,
    directory: Identity,
    pub chunks: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioProof {
    size: u64,
    sha256: String,
    frames: u64,
    sample_rate: u32,
    channels: u32,
}
impl From<SavedFlac> for AudioProof {
    fn from(saved: SavedFlac) -> Self {
        Self {
            size: saved.size,
            sha256: saved.sha256,
            frames: saved.frames,
            sample_rate: saved.sample_rate,
            channels: saved.channels,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    schema_version: u32,
    input_hash: String,
    pub chunk_id: String,
    pub staging_name: String,
    pub staging_identity: Option<Identity>,
    pub audio: Option<AudioProof>,
}

// 試験用（test・test-support）でだけ使う。製品の構成では使われない。
#[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
struct Chunk {
    id: String,
    // 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
    #[allow(dead_code)]
    file: CapturedFile,
    audio: AudioProof,
    maps: Vec<ClockSegment>,
    stamp: Stamp,
    receipt: Stamp,
}
// 試験用（test・test-support）でだけ使う。製品の構成では使われない。
#[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
struct Track {
    // 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
    #[allow(dead_code)]
    id: String,
    kind: &'static str,
    directory: Directory,
    chunks: Vec<Chunk>,
}
// 試験用（test・test-support）でだけ使う。製品の構成では使われない。
#[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
pub(super) struct Publication {
    root: Directory,
    plan_name: &'static str,
    lock: File,
    lock_stamp: Stamp,
    plan_stamp: Stamp,
    documents: Vec<(String, Stamp)>,
    tracks: Vec<Track>,
    #[cfg(any(target_os = "macos", windows))]
    recovery_rebind: Option<relocation::RecoveryRebind>,
}
pub(crate) const PARTIAL_PLAN: &str = "partial-flac.json";
pub(crate) const COMPLETED_PLAN: &str = "completed-flac.json";
const LOCK: &str = ".final-flac.lock";

fn hash(bytes: &[u8]) -> String {
    mon_core::hash::sha256_hex(bytes)
}
fn uuid(value: &str) -> bool {
    crate::input_levels::valid_owner(value)
}
impl Publication {
    // 試験用（test・test-support）でだけ使う。製品の構成では使われない。
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub(super) fn prepare_completed(
        storage: &Storage,
        base: &Path,
        manifest_hash: &str,
        origin: i64,
        prefixes: &[Prefix],
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        let active: Vec<_> = prefixes
            .iter()
            .filter(|prefix| prefix.frames() > 0)
            .collect();
        let generations = active
            .iter()
            .map(|prefix| prefix.content_hash())
            .collect::<Result<Vec<_>, _>>()?;
        let input_hash = hash(
            &serde_json::to_vec(&serde_json::json!({
                "version":1,"kind":"completed","manifestHash":manifest_hash,
                "originNanoseconds":origin,"prefixes":generations,
            }))
            .map_err(|e| e.to_string())?,
        );
        // Four-minute groups keep the complete raw-prefix capacity within the
        // existing 1,024 DB chunks, including entries split by dense clocks.
        let groups = active
            .iter()
            .map(|prefix| prefix.flac_groups_with_seconds(origin, 240))
            .collect::<Result<Vec<_>, _>>()?;
        Self::prepare_groups(
            storage,
            base,
            input_hash,
            &active,
            groups,
            COMPLETED_PLAN,
            cancelled,
            #[cfg(any(target_os = "macos", windows))]
            None,
        )
    }

    // 試験用（test・test-support）でだけ使う。製品の構成では使われない。
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub(super) fn prepare_recovery(
        storage: &Storage,
        base: &Path,
        review_hash: &str,
        content_hash: &str,
        document: &serde_json::Value,
        origin: i64,
        prefixes: &[Prefix],
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        partial::check_cancel(cancelled)?;
        if prefixes.is_empty() || prefixes.len() > 2 {
            return Err("部分救出の原音声がありません".into());
        }
        let all_groups = prefixes
            .iter()
            .map(|prefix| prefix.flac_groups(origin))
            .collect::<Result<Vec<_>, _>>()?;
        if all_groups
            .iter()
            .any(|groups| groups.is_empty() || groups.len() > 1024)
        {
            return Err("部分救出のFLAC区間数が対応範囲外です".into());
        }
        for groups in &all_groups {
            let maps: usize = groups.iter().map(|group| group.clock_segments.len()).sum();
            let bytes: usize = groups
                .iter()
                .flat_map(|group| &group.clock_segments)
                .map(|map| map.mapping_json.len())
                .sum();
            if maps > crate::audio_clock::MAX_CLOCK_SEGMENTS
                || bytes > crate::audio_clock::MAX_CLOCK_MAPPING_BYTES
            {
                return Err("部分救出の時刻対応が保存・読戻しの容量上限を超えています".into());
            }
        }
        let input_hash = partial::input_hash(review_hash, origin, prefixes)?;
        #[cfg(any(target_os = "macos", windows))]
        let recovery_rebind = relocation::recovery_input(storage, base, content_hash)?;
        #[cfg(any(target_os = "macos", windows))]
        if let Some(proof) = &recovery_rebind {
            proof.verify_document_before_conversion(
                &Directory::open(&storage.root.join(base))?,
                document,
            )?;
        }
        #[cfg(any(target_os = "macos", windows))]
        let input_hash = recovery_rebind
            .as_ref()
            .map(|p| p.input_hash().to_owned())
            .unwrap_or(input_hash);
        #[cfg(not(any(target_os = "macos", windows)))]
        let _ = (content_hash, document);
        Self::prepare_groups(
            storage,
            base,
            input_hash,
            &prefixes.iter().collect::<Vec<_>>(),
            all_groups,
            PARTIAL_PLAN,
            cancelled,
            #[cfg(any(target_os = "macos", windows))]
            recovery_rebind,
        )
    }

    // 試験用（test・test-support）でだけ使う。製品の構成では使われない。
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    fn prepare_groups(
        storage: &Storage,
        base: &Path,
        input_hash: String,
        prefixes: &[&Prefix],
        all_groups: Vec<Vec<FlacGroup>>,
        plan_name: &'static str,
        cancelled: &impl Fn() -> bool,
        #[cfg(any(target_os = "macos", windows))] recovery_rebind: Option<
            relocation::RecoveryRebind,
        >,
    ) -> Result<Self, String> {
        partial::check_cancel(cancelled)?;
        if prefixes.is_empty()
            || prefixes.len() > 2
            || all_groups.len() != prefixes.len()
            || all_groups
                .iter()
                .any(|groups| groups.is_empty() || groups.len() > 1024)
        {
            return Err("原音声の集約トラック・区間数が対応範囲外です".into());
        }
        for groups in &all_groups {
            let maps: usize = groups.iter().map(|group| group.clock_segments.len()).sum();
            let bytes: usize = groups
                .iter()
                .flat_map(|group| &group.clock_segments)
                .map(|map| map.mapping_json.len())
                .sum();
            if maps > crate::audio_clock::MAX_CLOCK_SEGMENTS
                || bytes > crate::audio_clock::MAX_CLOCK_MAPPING_BYTES
            {
                return Err("原音声の時刻対応が保存・読戻しの容量上限を超えています".into());
            }
        }
        storage.require_data_writable()?;
        storage.managed_anchor.verify()?;
        let root = Directory::open(&storage.root.join(base))?;
        let lock = match root.optional(LOCK, true)? {
            Some(file) => file,
            None => root.create(LOCK)?,
        };
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("この録音のFLAC確定は別の処理で実行中です".into());
        }
        let lock_stamp = Stamp::read(&lock)?;
        lock_stamp.require(&root.required(LOCK, false)?)?;
        if root.read_json(plan_name)?.is_none() {
            let parent = Directory::open(root.path.parent().ok_or("録音管理先がありません")?)?;
            let mut tracks = Vec::new();
            for groups in &all_groups {
                let id = Uuid::new_v4().to_string();
                let directory = parent.create_child(&id)?;
                tracks.push(TrackPlan {
                    id,
                    directory: directory.identity,
                    chunks: groups.iter().map(|_| Uuid::new_v4().to_string()).collect(),
                });
            }
            let plan = Plan {
                schema_version: 1,
                input_hash: input_hash.clone(),
                recording_directory: root.identity.clone(),
                tracks,
            };
            root.json(plan_name, &plan, None)?;
        }
        // Value and stamp must describe one exact immutable generation.
        let (plan_bytes, plan_stamp) = root
            .read_json(plan_name)?
            .ok_or("FLAC確定計画がありません")?;
        #[cfg(any(target_os = "macos", windows))]
        if let Some(proof) = &recovery_rebind {
            proof.verify_plan(&plan_bytes)?;
        }
        let mut plan: Plan = serde_json::from_slice(&plan_bytes).map_err(|e| e.to_string())?;
        #[cfg(any(target_os = "macos", windows))]
        relocation::effective_plan(storage, &root.path, plan_name, &plan_bytes, &mut plan)?;
        if plan.schema_version != 1
            || plan.input_hash != input_hash
            || plan.recording_directory != root.identity
            || plan.tracks.len() != prefixes.len()
        {
            return Err("FLAC確定計画と原音声・録音manifestが一致しません".into());
        }
        let mut tracks = Vec::new();
        let mut ids = std::collections::HashSet::new();
        for (lane, track_plan) in plan.tracks.into_iter().enumerate() {
            if !uuid(&track_plan.id)
                || !ids.insert(track_plan.id.clone())
                || track_plan.chunks.len() != all_groups[lane].len()
            {
                return Err("FLAC確定計画の識別子・区間数が不正です".into());
            }
            let directory = Directory::open(&root.path.parent().unwrap().join(&track_plan.id))?;
            if directory.identity != track_plan.directory {
                return Err("FLAC保存先の実体が変更されています".into());
            }
            let mut chunks = Vec::new();
            let jobs: Vec<_> = track_plan
                .chunks
                .into_iter()
                .zip(&all_groups[lane])
                .collect();
            for (id, _) in &jobs {
                if !uuid(id) || !ids.insert(id.clone()) {
                    return Err("FLAC区間の識別子が不正です".into());
                }
            }
            prefixes[lane].verify_at(&root.path, cancelled)?;
            mon_core::observation::stage("converting_audio", Some(jobs.len() as u64), "files");
            for (id, group) in jobs {
                partial::check_cancel(cancelled)?;
                chunks.push(convert(
                    storage,
                    &directory,
                    prefixes[lane],
                    group,
                    &input_hash,
                    id,
                    cancelled,
                )?);
            }
            prefixes[lane].verify_at(&root.path, cancelled)?;
            tracks.push(Track {
                id: track_plan.id,
                kind: match prefixes[lane].lane() {
                    crate::recording_segments::Lane::Microphone => "mic",
                    crate::recording_segments::Lane::System => "system",
                },
                directory,
                chunks,
            });
        }
        let result = Self {
            root,
            plan_name,
            lock,
            lock_stamp,
            plan_stamp,
            documents: Vec::new(),
            tracks,
            #[cfg(any(target_os = "macos", windows))]
            recovery_rebind,
        };
        result.verify(storage)?;
        Ok(result)
    }

    // 試験用（test・test-support）でだけ使う。製品の構成では使われない。
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub(super) fn recovery_document(
        &mut self,
        storage: &Storage,
        value: &serde_json::Value,
    ) -> Result<CapturedFile, String> {
        self.verify(storage)?;
        let name = "partial-recovery.json";
        let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        if self.root.read_json(name)?.is_none() {
            self.root.json(name, value, None)?;
        }
        let (current, mut stamp) = self
            .root
            .read_json(name)?
            .ok_or("部分救出の記録がありません")?;
        if current != bytes {
            #[cfg(any(target_os = "macos", windows))]
            if let Some(proof) = &self.recovery_rebind {
                proof.require_document(&self.root, &current, value)?;
                self.root.json(name, value, Some(&stamp))?;
                #[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
                crash_point("partial-relocation-document");
                let (saved, saved_stamp) = self
                    .root
                    .read_json(name)?
                    .ok_or("部分救出の移動後記録がありません")?;
                if saved != bytes {
                    return Err("部分救出の移動後記録が一致しません".into());
                }
                stamp = saved_stamp;
            } else {
                return Err("部分救出の記録と確認済み範囲が一致しません".into());
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            return Err("部分救出の記録と確認済み範囲が一致しません".into());
        }
        self.documents.push((name.into(), stamp));
        Ok(CapturedFile {
            relative: self
                .root
                .path
                .join(name)
                .strip_prefix(&storage.root)
                .map_err(|e| e.to_string())?
                .to_owned(),
            size_bytes: bytes.len() as i64,
            hash: hash(&bytes),
        })
    }
    // 試験用（test・test-support）でだけ使う。製品の構成では使われない。
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub(super) fn verify(&self, storage: &Storage) -> Result<(), String> {
        storage.require_data_writable()?;
        storage.managed_anchor.verify()?;
        self.root.verify()?;
        self.lock_stamp.require(&self.lock)?;
        self.lock_stamp.require(&self.root.required(LOCK, false)?)?;
        self.plan_stamp
            .require(&self.root.required(self.plan_name, false)?)?;
        for (name, stamp) in &self.documents {
            stamp.require(&self.root.required(name, false)?)?;
        }
        for track in &self.tracks {
            track.directory.verify()?;
            for chunk in &track.chunks {
                chunk.stamp.require(
                    &track
                        .directory
                        .required(&format!("{}.flac", chunk.id), false)?,
                )?;
                chunk.receipt.require(
                    &track
                        .directory
                        .required(&format!(".{}.json", chunk.id), false)?,
                )?;
            }
        }
        Ok(())
    }
    // 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
    #[allow(dead_code)]
    pub(super) fn insert(
        &self,
        tx: &rusqlite::Transaction<'_>,
        meeting: &str,
        session: &str,
        config: &str,
        duration: i64,
        boundary_gaps: bool,
        now: i64,
    ) -> Result<(), String> {
        self.insert_with_gaps(
            tx,
            meeting,
            session,
            config,
            duration,
            boundary_gaps.then_some(("partial_prefix_start_gap", "partial_prefix_end_gap")),
            now,
        )
    }
    // 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
    #[allow(dead_code)]
    pub(super) fn insert_completed(
        &self,
        tx: &rusqlite::Transaction<'_>,
        meeting: &str,
        session: &str,
        config: &str,
        duration: i64,
        now: i64,
    ) -> Result<(), String> {
        self.insert_with_gaps(
            tx,
            meeting,
            session,
            config,
            duration,
            Some(("capture_start_gap", "capture_stop_gap")),
            now,
        )
    }
    fn insert_with_gaps(
        &self,
        tx: &rusqlite::Transaction<'_>,
        meeting: &str,
        session: &str,
        config: &str,
        duration: i64,
        boundary_gaps: Option<(&str, &str)>,
        now: i64,
    ) -> Result<(), String> {
        let mut processing: serde_json::Value =
            serde_json::from_str(config).map_err(|e| e.to_string())?;
        processing["clock_mapping_source"] = serde_json::json!("sealed_raw_v1");
        let config = processing.to_string();
        for track in &self.tracks {
            let audio = &track.chunks[0].audio;
            tx.execute("INSERT INTO audio_tracks(id,meeting_id,session_id,kind,format,sample_rate,channels,state,processing_config_json,created_at,updated_at) VALUES(?1,?2,?3,?4,'flac',?5,?6,'ready',?7,?8,?8)",
                params![track.id, meeting, session, track.kind, audio.sample_rate, audio.channels, config, now]).map_err(|e| e.to_string())?;
            let mut previous = None;
            for (sequence, chunk) in track.chunks.iter().enumerate() {
                let asset = insert_capture_asset(tx, meeting, &chunk.file, "audio/flac", now)?;
                let first = chunk.maps[0].timeline_start_us;
                let last = chunk.maps.last().unwrap().timeline_end_us;
                tx.execute("INSERT INTO audio_chunks(id,meeting_id,track_id,file_asset_id,sequence,start_us,end_us,frame_count,sample_rate,channels,state,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'ready',?11)",
                    params![chunk.id, meeting, track.id, asset, sequence as i64, first, last,
                        chunk.audio.frames as i64, chunk.audio.sample_rate, chunk.audio.channels, now]).map_err(|e| e.to_string())?;
                for map in &chunk.maps {
                    if let Some(end) = previous.filter(|end| *end < map.timeline_start_us) {
                        tx.execute("INSERT INTO audio_gaps(id,track_id,start_us,end_us,reason_code) VALUES(?1,?2,?3,?4,'capture_timestamp_gap')",
                            params![Uuid::new_v4().to_string(), track.id, end, map.timeline_start_us]).map_err(|e| e.to_string())?;
                    }
                    tx.execute("INSERT INTO track_clock_segments(id,track_id,chunk_id,source_frame_start,source_frame_end,timeline_start_us,timeline_end_us,mapping_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                        params![Uuid::new_v4().to_string(), track.id, chunk.id, map.source_frame_start, map.source_frame_end,
                            map.timeline_start_us, map.timeline_end_us, map.mapping_json]).map_err(|e| e.to_string())?;
                    previous = Some(map.timeline_end_us);
                }
            }
            if let Some((start_reason, end_reason)) = boundary_gaps {
                for (start, end, reason) in [
                    (0, track.chunks[0].maps[0].timeline_start_us, start_reason),
                    (previous.unwrap(), duration, end_reason),
                ] {
                    if start < end {
                        tx.execute("INSERT INTO audio_gaps(id,track_id,start_us,end_us,reason_code) VALUES(?1,?2,?3,?4,?5)",
                        params![Uuid::new_v4().to_string(), track.id, start, end, reason]).map_err(|e| e.to_string())?;
                    }
                }
            }
        }
        Ok(())
    }
}

// 試験用（test・test-support）でだけ使う。製品の構成では使われない。
#[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
fn convert(
    storage: &Storage,
    directory: &Directory,
    prefix: &Prefix,
    group: &FlacGroup,
    input_hash: &str,
    id: String,
    requested_cancel: &impl Fn() -> bool,
) -> Result<Chunk, String> {
    convert_inner(
        storage,
        directory,
        prefix,
        group,
        input_hash,
        id,
        requested_cancel,
        true,
    )
}

// 試験用（test・test-support）でだけ使う。製品の構成では使われない。
#[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
fn convert_inner(
    storage: &Storage,
    directory: &Directory,
    prefix: &Prefix,
    group: &FlacGroup,
    input_hash: &str,
    id: String,
    requested_cancel: &impl Fn() -> bool,
    may_rebuild: bool,
) -> Result<Chunk, String> {
    let cancelled = || requested_cancel() || storage.data_write_blocked();
    let _permit = crate::audio::flac::ConversionPermit::acquire(&cancelled)?;
    partial::check_cancel(&cancelled)?;
    let final_name = format!("{id}.flac");
    let receipt_name = format!(".{id}.json");
    let (mut receipt, mut receipt_stamp) =
        if let Some((bytes, stamp)) = directory.read_json(&receipt_name)? {
            let mut checkpoint: Checkpoint =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            #[cfg(any(target_os = "macos", windows))]
            if relocation::effective_checkpoint(
                storage,
                &directory.path,
                &receipt_name,
                &bytes,
                &mut checkpoint,
            )? {
                // A copied checkpoint still names the old inode. Persist the
                // new, independently placed identity before any truncation,
                // encoding or rename so another crash needs no JSON adoption.
                let staging = directory.optional(&checkpoint.staging_name, false)?;
                let published = directory.optional(&final_name, false)?;
                if staging.is_some() && published.is_some() {
                    return Err("移動したFLACの途中名と最終名が重複しています".into());
                }
                let file = staging
                    .or_else(|| published.filter(|_| checkpoint.audio.is_some()))
                    .ok_or("移動したFLACの所有実体がありません")?;
                checkpoint
                    .staging_identity
                    .as_ref()
                    .ok_or("移動したFLACの実体記録がありません")?
                    .require(&file)?;
                stamp.require(&directory.required(&receipt_name, false)?)?;
                storage.require_data_writable()?;
                directory.json(&receipt_name, &checkpoint, Some(&stamp))?;
                #[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
                crash_point("relocation-rebound");
                (
                    checkpoint,
                    directory
                        .read_json(&receipt_name)?
                        .ok_or("移動したFLACの記録がありません")?
                        .1,
                )
            } else {
                (checkpoint, stamp)
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            (checkpoint, stamp)
        } else {
            if directory.optional(&final_name, false)?.is_some() {
                return Err("所有証拠のない最終FLACは採用できません".into());
            }
            let receipt = Checkpoint {
                schema_version: 1,
                input_hash: input_hash.into(),
                chunk_id: id.clone(),
                staging_name: format!(".{id}.{}.part", Uuid::new_v4()),
                staging_identity: None,
                audio: None,
            };
            directory.json(&receipt_name, &receipt, None)?;
            #[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
            crash_point("reserved");
            let stamp = directory.read_json(&receipt_name)?.unwrap().1;
            (receipt, stamp)
        };
    if receipt.schema_version != 1 || receipt.input_hash != input_hash || receipt.chunk_id != id {
        return Err("FLAC区間のチェックポイントが原音声と一致しません".into());
    }
    let staging_uuid = receipt
        .staging_name
        .strip_prefix(&format!(".{id}."))
        .and_then(|name| name.strip_suffix(".part"));
    if !staging_uuid.is_some_and(uuid) {
        return Err("FLAC一時名の予約記録が不正です".into());
    }
    if receipt.staging_identity.is_none() {
        if receipt.audio.is_some() || directory.optional(&final_name, false)?.is_some() {
            return Err("実体が未確定のFLACを採用することはできません".into());
        }
        // A crash between exclusive creation and identity commit leaves only
        // an empty, unclaimed object: encoding has not started. Preserve it,
        // reserve a fresh name, and never adopt/truncate that unknown inode.
        if directory.optional(&receipt.staging_name, false)?.is_some() {
            receipt.staging_name = format!(".{id}.{}.part", Uuid::new_v4());
            directory.json(&receipt_name, &receipt, Some(&receipt_stamp))?;
            receipt_stamp = directory.read_json(&receipt_name)?.unwrap().1;
        }
        let file = directory.create(&receipt.staging_name)?;
        crate::native_fs::sync_handle(&file).map_err(|e| e.to_string())?;
        crate::native_fs::sync_handle(&directory.file).map_err(|e| e.to_string())?;
        #[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
        crash_point("created-before-identity");
        receipt.staging_identity = Some(Identity::file(&file)?);
        directory.json(&receipt_name, &receipt, Some(&receipt_stamp))?;
        receipt_stamp = directory.read_json(&receipt_name)?.unwrap().1;
        #[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
        crash_point("allocated");
    }
    let partial = &receipt.staging_name;
    let staging_identity = receipt.staging_identity.as_ref().unwrap();
    if receipt.audio.is_none() {
        if directory.optional(&final_name, false)?.is_some() {
            return Err("未確定のFLACが最終名へ移されています".into());
        }
        let mut file = directory.required(partial, true)?;
        staging_identity.require(&file)?;
        receipt_stamp.require(&directory.required(&receipt_name, false)?)?;
        storage.require_data_writable()?;
        file.set_len(0).map_err(|e| e.to_string())?;
        file.rewind().map_err(|e| e.to_string())?;
        let mut source = prefix.source_group(group, &cancelled)?;
        mon_core::observation::stage("converting_audio", Some(group.frames), "frames");
        let saved = if may_rebuild {
            encode_segment_file_pending(
                &mut source,
                0,
                group.frames,
                &mut file,
                &cancelled,
                &|_| {},
            )
        } else {
            crate::audio::flac::rebuild_segment_file_pending(
                &mut source,
                0,
                group.frames,
                &mut file,
                &cancelled,
                &|_| {},
            )
        }?;
        staging_identity.require(&directory.required(partial, false)?)?;
        receipt.audio = Some(saved.into());
        directory.json(&receipt_name, &receipt, Some(&receipt_stamp))?;
        receipt_stamp = directory.read_json(&receipt_name)?.unwrap().1;
        #[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
        crash_point("encoded");
    }
    let audio = receipt.audio.clone().unwrap();
    if audio.frames != group.frames
        || audio.sample_rate != prefix.entries().nth(group.first_entry).unwrap().sample_rate
        || audio.channels != prefix.entries().nth(group.first_entry).unwrap().channels
    {
        return Err("FLAC保存形式と原音声の区間が一致しません".into());
    }
    if directory.optional(&final_name, false)?.is_none() {
        let file = directory.required(partial, false)?;
        staging_identity.require(&file)?;
        receipt_stamp.require(&directory.required(&receipt_name, false)?)?;
        directory.rename(partial, &final_name, true)?;
    } else if directory.optional(partial, false)?.is_some() {
        return Err("FLACの一時名と最終名が重複しています".into());
    }
    let file = directory.required(&final_name, false)?;
    staging_identity.require(&file)?;
    let stamp = Stamp::read(&file)?;
    if let Err(error) = verify_derived_audio(storage, &file, &audio, prefix, group, &cancelled) {
        if may_rebuild && matches!(error, crate::audio::flac::VerificationError::Intervals(_)) {
            // The final name is still an unregistered, exclusively leased
            // derivative. Never relax verification or alter the sealed PCM.
            // Move its pinned inode back to the journal-owned staging name
            // before clearing the proof. Either side of this checkpoint is
            // resumable after a crash, without adopting an unknown file.
            partial::check_cancel(&cancelled)?;
            prefix.verify_unchanged(&cancelled)?;
            stamp.require(&file)?;
            stamp.require(&directory.required(&final_name, false)?)?;
            receipt_stamp.require(&directory.required(&receipt_name, false)?)?;
            storage.require_data_writable()?;
            directory.rename(&final_name, &receipt.staging_name, true)?;
            receipt.audio = None;
            directory.json(&receipt_name, &receipt, Some(&receipt_stamp))?;
            mon_core::observation::report_error(
                "recording",
                &format!("FLACの区間を原音声から再生成します: {error}"),
            );
            #[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
            crash_point("repair-reserved");
            return convert_inner(
                storage,
                directory,
                prefix,
                group,
                input_hash,
                id,
                requested_cancel,
                false,
            );
        }
        return Err(error.to_string());
    }
    stamp.require(&file)?;
    stamp.require(&directory.required(&final_name, false)?)?;
    receipt_stamp.require(&directory.required(&receipt_name, false)?)?;
    // Also re-sync an already published object after restart; existence alone
    // is not proof that its previous directory sync completed.
    crate::native_fs::sync_handle(&file).map_err(|e| e.to_string())?;
    crate::native_fs::sync_handle(&directory.file).map_err(|e| e.to_string())?;
    #[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
    crash_point("published");
    let relative = directory
        .path
        .strip_prefix(&storage.root)
        .map_err(|e| e.to_string())?
        .join(&final_name);
    Ok(Chunk {
        id,
        file: CapturedFile {
            relative,
            size_bytes: i64::try_from(audio.size).map_err(|_| "FLAC容量が範囲外です")?,
            hash: audio.sha256.clone(),
        },
        audio,
        maps: group.clock_segments.clone(),
        stamp,
        receipt: receipt_stamp,
    })
}
/// JSON is not authentication that arbitrary valid FLAC came from this input.
/// Reconcile all decoded samples with pinned raw PCM and its defined 24-bit
/// quantization, including when resuming a previously published checkpoint.
// 試験用（test・test-support）でだけ使う。製品の構成では使われない。
#[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
fn verify_derived_audio(
    storage: &Storage,
    file: &File,
    proof: &AudioProof,
    prefix: &Prefix,
    group: &FlacGroup,
    requested_cancel: &impl Fn() -> bool,
) -> Result<(), crate::audio::flac::VerificationError> {
    let cancelled = || requested_cancel() || storage.data_write_blocked();
    if proof.frames != group.frames {
        return Err("最終FLACのフレーム数が一致しません".into());
    }
    let mut source = prefix.source_group(group, &cancelled)?;
    mon_core::observation::stage("verifying_audio", Some(proof.size), "bytes");
    crate::audio::flac::verify_source_classified(
        &mut file.try_clone().map_err(|e| e.to_string())?,
        proof.size,
        &proof.sha256,
        &mut source,
        0,
        group.frames,
        &cancelled,
    )
}

// Windows では abort の後の panic に到達しない。
#[cfg_attr(windows, allow(unreachable_code))]
#[cfg(any(test, all(feature = "test-support", target_os = "macos")))]
pub(super) fn crash_point(phase: &str) {
    if std::env::var("MON_FINAL_FLAC_CRASH_PHASE").as_deref() == Ok(phase)
        && std::env::var("MON_FINAL_FLAC_CRASH_CHILD").as_deref() == Ok("synthetic-only")
    {
        #[cfg(unix)]
        unsafe {
            libc::kill(libc::getpid(), libc::SIGKILL);
        }
        #[cfg(windows)]
        std::process::abort();
        panic!("synthetic crash injection did not terminate its owned child");
    }
}

#[cfg(all(feature = "test-support", any(target_os = "macos", windows)))]
#[path = "flac/test_support.rs"]
pub(in crate::storage) mod test_support;
