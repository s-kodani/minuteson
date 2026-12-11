//! Bounded, read-only helper metadata. This never starts a capture or asks TCC.
pub(crate) mod commands;

use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PROCESS_POLICY: mon_native::process::Policy =
    mon_native::process::Purpose::CaptureMetadata.policy();
const MAX_BYTES: u64 = PROCESS_POLICY.stdout_bytes;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct InputDevice {
    pub(crate) uid: String,
    pub(crate) name: String,
    pub(crate) is_default: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct InputDevices {
    pub(crate) schema_version: u32,
    pub(crate) microphone_permission: String,
    pub(crate) devices: Vec<InputDevice>,
    #[serde(default, rename = "selectedMicrophoneUID")]
    pub(crate) selected_microphone_uid: Option<String>,
}
impl InputDevices {
    pub(crate) fn require_automatic_microphone(&self) -> Result<(), String> {
        if matches!(self.microphone_permission.as_str(), "denied" | "restricted") {
            return Err("マイクの利用を許可してから再確認してください".into());
        }
        if !self.devices.iter().any(|device| device.is_default) {
            return Err("OSの既定入力を確認できません。マイクを接続して再確認してください".into());
        }
        Ok(())
    }

    pub(crate) fn require_microphone(&self, uid: &str) -> Result<(), String> {
        if !crate::storage::valid_microphone_uid(uid) || !self.devices.iter().any(|d| d.uid == uid)
        {
            return Err("選択したマイクが見つかりません。一覧を再確認して明示選択してください。別機器への切替はしていません".into());
        }
        if matches!(self.microphone_permission.as_str(), "denied" | "restricted") {
            return Err("マイクの利用を許可してから再確認してください".into());
        }
        Ok(())
    }
}
fn parse(bytes: &[u8]) -> Result<InputDevices, String> {
    if bytes.is_empty() || bytes.len() as u64 > MAX_BYTES {
        return Err("マイク一覧の応答が不正です".into());
    }
    let result: InputDevices = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if result.schema_version != 1
        || result.devices.len() > 128
        || !matches!(
            result.microphone_permission.as_str(),
            "authorized" | "denied" | "restricted" | "notDetermined" | "unknown"
        )
    {
        return Err("マイク一覧の形式が不正です".into());
    }
    let mut ids = std::collections::HashSet::new();
    if result.devices.iter().any(|d| {
        !crate::storage::valid_microphone_uid(&d.uid)
            || d.name.trim().is_empty()
            || d.name.len() > 1024
            || !ids.insert(&d.uid)
    }) || result.devices.iter().filter(|d| d.is_default).count() > 1
        || result.selected_microphone_uid.is_some()
    {
        return Err("マイク一覧の識別情報が不正です".into());
    }
    Ok(result)
}

struct Probe(Child);
impl Drop for Probe {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
pub(crate) fn read(binary: &Path) -> Result<InputDevices, String> {
    parse(&read_metadata(binary, "--list-input-devices")?)
}
pub(crate) fn read_metadata(binary: &Path, flag: &str) -> Result<Vec<u8>, String> {
    if !matches!(flag, "--list-input-devices" | "--list-capture-applications") {
        return Err("一覧取得のコマンドが不正です".into());
    }
    let (report, child) = spawn_report(binary, flag)?;
    wait_report(
        report,
        child,
        PROCESS_POLICY.timeout().expect("metadata deadline"),
    )
}
/// 一覧を一時ファイルへ書き出す補助プログラムを起動する。OSのプロセス生成は途中で
/// 打ち切れないため、時間上限はこの呼び出しに掛けず、`wait_report`の待ちに掛ける。
fn spawn_report(binary: &Path, flag: &str) -> Result<(File, Probe), String> {
    let report = tempfile::tempfile().map_err(|e| e.to_string())?;
    let mut command = Command::new(binary);
    mon_native::process::configure(&mut command, mon_native::process::Purpose::CaptureMetadata);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let child = Probe(
        command
            .arg(flag)
            .stdin(Stdio::null())
            .stdout(Stdio::from(report.try_clone().map_err(|e| e.to_string())?))
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?,
    );
    Ok((report, child))
}
/// 起動した補助プログラムを`timeout`まで待って出力を読む。どの経路で戻っても、
/// 補助プログラムは停止して回収する。
fn wait_report(mut report: File, mut child: Probe, timeout: Duration) -> Result<Vec<u8>, String> {
    let start = Instant::now();
    let status = loop {
        if report.metadata().map_err(|e| e.to_string())?.len() > MAX_BYTES {
            return Err("取得対象一覧の応答が大きすぎます".into());
        }
        if let Some(status) = child.0.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if PROCESS_POLICY.expired(start.elapsed(), Some(timeout)) {
            return Err("取得対象一覧の取得が時間上限を超えました。再確認してください".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        return Err(
            "取得対象一覧を取得できません。録音ヘルパーと機器の状態を確認してください".into(),
        );
    }
    report.rewind().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    report
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("取得対象一覧の応答が大きすぎます".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn report() -> serde_json::Value {
        serde_json::json!({"schemaVersion":1,"microphonePermission":"notDetermined","devices":[{"uid":"usb-123","name":"同じ名前","isDefault":false},{"uid":"built-in","name":"同じ名前","isDefault":true}]})
    }
    #[test]
    fn input_catalog_uses_stable_ids_without_name_or_default_fallback() {
        let result = parse(&serde_json::to_vec(&report()).unwrap()).unwrap();
        assert!(result.require_microphone("usb-123").is_ok());
        assert!(result.require_automatic_microphone().is_ok());
        assert!(result.require_microphone("同じ名前").is_err());
        assert!(result.require_microphone("missing").is_err());
        let mut result = result;
        result.microphone_permission = "denied".into();
        assert!(result.require_microphone("usb-123").is_err());
        assert!(result.require_automatic_microphone().is_err());
        result.microphone_permission = "unknown".into();
        assert!(result.require_microphone("usb-123").is_ok());
        result.devices.retain(|device| !device.is_default);
        assert!(result.require_automatic_microphone().is_err());
    }
    #[test]
    fn input_catalog_rejects_oversized_ambiguous_and_untrusted_metadata() {
        assert!(parse(&vec![b' '; MAX_BYTES as usize + 1]).is_err());
        for patch in [
            serde_json::json!({"schemaVersion":2}),
            serde_json::json!({"microphonePermission":"allowed"}),
            serde_json::json!({"selectedMicrophoneUID":"usb-123"}),
            serde_json::json!({"unexpected":true}),
        ] {
            let mut v = report();
            v.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(parse(&serde_json::to_vec(&v).unwrap()).is_err());
        }
        for key in ["uid", "name"] {
            let mut v = report();
            v["devices"][0][key] = serde_json::json!("");
            assert!(parse(&serde_json::to_vec(&v).unwrap()).is_err());
        }
        let mut v = report();
        v["devices"][0]["uid"] = v["devices"][1]["uid"].clone();
        assert!(parse(&serde_json::to_vec(&v).unwrap()).is_err());
        let mut v = report();
        v["devices"][0]["isDefault"] = serde_json::json!(true);
        assert!(parse(&serde_json::to_vec(&v).unwrap()).is_err());
    }

    fn fake_helper(directory: &Path, body: &[mon_test_worker::Step]) -> std::path::PathBuf {
        let mut steps = vec![mon_test_worker::Step::RequireArgs {
            args: vec!["--list-input-devices".into()],
            code: 1,
        }];
        steps.extend_from_slice(body);
        mon_test_worker::install(directory, "metadata-helper", &steps)
    }

    #[test]
    fn metadata_helper_only_receives_read_only_flag_and_nonzero_is_not_success() {
        use mon_test_worker::Step;
        let temp = tempfile::tempdir().unwrap();
        let json = report().to_string();
        let helper = fake_helper(temp.path(), &[Step::Stdout { text: json.clone() }]);
        assert_eq!(read(&helper).unwrap().devices[0].uid, "usb-123");
        let helper = fake_helper(
            temp.path(),
            &[Step::Stdout { text: json }, Step::Exit { code: 7 }],
        );
        assert!(read(&helper).is_err());
    }

    #[test]
    fn metadata_helper_timeout_is_bounded_even_before_helper_startup() {
        let temp = tempfile::tempdir().unwrap();
        let helper = fake_helper(temp.path(), &[mon_test_worker::Step::Hang]);
        // 起動の呼び出しは時間上限の対象外なので測らない。Windows の標準ライブラリは
        // プロセスの起動を直列にするため、並列のテストが新しい実行ファイルの初回起動を
        // 待つ間は、この起動も数秒待たされる（#384）。
        let (report, child) = spawn_report(&helper, "--list-input-devices").unwrap();
        // 起動した直後で、補助プログラムの処理がまだ始まっていなくても、上限で打ち切る。
        let start = Instant::now();
        assert!(wait_report(report, child, Duration::from_millis(100))
            .unwrap_err()
            .contains("時間上限"));
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    }

    #[test]
    fn metadata_helper_guard_kills_and_reaps_the_owned_pid_without_startup_assumptions() {
        let temp = tempfile::tempdir().unwrap();
        let helper = fake_helper(temp.path(), &[mon_test_worker::Step::Hang]);
        let child = Command::new(helper)
            .arg("--list-input-devices")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        drop(Probe(child));
        assert!(!mon_native::test_support::process_exists(pid));
    }

    #[test]
    fn metadata_helper_oversized_output_is_rejected_and_reaped() {
        use mon_test_worker::Step;
        let temp = tempfile::tempdir().unwrap();
        let helper = fake_helper(
            temp.path(),
            &[
                Step::WritePid {
                    path: temp.path().join("metadata-helper.pid"),
                },
                Step::Flood {
                    text: "0".repeat(1024),
                },
            ],
        );
        assert!(read(&helper).unwrap_err().contains("大きすぎ"));
        let pid: u32 = std::fs::read_to_string(temp.path().join("metadata-helper.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(!mon_native::test_support::process_exists(pid));
    }
}
