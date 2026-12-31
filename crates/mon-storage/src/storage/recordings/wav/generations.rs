use super::*;
use crate::storage::recording_generations::{End, Ledger, SOURCES};
use mon_core::capture::wav::{WavOmission, WavPrefix, WavReceipt};

const BLOCK_FRAMES: u64 = 64_000;
const FRAME_NS: u64 = 62_500;
pub(in crate::storage) const ASSEMBLED_PREFIX: &str = "capture-assembled-";

struct Source {
    directory: Directory,
    audio: recovery::Verified,
    start: Option<u64>,
    skip: u64,
    gap: u64,
}

pub(super) struct Selection {
    pub(super) relative: std::path::PathBuf,
    /// 世代が1つのときは、結合せずに使う音声の照合結果。もう一度読まない。
    pub(super) verified: Option<recovery::Verified>,
    pub(super) retired: Vec<crate::storage::audio_publication::cleanup::RetiredAudio>,
    /// 停止の指示なしに終わった世代や、確認できない区間がある。音声が欠けている可能性がある。
    pub(super) incomplete: bool,
    _leases: Vec<File>,
}

pub(super) fn assemble(
    storage: &Storage,
    owner: &str,
    meeting: &str,
    base: &Directory,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Selection>, String> {
    let Some(ledger) = Ledger::read(base, owner)? else {
        return Ok(None);
    };
    let sources = Directory::open(&base.path.join(SOURCES))?;
    let mut leases = Vec::new();
    let mut verified = Vec::new();
    let mut previous_end = None;
    let mut frame_count = 0_u64;
    let mut diagnostics = Vec::new();
    let mut clock = None;
    let generation_count = ledger.generations.len();
    // 利用者が停止する前に補助プロセスが終わると、次の世代が始まるまでの音声はない。
    let mut incomplete = ledger
        .generations
        .iter()
        .any(|generation| matches!(generation.ended, Some(End::Exited | End::LaunchFailed)));
    for generation in ledger.generations {
        if cancelled() {
            return Err("録音の確定を中断しました".into());
        }
        let path = sources.path.join(generation.leaf());
        if !path.try_exists().map_err(|error| error.to_string())? {
            continue;
        }
        let lease = sources.required(&generation.lease_leaf(), true)?;
        let wait_started = std::time::Instant::now();
        while lease.try_lock().is_err() {
            if cancelled() || wait_started.elapsed() >= std::time::Duration::from_secs(4) {
                return Err("録音世代の書込みが終了していません".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        leases.push(lease);
        let directory = Directory::open(&path)?;
        // 世代が1つならこの音声をそのまま登録するため、同じ読取りで全体のハッシュも作る。
        let audio = match recovery::inspect_for_assembly(
            storage,
            &directory,
            owner,
            generation_count == 1,
            cancelled,
        ) {
            Ok(audio) => audio,
            Err(error) if !cancelled() => {
                incomplete = true;
                diagnostics
                    .push(serde_json::json!({"generation":generation.number,"failure":error}));
                continue;
            }
            Err(error) => return Err(error),
        };
        incomplete |= audio.truncated;
        let manifest =
            recovery::document(&directory, "manifest.json")?.and_then(|(value, _, _)| value);
        if generation_count == 1 {
            return Ok(Some(Selection {
                relative: Path::new(SOURCES).join(generation.leaf()),
                verified: Some(audio),
                retired: Vec::new(),
                incomplete,
                _leases: leases,
            }));
        }
        let start = audio.tip.audio_point(false).filter(|origin| {
            audio
                .tip
                .audio_point(true)
                .is_some_and(|end| generation.validate_origin(*origin, end))
                && manifest
                    .as_ref()
                    .is_none_or(|doc| doc["timingEstimated"] != true)
        });
        if verified.is_empty() {
            clock = manifest
                .as_ref()
                .filter(|_| start.is_some())
                .map(|doc| doc["captureClock"].clone());
        }
        let before = frame_count;
        let (gap, skip) = match (previous_end, start) {
            (Some(end), Some(start)) if start >= end => ((start - end) / FRAME_NS, 0),
            (Some(end), Some(start)) => (0, (end - start).div_ceil(FRAME_NS).min(audio.tip.frames)),
            _ => (0, 0),
        };
        if let Some(end) =
            start.and_then(|time| time.checked_add(audio.tip.frames.checked_mul(FRAME_NS)?))
        {
            previous_end = Some(previous_end.map_or(end, |previous| previous.max(end)));
        } else {
            previous_end = None;
        }
        frame_count = frame_count
            .checked_add(gap)
            .and_then(|count| count.checked_add(audio.tip.frames - skip))
            .filter(|count| {
                *count <= BLOCK_FRAMES * u64::from(mon_core::capture::wav::MAX_CHECKPOINTS)
            })
            .ok_or("録音世代の結合が WAV の範囲を超えています")?;
        diagnostics.push(serde_json::json!({
            "generation":generation.number,"end":generation.ended,"sourceFrames":audio.tip.frames,
            "checkpoint":audio.tip.last_entry_sha256,"pcmSHA256":audio.pcm_hash,
            "outputStart":before+gap,"gapFrames":gap,"overlapFrames":skip,"truncated":audio.truncated,
        }));
        verified.push(Source {
            directory,
            audio,
            start,
            skip,
            gap,
        });
    }
    if frame_count == 0 {
        return Err(NO_CAPTURED_AUDIO.into());
    }
    let evidence = serde_json::json!({"schemaVersion":1,"ownerId":owner,
        "frames":frame_count,"generations":diagnostics});
    let mut retired = Vec::new();
    for source in &verified {
        let file = source.directory.required("recording.wav", false)?;
        source.audio.stamp.require(&file)?;
        if source.skip == 0
            && !source.audio.truncated
            && source.audio.diagnostics_known
            && file.metadata().map_err(|error| error.to_string())?.len()
                == 80 + 2 * source.audio.tip.frames
        {
            let path = source.directory.path.join("recording.wav");
            let relative = path
                .strip_prefix(&storage.root)
                .map_err(|error| error.to_string())?
                .to_str()
                .ok_or("録音世代の保存先が不正です")?
                .replace('\\', "/");
            let snapshot = crate::storage::audio_publication::cleanup::snapshot(
                storage, meeting, &relative, cancelled,
            );
            let Ok((file, _)) = snapshot else {
                continue;
            };
            source
                .audio
                .stamp
                .require(&source.directory.required("recording.wav", false)?)?;
            retired.push(file);
        }
    }
    // Older evidence hashes include an extra field, so their output and staging
    // paths are bypassed. The source WAVs are retired only after publication.
    let key = mon_core::hash::sha256_hex(
        serde_json::to_vec(&evidence).map_err(|error| error.to_string())?,
    );
    let leaf = format!("{ASSEMBLED_PREFIX}{key}");
    if base
        .path
        .join(&leaf)
        .try_exists()
        .map_err(|error| error.to_string())?
    {
        let existing = Directory::open(&base.path.join(&leaf))?;
        if recovery::document(&existing, "generation-evidence.json")?
            .and_then(|(value, _, _)| value)
            .as_ref()
            != Some(&evidence)
        {
            return Err("録音世代の結合証跡が一致しません".into());
        }
        let saved = recovery::inspect_for_assembly(storage, &existing, owner, false, cancelled)?;
        mon_core::observation::stage("verifying_audio", Some(frame_count), "frames");
        if saved.tip.frames != frame_count
            || saved.pcm_hash != expected_pcm_hash(&verified, cancelled)?
        {
            return Err("録音世代の結合済み PCM が一致しません".into());
        }
        return Ok(Some(Selection {
            relative: leaf.into(),
            verified: None,
            retired,
            incomplete,
            _leases: leases,
        }));
    }
    let pending_leaf = format!(".capture-assembly-{key}.part");
    if base
        .path
        .join(&pending_leaf)
        .try_exists()
        .map_err(|error| error.to_string())?
    {
        remove_unpublished(base, &pending_leaf, owner, &key)?;
    }
    let staged = base.create_child(&pending_leaf)?;
    staged.json(
        "assembly-intent.json",
        &serde_json::json!({"schemaVersion":1,"ownerId":owner,"key":key}),
        None,
    )?;
    let origin = verified[0]
        .start
        .and_then(|value| i64::try_from(value).ok())
        .unwrap_or(0);
    let mut output = Assembly::new(&staged, owner, origin, frame_count)?;
    mon_core::observation::stage("assembling_recording", Some(frame_count), "frames");
    let result = (|| {
        for source in &verified {
            output.add_gap(source.gap, cancelled)?;
            output.copy(source, cancelled)?;
        }
        output.flush()?;
        let meta = crate::native_fs::metadata(&output.file).map_err(|error| error.to_string())?;
        let birth = meta
            .created()
            .map_err(|error| error.to_string())?
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos();
        let reservation = serde_json::json!({"schemaVersion":1,"ownerId":owner,
            "fileName":"recording.wav","device":meta.dev(),"inode":meta.ino(),
            "birthNanoseconds":i64::try_from(birth).map_err(|error| error.to_string())?});
        crate::native_fs::sync_handle(&output.file).map_err(|error| error.to_string())?;
        staged.json("single-wav-owner.json", &reservation, None)?;
        let tip: serde_json::Value = serde_json::from_slice(&output.prefix.tip(owner, false)?)
            .map_err(|error| error.to_string())?;
        staged.json("single-wav.json", &tip, None)?;
        staged.json_with_limit(
            "generation-evidence.json",
            &evidence,
            None,
            crate::capture_manifest::MAX_BYTES,
        )?;
        staged.capture_json("manifest.json", &serde_json::json!({
            "schemaVersion":5,"recordingOwnerId":owner,"state":"interrupted","audioFormat":"wav",
            "inputDiagnosticsState":"unconfirmed","captureClock":clock,"singleWav":tip
        }), None)?;
        Ok::<_, String>(())
    })();
    drop(output);
    result?;
    drop(staged);
    base.rename(&pending_leaf, &leaf, true)?;
    Ok(Some(Selection {
        relative: leaf.into(),
        verified: None,
        retired,
        incomplete,
        _leases: leases,
    }))
}

fn expected_pcm_hash(sources: &[Source], cancelled: &impl Fn() -> bool) -> Result<String, String> {
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 65_536];
    for source in sources {
        buffer.fill(0);
        let mut gap = source.gap * 2;
        while gap > 0 {
            if cancelled() {
                return Err("録音の確定を中断しました".into());
            }
            let bytes = gap.min(buffer.len() as u64) as usize;
            digest.update(&buffer[..bytes]);
            gap -= bytes as u64;
            mon_core::observation::advance((bytes / 2) as u64);
        }
        let mut offset = source.skip * 2;
        let end = source.audio.tip.frames * 2;
        while offset < end {
            if cancelled() {
                return Err("録音の確定を中断しました".into());
            }
            let bytes = (end - offset).min(buffer.len() as u64) as usize;
            crate::native_fs::read_exact_at(&source.audio.file, &mut buffer[..bytes], 80 + offset)
                .map_err(|error| error.to_string())?;
            digest.update(&buffer[..bytes]);
            offset += bytes as u64;
            mon_core::observation::advance((bytes / 2) as u64);
        }
        source
            .audio
            .stamp
            .require(&source.directory.required("recording.wav", false)?)?;
    }
    Ok(mon_core::hash::sha256_output_hex(digest.finalize()))
}

fn remove_unpublished(base: &Directory, leaf: &str, owner: &str, key: &str) -> Result<(), String> {
    let pending = Directory::open(&base.path.join(leaf))?;
    let expected = serde_json::json!({"schemaVersion":1,"ownerId":owner,"key":key});
    let intent =
        recovery::document(&pending, "assembly-intent.json")?.and_then(|(value, _, _)| value);
    let mut files = std::fs::read_dir(&pending.path)
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    files.sort_by_key(|entry| entry.file_name() == "assembly-intent.json");
    if !files.is_empty() && intent.as_ref() != Some(&expected) {
        return Err("録音の結合途中ファイルの所有を確認できません".into());
    }
    for entry in files {
        let name = entry.file_name();
        let name = name.to_str().ok_or("結合途中ファイルの名前が不正です")?;
        let owned_leaf = matches!(
            name,
            "assembly-intent.json"
                | "recording.wav"
                | "manifest.json"
                | "single-wav.json"
                | "single-wav-owner.json"
                | "generation-evidence.json"
        ) || name
            .strip_prefix("wav-")
            .and_then(|name| name.strip_suffix(".json"))
            .is_some_and(|sequence| {
                sequence.len() == 8 && sequence.bytes().all(|byte| byte.is_ascii_digit())
            })
            || name
                .strip_prefix('.')
                .and_then(|name| name.strip_suffix(".json.part"))
                .is_some_and(|id| {
                    Uuid::parse_str(id).is_ok_and(|id_value| id_value.to_string() == id)
                });
        if !owned_leaf {
            return Err("所有を確認できない録音結合ファイルがあります".into());
        }
        let identity = Identity::file(&pending.required(name, false)?)?;
        pending.remove_owned(name, &identity)?;
    }
    let identity = pending.identity.clone();
    drop(pending);
    if !base.remove_empty_child(leaf, &identity)? {
        return Err("録音の結合途中ディレクトリを整理できません".into());
    }
    Ok(())
}

struct Assembly<'a> {
    directory: &'a Directory,
    file: File,
    prefix: WavPrefix,
    owner: &'a str,
    origin: i64,
    pcm: Vec<u8>,
    missing: Vec<[u64; 2]>,
}

impl<'a> Assembly<'a> {
    fn new(
        directory: &'a Directory,
        owner: &'a str,
        origin: i64,
        frames: u64,
    ) -> Result<Self, String> {
        let mut file = directory.create("recording.wav")?;
        file.write_all(&mon_core::capture::wav::header(frames)?)
            .map_err(|error| error.to_string())?;
        Ok(Self {
            directory,
            file,
            prefix: WavPrefix::default(),
            owner,
            origin,
            pcm: Vec::with_capacity(BLOCK_FRAMES as usize * 2),
            missing: Vec::new(),
        })
    }

    fn add_gap(&mut self, mut frames: u64, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        while frames > 0 {
            if cancelled() {
                return Err("録音の確定を中断しました".into());
            }
            let filled = self.pcm.len() as u64 / 2;
            let count = frames.min(BLOCK_FRAMES - filled);
            let start = self.prefix.frames + filled;
            self.note_missing(start, start + count);
            self.pcm.resize(((filled + count) * 2) as usize, 0);
            frames -= count;
            if filled + count == BLOCK_FRAMES {
                self.flush()?;
            }
        }
        Ok(())
    }

    fn note_missing(&mut self, start: u64, end: u64) {
        if let Some(last) = self.missing.last_mut().filter(|last| last[1] == start) {
            last[1] = end;
        } else {
            self.missing.push([start, end]);
        }
    }

    fn copy(&mut self, source: &Source, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        let mut at = 0;
        let mut next_gap = 0;
        let mut omissions = source.audio.omissions.iter().peekable();
        let mut hash = Sha256::new();
        let mut buffer = [0; 16_384];
        loop {
            if cancelled() {
                return Err("録音の確定を中断しました".into());
            }
            while let Some(omission) = omissions.next_if(|gap| gap.frame == at) {
                let frame = self.prefix.frames + self.pcm.len() as u64 / 2;
                self.flush_with_omission(Some(WavOmission { frame, ..*omission }))?;
            }
            if at == source.audio.tip.frames {
                break;
            }
            let filled = self.pcm.len() as u64 / 2;
            let through = omissions
                .peek()
                .map_or(source.audio.tip.frames, |gap| gap.frame);
            let count = (through - at)
                .min(BLOCK_FRAMES - filled)
                .min(buffer.len() as u64 / 2);
            let len = (count * 2) as usize;
            crate::native_fs::read_exact_at(&source.audio.file, &mut buffer[..len], 80 + 2 * at)
                .map_err(|error| error.to_string())?;
            hash.update(&buffer[..len]);
            let end = at + count;
            let first = at.max(source.skip);
            if first < end {
                let base = self.prefix.frames + filled;
                self.pcm
                    .extend_from_slice(&buffer[((first - at) * 2) as usize..len]);
                let missing = &source.audio.missing;
                while let Some([start, stop]) = missing.get(next_gap).copied() {
                    if start >= end {
                        break;
                    }
                    let from = start.max(first);
                    let to = stop.min(end);
                    if from < to {
                        self.note_missing(base + from - first, base + to - first);
                    }
                    if stop > end {
                        break;
                    }
                    next_gap += 1;
                }
            }
            at = end;
            if self.pcm.len() as u64 == BLOCK_FRAMES * 2 {
                self.flush()?;
            }
        }
        source
            .audio
            .stamp
            .require(&source.directory.required("recording.wav", false)?)?;
        if mon_core::hash::sha256_output_hex(hash.finalize()) != source.audio.pcm_hash {
            return Err("結合中に録音世代の PCM が変更されました".into());
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), String> {
        self.flush_with_omission(None)
    }

    fn flush_with_omission(&mut self, omission: Option<WavOmission>) -> Result<(), String> {
        if self.pcm.is_empty() && omission.is_none() {
            return Ok(());
        }
        let receipt = WavReceipt {
            schema_version: 1,
            owner_id: self.owner.into(),
            sequence: self.prefix.checkpoints + 1,
            frame_start: self.prefix.frames,
            frames: self.pcm.len() as u64 / 2,
            capture_origin_nanoseconds: self.origin,
            pcm_sha256: mon_core::hash::sha256_hex(&self.pcm),
            previous_entry_sha256: self.prefix.hash(),
            missing_ranges: std::mem::take(&mut self.missing),
            coverage_frames: [0, 0],
            omitted_capture: omission,
        };
        let bytes = serde_json::to_vec(&receipt).map_err(|error| error.to_string())?;
        let prepared = self.prefix.prepare(&bytes)?;
        self.file
            .write_all(&self.pcm)
            .map_err(|error| error.to_string())?;
        self.directory
            .json(&format!("wav-{:08}.json", receipt.sequence), &receipt, None)?;
        self.prefix = prepared.next;
        mon_core::observation::advance(receipt.frames);
        self.pcm.clear();
        Ok(())
    }
}

/// 合成録音用に、実際の確定記録と同じ形式で停止済みの世代を書く。
#[cfg(any(test, feature = "test-support"))]
pub(super) fn write_capture(
    path: &Path,
    owner: &str,
    origin: i64,
    blocks: u32,
    frames: u64,
) -> serde_json::Value {
    let directory = Directory::open(path).unwrap();
    let mut assembly =
        Assembly::new(&directory, owner, origin, u64::from(blocks) * frames).unwrap();
    for block in 0..blocks {
        let sample = 1000_i16.wrapping_add(block as i16);
        assembly
            .pcm
            .extend_from_slice(&sample.to_le_bytes().repeat(frames as usize));
        assembly.flush().unwrap();
    }
    let metadata = crate::native_fs::metadata(&assembly.file).unwrap();
    let birth = metadata
        .created()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64;
    directory
        .json(
            "single-wav-owner.json",
            &serde_json::json!({
                "schemaVersion":1,"ownerId":owner,"fileName":"recording.wav",
                "device":metadata.dev(),"inode":metadata.ino(),"birthNanoseconds":birth,
            }),
            None,
        )
        .unwrap();
    let tip: serde_json::Value =
        serde_json::from_slice(&assembly.prefix.tip(owner, true).unwrap()).unwrap();
    directory.json("single-wav.json", &tip, None).unwrap();
    assembly.file.sync_all().unwrap();
    tip
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::recording_generations as generations;

    #[test]
    fn live_generation_blocks_recovery_backup_move_and_deletion() {
        let (_root, storage, session, path) = super::super::tests::fixture(true);
        let generation = generations::allocate(&path, &session.id).unwrap();
        let parent = Directory::open(generation.parent().unwrap()).unwrap();
        let active = parent.required("generation-00000001.lease", true).unwrap();
        active.try_lock().unwrap();
        let base = Directory::open(&path).unwrap();
        let error = assemble(&storage, &session.id, &session.meeting_id, &base, &|| false)
            .err()
            .unwrap();
        assert_eq!(error, "録音世代の書込みが終了していません");
        assert!(storage.prepare_backup_snapshot(&|| false).is_err());
        assert!(storage.prepare_relocation_snapshot(&|| false).is_err());
        let _owner = storage
            .begin_meeting_work(&session.meeting_id, "recording", None)
            .unwrap();
        assert!(storage
            .reserve_meeting_deletion(&session.meeting_id)
            .is_err());
    }

    fn write_generation(
        path: &Path,
        owner: &str,
        origin: i64,
        sample: i16,
        omission: Option<WavOmission>,
    ) {
        let directory = Directory::open(path).unwrap();
        let mut assembly = Assembly::new(&directory, owner, origin, 16).unwrap();
        assembly
            .pcm
            .extend_from_slice(&sample.to_le_bytes().repeat(16));
        assembly.flush().unwrap();
        if let Some(omission) = omission {
            assembly.flush_with_omission(Some(omission)).unwrap();
        }
        let metadata = crate::native_fs::metadata(&assembly.file).unwrap();
        let birth = metadata
            .created()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        directory
            .json(
                "single-wav-owner.json",
                &serde_json::json!({
                    "schemaVersion":1,"ownerId":owner,"fileName":"recording.wav",
                    "device":metadata.dev(),"inode":metadata.ino(),"birthNanoseconds":birth,
                }),
                None,
            )
            .unwrap();
        let tip = serde_json::from_slice::<serde_json::Value>(
            &assembly.prefix.tip(owner, false).unwrap(),
        )
        .unwrap();
        directory.json("single-wav.json", &tip, None).unwrap();
        assembly.file.sync_all().unwrap();
    }

    #[test]
    fn application_interruption_reassembles_verified_generations_once() {
        let (_root, storage, session, path) = super::super::tests::fixture(true);
        let first = generations::allocate(&path, &session.id).unwrap();
        generations::finish(&path, &session.id, false, true).unwrap();
        let second = generations::allocate(&path, &session.id).unwrap();
        let base = Directory::open(&path).unwrap();
        let ledger = Ledger::read(&base, &session.id).unwrap().unwrap();
        let origin = ledger.generations[1].started_ns.unwrap_or(1_000_000_000);
        write_generation(&first, &session.id, origin as i64, 1200, None);
        write_generation(
            &second,
            &session.id,
            (origin + 2_000_000) as i64,
            3200,
            None,
        );
        let result = assemble(&storage, &session.id, &session.meeting_id, &base, &|| false)
            .unwrap()
            .unwrap();
        let leaf = result.relative.clone();
        drop(result);
        let dir = Directory::open(&path.join(&leaf)).unwrap();
        let audio = recovery::inspect(&storage, &dir, &session.id, false, &|| false).unwrap();
        let expected_frames = if cfg!(any(target_os = "macos", windows)) {
            48
        } else {
            32
        };
        assert_eq!(audio.tip.frames, expected_frames);
        let mut expected = 1200_i16.to_le_bytes().repeat(16);
        if expected_frames == 48 {
            assert_eq!(audio.missing, [[16, 32]]);
            expected.extend_from_slice(&[0; 32]);
        }
        expected.extend_from_slice(&3200_i16.to_le_bytes().repeat(16));
        assert_eq!(audio.pcm_hash, mon_core::hash::sha256_hex(&expected));
        let again = assemble(&storage, &session.id, &session.meeting_id, &base, &|| false)
            .unwrap()
            .unwrap();
        assert_eq!(again.relative, leaf);
        assert!(first.join("recording.wav").exists());
        assert!(second.join("recording.wav").exists());
        drop(again);
        drop(audio);
        drop(dir);

        // Simulate an older app that finished assembly but stopped before the
        // database publication. Both original WAVs are still present.
        let evidence_path = path.join(&leaf).join("generation-evidence.json");
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&evidence_path).unwrap()).unwrap();
        legacy["unknownGapFrames"] = serde_json::json!(if expected_frames == 48 {
            vec![]
        } else {
            vec![16]
        });
        let legacy_bytes = serde_json::to_vec(&legacy).unwrap();
        let legacy_key = mon_core::hash::sha256_hex(&legacy_bytes);
        assert_ne!(leaf, Path::new(&format!("{ASSEMBLED_PREFIX}{legacy_key}")));
        std::fs::write(&evidence_path, legacy_bytes).unwrap();
        let legacy_leaf = format!("{ASSEMBLED_PREFIX}{legacy_key}");
        base.rename(leaf.to_str().unwrap(), &legacy_leaf, true)
            .unwrap();
        let pending_leaf = format!(".capture-assembly-{legacy_key}.part");
        let pending = base.create_child(&pending_leaf).unwrap();
        pending
            .json(
                "assembly-intent.json",
                &serde_json::json!({"schemaVersion":1,"ownerId":session.id,"key":legacy_key}),
                None,
            )
            .unwrap();
        drop(pending);

        let resumed = assemble(&storage, &session.id, &session.meeting_id, &base, &|| false)
            .unwrap()
            .unwrap();
        assert_eq!(resumed.relative, leaf);
        let dir = Directory::open(&path.join(&resumed.relative)).unwrap();
        let audio = recovery::inspect(&storage, &dir, &session.id, false, &|| false).unwrap();
        assert_eq!(audio.pcm_hash, mon_core::hash::sha256_hex(expected));
        assert!(first.join("recording.wav").exists());
        assert!(second.join("recording.wav").exists());
    }

    #[test]
    fn recovery_keeps_omissions_without_reinserting_silence_between_generations() {
        let (_root, storage, session, path) = super::super::tests::fixture(true);
        let first = generations::allocate(&path, &session.id).unwrap();
        generations::finish(&path, &session.id, false, true).unwrap();
        let second = generations::allocate(&path, &session.id).unwrap();
        let base = Directory::open(&path).unwrap();
        let ledger = Ledger::read(&base, &session.id).unwrap().unwrap();
        let origin = ledger.generations[1].started_ns.unwrap_or(1_000_000_000) as i64;
        let omission = WavOmission {
            frame: 16,
            start_nanoseconds: origin + 1_000_000,
            end_nanoseconds: origin + 368_935_000_000_000,
        };
        write_generation(&first, &session.id, origin, 1200, Some(omission));
        write_generation(&second, &session.id, origin + 2_000_000, 3200, None);
        let tip = Cursor::default()
            .read(&first, &session.id, &|| false)
            .unwrap()
            .unwrap();
        assert!(tip.audio_point(true).is_none());
        let selection = assemble(&storage, &session.id, &session.meeting_id, &base, &|| false)
            .unwrap()
            .unwrap();
        let dir = Directory::open(&path.join(&selection.relative)).unwrap();
        let audio = recovery::inspect(&storage, &dir, &session.id, false, &|| false).unwrap();
        assert_eq!(audio.tip.frames, 32);
        assert!(audio.tip.audio_point(false).is_none());
        assert_eq!(audio.omissions, [omission]);
        assert!(audio.missing.is_empty());
        let expected = [
            1200_i16.to_le_bytes().repeat(16),
            3200_i16.to_le_bytes().repeat(16),
        ]
        .concat();
        assert_eq!(audio.pcm_hash, mon_core::hash::sha256_hex(expected));
    }

    /// 補助プロセスが起動し直した録音は、停止後の保存で欠落の可能性を知らせる。
    #[test]
    fn a_restarted_or_exited_helper_leaves_a_partial_save_warning() {
        #[derive(Clone, Copy, Debug)]
        enum Later {
            Audio,
            Empty,
            Corrupt,
            LaunchFailed,
            NotRestarted,
            None,
        }
        for later in [
            Later::Audio,
            Later::Empty,
            Later::Corrupt,
            Later::LaunchFailed,
            Later::NotRestarted,
            Later::None,
        ] {
            let (_root, storage, session, path) = super::super::tests::fixture(true);
            let first = generations::allocate(&path, &session.id).unwrap();
            let base = Directory::open(&path).unwrap();
            let ledger = Ledger::read(&base, &session.id).unwrap().unwrap();
            let origin = ledger.generations[0].started_ns.unwrap_or(1_000_000_000) as i64;
            write_generation(&first, &session.id, origin, 1200, None);
            let stopped = matches!(later, Later::None);
            generations::finish(&path, &session.id, stopped, true).unwrap();
            if !matches!(later, Later::NotRestarted | Later::None) {
                let second = generations::allocate(&path, &session.id).unwrap();
                if matches!(later, Later::Audio | Later::Corrupt) {
                    write_generation(&second, &session.id, origin + 2_000_000, 3200, None);
                }
                if matches!(later, Later::Corrupt) {
                    let file = second.join("recording.wav");
                    let mut bytes = std::fs::read(&file).unwrap();
                    bytes[80] ^= 0xff;
                    std::fs::write(&file, bytes).unwrap();
                }
                let launched = !matches!(later, Later::LaunchFailed);
                generations::finish(&path, &session.id, launched, launched).unwrap();
            }
            storage
                .finalize_available_recording(&session.id, &|| false)
                .unwrap();
            let warning = storage.recording_save_warning(&session.id).unwrap();
            assert_eq!(warning.is_some(), !stopped, "{later:?}: {warning:?}");
        }
    }
}
