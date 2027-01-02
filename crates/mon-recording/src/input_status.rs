//! Binding telemetry is neither PCM arrival nor persistence. Pin its directory
//! before spawning the helper, and age repeated publications conservatively.
mod clock;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

mod history;
#[cfg(test)]
mod history_tests;
/// 録音ヘルパーが残した `input-events.json` の読み取り。製品は読まず、ヘルパーの出力の
/// 形式をテストで確かめるために使う。
#[cfg(any(test, feature = "test-support"))]
pub mod journal;
pub mod persistence;
#[cfg(test)]
mod reason_tests;
use history::History;
const LIMIT: u64 = 64 * 1024;
const SAFE: u64 = 9_007_199_254_740_991;
/// 録音ヘルパーの報告がこの時間（ms）途切れるまでは、最後に受け取った状態を現在の
/// 状態として扱う。画面の「状態の更新を確認できません」・接続の判定は、
/// どちらもこの値で古さを決める（画面側は `app/src/recording-input-state.ts` の
/// `INPUT_FRESH_MS`）。ヘルパーは変化のときと 500 ms ごとの heartbeat だけ書き、
/// 画面は 500 ms ごとに読むため、1 秒では正常でも超える瞬間があった。
pub const FRESH_MS: u64 = 5000;
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    pub state: String,
    source_epoch: u64,
    interruptions: u64,
    reason: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Publication {
    schema_version: u8,
    owner_id: String,
    revision: u64,
    microphone: Input,
    system: Option<Input>,
    #[serde(default)]
    microphone_history: Option<History>,
    #[serde(default)]
    system_history: Option<History>,
}
/// 廃止した「入力の通知」の保持不足。画面が受け取る形を変えないため、0 のまま渡す。
#[derive(Clone, Debug, Default, Serialize)]
struct NoticeLoss {
    microphone: u64,
    system: u64,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    schema_version: u8,
    owner_id: String,
    revision: u64,
    report_age_ms: u64,
    microphone: Input,
    system: Option<Input>,
    /// 廃止した「入力の通知」。画面が受け取る形を変えないため、空のまま渡す。
    notices: [(); 0],
    notice_loss: NoticeLoss,
}
impl Snapshot {
    pub fn connected(&self) -> bool {
        self.report_age_ms <= FRESH_MS && self.microphone.state == "connected"
    }
    pub fn system_connected(&self) -> bool {
        self.report_age_ms <= FRESH_MS
            && self.system.as_ref().is_some_and(|s| s.state == "connected")
    }
}
fn parse(bytes: &[u8], owner: &str) -> Result<Publication, String> {
    if bytes.is_empty()
        || bytes.len() as u64 > LIMIT
        || !mon_media::input_levels::valid_owner(owner)
    {
        return Err("入力状態の対象または容量が不正です".into());
    }
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let top = value.as_object().ok_or("入力状態の形式が不正です")?;
    let mut keys = vec![
        "schemaVersion",
        "ownerId",
        "revision",
        "microphone",
        "system",
    ];
    keys.extend(["microphoneHistory", "systemHistory"]);
    if top.len() != keys.len() || keys.iter().any(|key| !top.contains_key(*key)) {
        return Err("入力状態の必須項目がありません".into());
    }
    for key in ["microphone", "system"] {
        if key == "system" && value[key].is_null() {
            continue;
        }
        let fields = value[key].as_object().ok_or("入力状態の形式が不正です")?;
        let keys = ["state", "sourceEpoch", "interruptions", "reason"];
        if fields.len() != keys.len() || keys.iter().any(|key| !fields.contains_key(*key)) {
            return Err("入力状態の必須項目がありません".into());
        }
    }
    let p: Publication = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if p.schema_version != 3
        || p.owner_id != owner
        || !(1..=SAFE).contains(&p.revision)
        || !valid_input(&p.microphone, "microphone")
        || p.system.as_ref().is_some_and(|s| !valid_input(s, "system"))
    {
        return Err("入力状態の版または取得状態が不正です".into());
    }
    if !p.microphone_history.as_ref().is_some_and(|h| {
        history::closed(&value["microphoneHistory"]) && h.valid(&p.microphone, "microphone")
    }) || p.system.is_some() != p.system_history.is_some()
        || p.system
            .as_ref()
            .zip(p.system_history.as_ref())
            .is_some_and(|(s, h)| {
                !history::closed(&value["systemHistory"]) || !h.valid(s, "system")
            })
    {
        return Err("入力状態の遷移履歴が不正です".into());
    }
    Ok(p)
}
/// 入力が途切れた理由。録音と画面の一覧は input-reasons.json とテストで照合する。
const MICROPHONE_REASONS: [&str; 11] = [
    "identity_changed",
    "device_changed",
    "engine_changed",
    "device_disconnected",
    "identity_ambiguous",
    "metadata_unavailable",
    "permission_unavailable",
    "restart_failed",
    "format_changed",
    "clock_changed",
    "invalid_audio_data",
];
const SYSTEM_REASONS: [&str; 8] = [
    "stream_stopped",
    "application_unavailable",
    "acquisition_timeout",
    "permission_unavailable",
    "restart_failed",
    "format_changed",
    "clock_changed",
    "invalid_audio_data",
];
fn valid_input(m: &Input, input: &str) -> bool {
    let reasons: &[&str] = if input == "microphone" {
        &MICROPHONE_REASONS
    } else {
        &SYSTEM_REASONS
    };
    let reason_valid = m
        .reason
        .as_deref()
        .is_none_or(|reason| reasons.contains(&reason));
    !(m.source_epoch > SAFE
        || m.interruptions > SAFE
        || !reason_valid
        || !matches!(
            m.state.as_str(),
            "connected" | "disconnected" | "unavailable" | "reconnecting" | "stopped"
        )
        || (m.state == "connected"
            && (m.source_epoch == 0 || m.interruptions >= m.source_epoch || m.reason.is_some()))
        || (matches!(m.state.as_str(), "disconnected" | "unavailable")
            && (m.interruptions == 0 || m.reason.is_none())))
}
fn backwards(m: &Input, old: &Input) -> bool {
    m.source_epoch < old.source_epoch
        || m.interruptions < old.interruptions
        || (old.state == "stopped" && m != old)
        || (m.state == "connected"
            && (matches!(old.state.as_str(), "disconnected" | "unavailable")
                || m.interruptions > old.interruptions)
            && m.source_epoch <= old.source_epoch)
}
fn input_transitions(current: &Publication, previous: Option<&Publication>) {
    for (name, history, prior) in [
        (
            "microphone",
            current.microphone_history.as_ref(),
            previous.and_then(|p| p.microphone_history.as_ref()),
        ),
        (
            "system",
            current.system_history.as_ref(),
            previous.and_then(|p| p.system_history.as_ref()),
        ),
    ] {
        let Some(history) = history else {
            continue;
        };
        let through = prior.map_or(0, |h| h.last_sequence);
        for event in history
            .events
            .iter()
            .filter(|event| event.sequence > through)
        {
            crate::input_diagnostics::input_event(
                &current.owner_id,
                &event.kind,
                &format!(
                    "input={name} sequence={} epoch={} reason={}",
                    event.sequence,
                    event.status.source_epoch,
                    event.status.reason.as_deref().unwrap_or("none")
                ),
            );
        }
    }
}

