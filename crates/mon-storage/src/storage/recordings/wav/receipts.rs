//! Checkpoint receipts (`wav-*.json`) are evidence for recovering audio that is
//! not registered yet. A fully saved recording gives up the receipts of the
//! registered WAV and of the generation WAVs retired into it. Partial rescues,
//! unconfirmed diagnostics and retained sources keep theirs.
use super::*;
use crate::storage::app_settings;
use crate::storage::audio_publication::cleanup::RetiredAudio;
use crate::storage::meeting_access::RECEIPT_HOUSEKEEPING;
use crate::storage::publication_files::Identity as FileIdentity;
use crate::storage::recording_generations as generation_files;
use std::collections::BTreeSet;

#[cfg(any(test, feature = "test-support"))]
#[path = "receipts_test_support.rs"]
pub mod test_support;
#[cfg(test)]
#[path = "receipts_tests.rs"]
mod tests;

const AUDIO: &str = mon_core::capture::wav::AUDIO_NAME;

/// 確定記録の整理が済んだ会議を記録する設定。
const RETIRED_KEY: &str = "wav_receipt_maintenance";
const RETIRED_MAX_BYTES: i64 = 1_048_576;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Retired {
    schema_version: u32,
    meetings: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReceiptRetirement {
    pub removed: u64,
    /// 他の作業や停止要求のために残した。次の機会に続ける。
    pub deferred: bool,
}

/// The end of a receipt chain, as saved with the registration or by a producer.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Anchor {
    schema_version: u32,
    owner_id: String,
    file_name: String,
    checkpoints: u32,
    #[serde(rename = "lastEntrySHA256")]
    last_entry_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Link {
    schema_version: u32,
    owner_id: String,
    sequence: u32,
    #[serde(rename = "previousEntrySHA256")]
    previous_entry_sha256: Option<String>,
}

struct Saved {
    session: String,
    /// 保存先の中の、正本 WAV のフォルダー。
    canonical: PathBuf,
    tip: Anchor,
    /// 正本へ取り込んで整理した世代 WAV のフォルダー。
    retired: Vec<PathBuf>,
}

fn generation_leaf(name: &str) -> bool {
    name.strip_prefix("generation-")
        .is_some_and(|number| number.len() == 8 && number.bytes().all(|b| b.is_ascii_digit()))
}

/// Exact producer layouts below one recording; anything else is left alone.
fn registered_layout(parts: &[&str]) -> bool {
    match parts {
        [AUDIO] => true,
        [generation_files::SOURCES, generation, AUDIO] => generation_leaf(generation),
        [assembled, AUDIO] => assembled
            .strip_prefix(generations::ASSEMBLED_PREFIX)
            .is_some_and(mon_core::capture::wav::valid_hash),
        _ => false,
    }
}

fn saved_recording(
    storage: &Storage,
    db: &Connection,
    meeting: &str,
) -> Result<Option<Saved>, String> {
    if crate::storage::salvage_schema::meeting(db, meeting)?.is_some() {
        return Ok(None);
    }
    let row: Option<(String, String, String, String)> = db
        .query_row(
            "SELECT r.id,a.source_json,a.cleanup_json,f.relative_path FROM meeting_audio_commits a
             JOIN meetings m ON m.id=a.meeting_id
             JOIN recording_sessions r ON r.meeting_id=a.meeting_id AND r.audio_manifest_hash=a.manifest_hash
             JOIN audio_chunks c ON c.meeting_id=a.meeting_id AND c.track_id=a.track_id AND c.sequence=0
             JOIN file_assets f ON f.id=c.file_asset_id AND f.meeting_id=a.meeting_id
             WHERE a.meeting_id=?1 AND a.phase='cleaned' AND m.source_type='recording'
             AND NOT EXISTS(SELECT 1 FROM restore_provenance p WHERE p.meeting_id=m.id AND p.domain='meetings' AND p.entity_key=m.id)",
            [meeting],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let Some((session, source, cleanup, audio)) = row else {
        return Ok(None);
    };
    let source: serde_json::Value =
        serde_json::from_str(&source).map_err(|error| error.to_string())?;
    // Older and rescued registrations do not state both facts; keep theirs.
    if source["wavRecovery"]["partial"] != serde_json::Value::Bool(false)
        || source["wavRecovery"]["diagnosticsKnown"] != serde_json::Value::Bool(true)
        || !crate::input_levels::valid_owner(&session)
    {
        return Ok(None);
    }
    let Ok(tip) = serde_json::from_value::<Anchor>(source["singleWav"].clone()) else {
        return Ok(None);
    };
    let prefix = format!("meetings/{meeting}/audio/{session}/");
    let layout = |relative: &str| -> Option<Vec<String>> {
        let rest = relative.strip_prefix(&prefix)?;
        let parts: Vec<_> = rest.split('/').collect();
        registered_layout(&parts).then(|| parts.into_iter().map(str::to_owned).collect())
    };
    let directory = |parts: &[String]| {
        parts[..parts.len() - 1]
            .iter()
            .fold(PathBuf::from(prefix.trim_end_matches('/')), |path, part| {
                path.join(part)
            })
    };
    let Some(canonical) = layout(&audio.replace('\\', "/")).map(|parts| directory(&parts)) else {
        return Ok(None);
    };
    let cleanup: Vec<RetiredAudio> =
        serde_json::from_str(&cleanup).map_err(|error| error.to_string())?;
    let mut retired = Vec::new();
    for file in cleanup {
        let Some(parts) = layout(&file.relative) else {
            continue;
        };
        if parts[0] != generation_files::SOURCES || directory(&parts) == canonical {
            continue;
        }
        match std::fs::symlink_metadata(storage.root.join(&file.relative)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                retired.push(directory(&parts));
            }
            Err(error) => return Err(error.to_string()),
            Ok(_) => {}
        }
    }
    Ok(Some(Saved {
        session,
        canonical,
        tip,
        retired,
    }))
}

/// Newest first: the tip authenticates the last receipt, and every receipt
/// authenticates the one before it. A matching name alone proves nothing.
/// `None` means the caller asked to stop.
pub(super) fn proven_receipts(
    directory: &Directory,
    owner: &str,
    tip: &Anchor,
    stop: &impl Fn() -> bool,
) -> Result<Option<Vec<(String, FileIdentity)>>, String> {
    if tip.schema_version != 1
        || tip.owner_id != owner
        || tip.file_name != AUDIO
        || tip.checkpoints > mon_core::capture::wav::MAX_CHECKPOINTS
    {
        return Err("録音の確定位置が整理対象の録音と一致しません".into());
    }
    let mut expected = tip.last_entry_sha256.clone();
    let mut proven = Vec::new();
    let entries = directory.entries()?;
    for sequence in (1..=tip.checkpoints).rev() {
        if stop() {
            return Ok(None);
        }
        let name = format!("wav-{sequence:08}.json");
        // Removal runs oldest first, so everything below a gap is already gone.
        let Some((file, identity)) = entries.trusted(&name)? else {
            break;
        };
        let mut bytes = Vec::new();
        file.take(mon_core::capture::limits::MAX_ENTRY_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > mon_core::capture::limits::MAX_ENTRY_BYTES
            || expected.as_deref() != Some(mon_core::hash::sha256_hex(&bytes).as_str())
        {
            return Err("録音の確定記録が確定位置と一致しないため保持します".into());
        }
        let link: Link = serde_json::from_value(crate::capture_manifest::decode_unique(&bytes)?)
            .map_err(|error| error.to_string())?;
        if link.schema_version != 1 || link.owner_id != owner || link.sequence != sequence {
            return Err("録音の確定記録の所属が一致しないため保持します".into());
        }
        expected = link.previous_entry_sha256;
        proven.push((name, identity));
    }
    entries.finish()?;
    Ok(Some(proven))
}

fn remove_receipts(
    storage: &Storage,
    directory: &Directory,
    proven: Vec<(String, FileIdentity)>,
    stop: &impl Fn() -> bool,
    result: &mut ReceiptRetirement,
) -> Result<(), String> {
    if proven.is_empty() {
        return Ok(());
    }
    let entries = directory.entries()?;
    let outcome = (|| {
        for (name, identity) in proven.into_iter().rev() {
            if stop() {
                result.deferred = true;
                break;
            }
            storage.require_data_writable()?;
            entries.remove(&name, &identity)?;
            result.removed += 1;
        }
        Ok::<_, String>(())
    })();
    // One flush per folder; a receipt that survives a power loss is only extra.
    crate::native_fs::sync_directory(&directory.path)?;
    outcome
}

impl Storage {
    /// 確定記録の整理の対象になり得る会議。ファイルは読まない。
    pub fn wav_receipt_meetings(&self) -> Result<Vec<String>, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let mut query = db
            .prepare(
                "SELECT a.meeting_id FROM meeting_audio_commits a JOIN meetings m ON m.id=a.meeting_id
                 WHERE a.phase='cleaned' AND m.source_type='recording'
                 AND NOT EXISTS(SELECT 1 FROM restore_provenance p WHERE p.meeting_id=m.id AND p.domain='meetings' AND p.entity_key=m.id)
                 ORDER BY a.meeting_id",
            )
            .map_err(|error| error.to_string())?;
        let meetings = query
            .query_map([], |row| row.get(0))
            .map_err(|error| error.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|error| error.to_string())?;
        Ok(meetings)
    }

    /// 起動後の保守が整理を済ませた会議。これらの会議は行もファイルも調べない。
    /// 記録がない・上限を超える・読めない場合は空にして、全部調べ直す。
    pub fn retired_wav_receipt_meetings(&self) -> Result<BTreeSet<String>, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let Ok(Some((Some(json), hash, _))) =
            app_settings::read_limited(&db, RETIRED_KEY, RETIRED_MAX_BYTES)
        else {
            return Ok(BTreeSet::new());
        };
        Ok(serde_json::from_str::<Retired>(&json)
            .ok()
            .filter(|saved| {
                saved.schema_version == 1 && hash == mon_core::hash::sha256_hex(json.as_bytes())
            })
            .map(|saved| saved.meetings)
            .unwrap_or_default())
    }

    pub fn record_retired_wav_receipt_meetings(
        &self,
        meetings: BTreeSet<String>,
    ) -> Result<(), String> {
        self.require_data_writable()?;
        let json = serde_json::to_string(&Retired {
            schema_version: 1,
            meetings,
        })
        .map_err(|error| error.to_string())?;
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        app_settings::write(&db, RETIRED_KEY, &json, 1)
    }

    /// 起動後の保守用。会議に再生以外の作業や削除の予約がある場合は残す。
    /// 呼び出し側は、保存領域全体の操作と削除に譲る受付を保持する。
    pub fn retire_idle_wav_receipts(
        &self,
        meeting: &str,
        stop: &impl Fn() -> bool,
    ) -> Result<ReceiptRetirement, String> {
        self.require_data_writable()?;
        let deferred = ReceiptRetirement {
            removed: 0,
            deferred: true,
        };
        if stop() {
            return Ok(deferred);
        }
        let Some(_work) = self.begin_idle_meeting_work(meeting, RECEIPT_HOUSEKEEPING)? else {
            return Ok(deferred);
        };
        self.retire_wav_receipts(meeting, stop)
    }

    /// 保存完了の直後に、その録音の確定記録を整理する。整理できなくても
    /// 保存は完了しており、残りは起動後の保守が扱う。
    pub(in crate::storage) fn retire_saved_wav_receipts(&self, meeting: &str) {
        let result = self
            .begin_meeting_work(meeting, "recording", None)
            .and_then(|_work| self.retire_wav_receipts(meeting, &|| self.data_write_blocked()));
        if let Err(error) = result {
            mon_core::observation::report_error("wav_receipts", &error);
        }
    }

    // Callers own the meeting for the whole pass.
    fn retire_wav_receipts(
        &self,
        meeting: &str,
        stop: &impl Fn() -> bool,
    ) -> Result<ReceiptRetirement, String> {
        self.require_data_writable()?;
        #[cfg(any(unix, windows))]
        self.managed_anchor.verify()?;
        #[cfg(any(test, feature = "test-support"))]
        test_support::count_examination();
        let mut result = ReceiptRetirement::default();
        let saved = {
            let db = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            // 音声の削除が終わるまでは残し、後でもう一度調べる。
            if crate::storage::deletion::fence::audio_pending(&db, meeting)? {
                result.deferred = true;
                return Ok(result);
            }
            saved_recording(self, &db, meeting)?
        };
        let Some(saved) = saved else {
            return Ok(result);
        };
        let targets = std::iter::once((saved.canonical, Some(saved.tip)))
            .chain(saved.retired.into_iter().map(|path| (path, None)));
        let mut first_error = None;
        for (relative, tip) in targets {
            let outcome = (|| -> Result<(), String> {
                let path = self.managed_path(&relative)?;
                if !path.try_exists().map_err(|error| error.to_string())? {
                    return Ok(());
                }
                let directory = Directory::open(&path)?;
                let tip = match tip {
                    Some(tip) => tip,
                    None => match directory.read_json("single-wav.json")? {
                        Some((bytes, _)) => {
                            serde_json::from_slice(&bytes).map_err(|error| error.to_string())?
                        }
                        None => return Ok(()),
                    },
                };
                match proven_receipts(&directory, &saved.session, &tip, stop)? {
                    Some(proven) => remove_receipts(self, &directory, proven, stop, &mut result),
                    None => {
                        result.deferred = true;
                        Ok(())
                    }
                }
            })();
            if let Err(error) = outcome {
                first_error.get_or_insert(error);
            }
            if result.deferred {
                break;
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(result),
        }
    }
}
