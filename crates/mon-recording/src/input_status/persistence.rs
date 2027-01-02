//! Journal writer diagnostics have their own heartbeat and revision domain.
//! Neither current input acquisition nor saved audio follows from this result.
use super::{millis, SAFE};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    time::{Instant, SystemTime},
};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Persistence {
    requested_revision: u64,
    committed_revision: u64,
    state: State,
    closed: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum State {
    Confirmed,
    Pending,
    Failed,
    Invalid,
}

impl Snapshot {
    pub(super) fn owner_id(&self) -> &str {
        &self.owner_id
    }
}
impl Persistence {
    fn valid(&self) -> bool {
        (1..=SAFE).contains(&self.requested_revision)
            && (1..=self.requested_revision).contains(&self.committed_revision)
            && (self.state != State::Confirmed
                || self.requested_revision == self.committed_revision)
    }
    fn advances(&self, prior: &Self) -> bool {
        self.requested_revision >= prior.requested_revision
            && self.committed_revision >= prior.committed_revision
            && (!prior.closed || self.closed)
            && (prior.state != State::Invalid || self.state == State::Invalid)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Report {
    schema_version: u8,
    owner_id: String,
    revision: u64,
    persistence: Persistence,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    schema_version: u8,
    owner_id: String,
    revision: u64,
    report_age_ms: u64,
    persistence: Persistence,
}

/// Reopen the leaf against the SAME pinned directory after reading; accepting
/// a replaced ancestor, hard link, foreign uid or changed bytes is not a result.
fn bytes(
    directory: &File,
    name: &str,
    limit: u64,
) -> Result<Option<(Vec<u8>, SystemTime)>, String> {
    let Some(file) = mon_media::input_levels::open_capture_file_at_optional(directory, name)?
    else {
        return Ok(None);
    };
    let before = mon_native::fs::metadata(&file).map_err(|e| e.to_string())?;
    if !before.is_file() || before.len() == 0 || before.len() > limit {
        return Err("入力履歴診断の容量が不正です".into());
    }
    let mut data = Vec::new();
    (&file)
        .take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    let read_end = mon_native::fs::state(&file).map_err(|e| e.to_string())?;
    let reopened = mon_media::input_levels::open_capture_file_at(directory, name)?;
    let after = mon_native::fs::state(&reopened).map_err(|e| e.to_string())?;
    // 所有者は開いた時点で確かめる。Windows の比較は実体とリンク数まで。
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    if before.uid() != mon_native::fs::current_owner()? {
        return Err("入力履歴診断の実体または所有が不正です".into());
    }
    let modified = before.modified().map_err(|e| e.to_string())?;
    for m in [&read_end, &after] {
        if data.len() as u64 != before.len()
            || before.len() != m.len()
            || modified != m.modified().map_err(|e| e.to_string())?
        {
            return Err("入力履歴診断が読込み中に変更されました".into());
        }
        #[cfg(unix)]
        if m.uid() != before.uid() {
            return Err("入力履歴診断の実体または所有が不正です".into());
        }
        if before.nlink() != 1
            || m.nlink() != 1
            || before.dev() != m.dev()
            || before.ino() != m.ino()
        {
            return Err("入力履歴診断の実体または所有が不正です".into());
        }
    }
    Ok(Some((data, modified)))
}
fn parse(data: &[u8], owner: &str) -> Result<Report, String> {
    let r: Report = serde_json::from_slice(data).map_err(|e| e.to_string())?;
    if data.is_empty()
        || data.len() > 4096
        || !mon_media::input_levels::valid_owner(owner)
        || r.owner_id != owner
        || r.schema_version != 1
        || !(1..=SAFE).contains(&r.revision)
        || !r.persistence.valid()
    {
        return Err("入力履歴診断の所有・版または保存結果が不正です".into());
    }
    Ok(r)
}
#[derive(Default)]
pub(super) struct Reader {
    clock: super::clock::Clock,
    previous: Option<(Report, u64, Instant, SystemTime)>,
}
impl Reader {
    pub(super) fn read(&mut self, directory: &File, owner: &str) -> Result<Snapshot, String> {
        let started = self.clock.instant();
        let (data, modified) = bytes(directory, "input-journal-status.json", 4096)?
            .ok_or("入力履歴診断の報告がありません")?;
        let now = self.clock.wall();
        let report = parse(&data, owner)?;
        let mut age = millis(
            now.duration_since(modified)
                .map_err(|_| "入力履歴診断の時計が逆行しました")?,
        )?
        .saturating_add(millis(self.clock.elapsed(started))?);
        if let Some((prior, first_age, at, wall)) = &self.previous {
            if now < *wall
                || report.owner_id != prior.owner_id
                || report.revision < prior.revision
                || !report.persistence.advances(&prior.persistence)
            {
                return Err("入力履歴診断の版・保存結果または時計が逆行しました".into());
            }
            if report.revision == prior.revision {
                if report != *prior {
                    return Err("同じ入力履歴診断の版が変更されました".into());
                }
                age = age.max(
                    first_age.saturating_add(millis(
                        self.clock.elapsed(*at).max(
                            now.duration_since(*wall)
                                .map_err(|_| "入力履歴診断の時計が逆行しました")?,
                        ),
                    )?),
                );
            } else {
                self.previous = Some((report.clone(), age, self.clock.instant(), now));
            }
        } else {
            self.previous = Some((report.clone(), age, self.clock.instant(), now));
        }
        if age > SAFE {
            return Err("入力履歴診断の年齢が範囲外です".into());
        }
        Ok(Snapshot {
            schema_version: 1,
            owner_id: report.owner_id,
            revision: report.revision,
            report_age_ms: age,
            persistence: report.persistence,
        })
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests;