fn millis(duration: Duration) -> Result<u64, String> {
    u64::try_from(duration.as_millis().saturating_add(1))
        .ok()
        .filter(|v| *v <= SAFE)
        .ok_or_else(|| "入力状態の時計が範囲外です".into())
}
/// Two windows (the main one and the mini panel) ask about the same recording.
/// An answer this young is handed to the second one instead of reading the
/// file again. Far shorter than FRESH_MS, so it never hides a stale status.
pub const SHARED_READ_MS: u64 = 125;
pub struct StatusReader {
    clock: clock::Clock,
    directory: File,
    previous: Option<(Publication, u64, Instant, SystemTime)>,
    persistence: persistence::Reader,
    shared_telemetry: Option<(Instant, Snapshot)>,
    shared_persistence: Option<(Instant, persistence::Snapshot)>,
    /// 最後に解析した `input-status.json`。実体・サイズ・更新日時が同じ間は読み直さない。
    parsed: Option<(FileKey, Publication)>,
    #[cfg(test)]
    content_reads: u64,
}
/// 装置・ファイルID・サイズ・更新日時。
type FileKey = (u64, u64, u64, std::time::SystemTime);
impl StatusReader {
    pub fn pin(directory: &Path) -> Result<Self, String> {
        Ok(Self {
            directory: mon_media::input_levels::open_capture_directory(directory)?,
            clock: clock::Clock::default(),
            previous: None,
            persistence: Default::default(),
            shared_telemetry: None,
            shared_persistence: None,
            parsed: None,
            #[cfg(test)]
            content_reads: 0,
        })
    }
    pub fn persistence(&mut self, owner: &str) -> Result<persistence::Snapshot, String> {
        let window = Duration::from_millis(SHARED_READ_MS);
        if let Some((at, shared)) = &self.shared_persistence {
            if at.elapsed() < window && shared.owner_id() == owner {
                return Ok(shared.clone());
            }
        }
        let snapshot = self.persistence.read(&self.directory, owner)?;
        self.shared_persistence = Some((Instant::now(), snapshot.clone()));
        Ok(snapshot)
    }
    pub fn telemetry(&mut self, owner: &str) -> Result<Snapshot, String> {
        let window = Duration::from_millis(SHARED_READ_MS);
        if let Some((at, shared)) = &self.shared_telemetry {
            if at.elapsed() < window && shared.owner_id == owner {
                return Ok(shared.clone());
            }
        }
        let (p, age_ms) = self.read_publication(owner)?;
        let snapshot = Snapshot {
            schema_version: 4,
            owner_id: p.owner_id,
            revision: p.revision,
            report_age_ms: age_ms,
            microphone: p.microphone,
            system: p.system,
            notices: [],
            notice_loss: NoticeLoss::default(),
        };
        self.shared_telemetry = Some((Instant::now(), snapshot.clone()));
        Ok(snapshot)
    }
    fn read_publication(&mut self, owner: &str) -> Result<(Publication, u64), String> {
        let started = self.clock.instant();
        let file =
            mon_media::input_levels::open_capture_file_at(&self.directory, "input-status.json")?;
        let before = mon_native::fs::state(&file).map_err(|e| e.to_string())?;
        if !before.is_file() || before.len() > LIMIT {
            return Err("入力状態のファイルが不正です".into());
        }
        let modified = before.modified().map_err(|e| e.to_string())?;
        let now = self.clock.wall();
        let age = now
            .duration_since(modified)
            .map_err(|_| "入力状態の時計が逆行しました")?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if before.nlink() != 1 {
            return Err("入力状態の実体が不正です".into());
        }
        let key = (before.dev(), before.ino(), before.len(), modified);
        // 書く側は置き換えで公開するため、内容が変われば実体が変わる。
        let unchanged = self
            .parsed
            .as_ref()
            .filter(|(seen, p)| *seen == key && p.owner_id == owner)
            .map(|(_, p)| p.clone());
        let p = match unchanged {
            Some(p) => p,
            None => {
                #[cfg(test)]
                {
                    self.content_reads += 1;
                }
                let mut bytes = Vec::new();
                (&file)
                    .take(LIMIT + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| e.to_string())?;
                let after = mon_native::fs::state(&file).map_err(|e| e.to_string())?;
                if before.len() != after.len()
                    || modified != after.modified().map_err(|e| e.to_string())?
                {
                    return Err("入力状態が読込み中に変更されました".into());
                }
                if after.nlink() != 1 || before.dev() != after.dev() || before.ino() != after.ino()
                {
                    return Err("入力状態の実体が不正です".into());
                }
                let p = parse(&bytes, owner)?;
                self.parsed = Some((key, p.clone()));
                p
            }
        };
        let mut age_ms = millis(age)?.saturating_add(millis(self.clock.elapsed(started))?);
        if let Some((previous, first_age, first_read, first_wall)) = &self.previous {
            if now < *first_wall {
                return Err("入力状態の時計が逆行しました".into());
            }
            let m = &p.microphone;
            let old = &previous.microphone;
            if p.owner_id != previous.owner_id
                || p.schema_version != previous.schema_version
                || p.revision < previous.revision
                || backwards(m, old)
                || p.system.is_some() != previous.system.is_some()
                || p.system
                    .as_ref()
                    .zip(previous.system.as_ref())
                    .is_some_and(|(s, old)| backwards(s, old))
                || p.microphone_history
                    .as_ref()
                    .zip(previous.microphone_history.as_ref())
                    .is_some_and(|(h, old)| !h.advances(old))
                || p.system_history
                    .as_ref()
                    .zip(previous.system_history.as_ref())
                    .is_some_and(|(h, old)| !h.advances(old))
            {
                return Err("入力状態の対象・版・取得世代が逆行しました".into());
            }
            if p.revision == previous.revision {
                if p != *previous {
                    return Err("同じ入力状態の版に異なる内容があります".into());
                }
                let elapsed = self.clock.elapsed(*first_read).max(
                    now.duration_since(*first_wall)
                        .map_err(|_| "入力状態の時計が逆行しました")?,
                );
                age_ms = age_ms.max(first_age.saturating_add(millis(elapsed)?));
            } else {
                input_transitions(&p, Some(previous));
                self.previous = Some((p.clone(), age_ms, self.clock.instant(), now));
            }
        } else {
            input_transitions(&p, None);
            self.previous = Some((p.clone(), age_ms, self.clock.instant(), now));
        }
        if age_ms > SAFE {
            return Err("入力状態の時計が範囲外です".into());
        }
        Ok((p, age_ms))
    }
}

#[cfg(test)]
#[path = "input_status/current_tests.rs"]
mod tests;
