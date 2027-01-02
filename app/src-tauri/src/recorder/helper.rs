//! 録音ヘルパーの場所と検証。検証は1回の操作に1回だけ行い、その後は同じファイルのままかを比べる。
use crate::capture_inputs::InputDevices;
use mon_native::file_verification::stamp;
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use tauri::Manager;

/// 1回の操作の中で検証した録音ヘルパー。次の操作へは持ち越さず、検証し直す。
pub(crate) struct VerifiedHelper {
    path: PathBuf,
    /// 検証した範囲。macOS では署名が封をしたバンドル、Windows では実行ファイル。
    root: PathBuf,
    /// 検証の前に見た、範囲の中の全ファイルの大きさ・更新日時・ID。
    files: Vec<(PathBuf, String)>,
}

impl VerifiedHelper {
    /// `verify` は中身の検証（macOS では署名）を行う。検証の間に変わったファイルは使わない。
    fn adopt(
        path: PathBuf,
        root: &Path,
        verify: impl FnOnce() -> Result<(), String>,
    ) -> Result<Self, String> {
        let helper = Self {
            path,
            root: root.to_owned(),
            files: observe(root)?,
        };
        verify()?;
        helper.require_unchanged()?;
        Ok(helper)
    }
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
    /// 中身は読まず、検証したファイルのままかを比べる。
    pub(crate) fn require_unchanged(&self) -> Result<(), String> {
        if observe(&self.root).ok().as_ref() != Some(&self.files) {
            return Err("録音ヘルパーが変更されました。再確認してください".into());
        }
        Ok(())
    }
    /// 入力の一覧。読んでいる間にヘルパーが変わった一覧は使わない。
    pub(crate) fn read_inputs(&self) -> Result<InputDevices, String> {
        self.require_unchanged()?;
        let inputs = crate::capture_inputs::read(&self.path)?;
        self.require_unchanged()?;
        Ok(inputs)
    }
}

/// 検証した範囲のファイルの一覧。ファイルの追加・削除も違いとして現れる。
fn observe(root: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let metadata = mon_native::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if metadata.is_dir() {
            for entry in std::fs::read_dir(&path).map_err(|e| e.to_string())? {
                pending.push(entry.map_err(|e| e.to_string())?.path());
            }
        } else {
            files.push((path, stamp(&metadata)));
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(windows)]
pub(crate) fn locate(_app: &tauri::AppHandle) -> Result<VerifiedHelper, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let installed = exe
        .parent()
        .ok_or("アプリの場所がありません")?
        .join("mon-windows-capture.exe");
    let candidate = if installed.is_file() {
        installed
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("binaries/mon-windows-capture-x86_64-pc-windows-msvc.exe")
    };
    let path = candidate
        .canonicalize()
        .map_err(|_| "Windows録音ヘルパーがありません。アプリを再ビルドしてください".to_string())?;
    VerifiedHelper::adopt(path.clone(), &path, || {
        crate::windows_files::read_bundled(&path).map(|_| ())
    })
}

#[cfg(not(windows))]
pub(crate) fn locate(app: &tauri::AppHandle) -> Result<VerifiedHelper, String> {
    if !cfg!(target_os = "macos") {
        return Err("この録音プローブはmacOS専用です".into());
    }
    let relative = Path::new("MONCaptureProbe.app/Contents/MacOS/mon-macos-capture");
    let mut candidates = Vec::new();
    if let Ok(resources) = app.path().resource_dir() {
        candidates.push(resources.join(relative));
    }
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../probes/macos-capture/.build")
            .join(relative),
    );
    for path in candidates.iter().filter_map(|c| c.canonicalize().ok()) {
        let Some(bundle) = path.ancestors().nth(3).filter(|_| path.is_file()) else {
            continue;
        };
        if let Ok(helper) = VerifiedHelper::adopt(path.clone(), bundle, || verify_signature(bundle))
        {
            return Ok(helper);
        }
    }
    Err("署名済みmacOS録音プローブが見つからないか署名検証に失敗しました。probes/macos-capture/build-bundle.shを実行してください".into())
}

#[cfg(not(windows))]
fn verify_signature(bundle: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};
    Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(bundle)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?
        .success()
        .then_some(())
        .ok_or("署名の検証に失敗しました".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn bundle(root: &Path) -> (PathBuf, PathBuf) {
        use mon_test_worker::Step;
        let bundle = root.canonicalize().unwrap().join("Probe.app");
        let binaries = bundle.join("Contents/MacOS");
        std::fs::create_dir_all(&binaries).unwrap();
        std::fs::write(bundle.join("Contents/Info.plist"), b"plist").unwrap();
        let list = r#"{"schemaVersion":1,"microphonePermission":"authorized","devices":[{"uid":"usb","name":"USB","isDefault":true}]}"#;
        let path =
            mon_test_worker::install(&binaries, "helper", &[Step::Stdout { text: list.into() }]);
        (bundle, path)
    }

    // 開始の操作と同じ順（検証 → 一覧 → 起動の直前の比較）で、中身の検証は1回だけ行う。
    #[test]
    fn one_start_verifies_the_helper_once() {
        let temp = tempfile::tempdir().unwrap();
        let (bundle, path) = bundle(temp.path());
        let checks = Cell::new(0);
        let helper = VerifiedHelper::adopt(path, &bundle, || {
            checks.set(checks.get() + 1);
            Ok(())
        })
        .unwrap();
        helper
            .read_inputs()
            .unwrap()
            .require_microphone("usb")
            .unwrap();
        helper.require_unchanged().unwrap();
        helper.require_unchanged().unwrap();
        assert_eq!(checks.get(), 1);
    }

    #[test]
    fn a_helper_replaced_after_verification_is_refused() {
        type Change = fn(&Path, &Path);
        let changes: [Change; 4] = [
            // 同じ中身の別のファイル
            |_, path| {
                let old = path.with_extension("old");
                std::fs::rename(path, &old).unwrap();
                std::fs::copy(&old, path).unwrap();
                std::fs::remove_file(&old).unwrap();
            },
            |_, path| std::fs::remove_file(path).unwrap(),
            // 実行ファイル以外の、署名が封をしたファイル
            |bundle, _| std::fs::write(bundle.join("Contents/Info.plist"), b"other!").unwrap(),
            |bundle, _| std::fs::write(bundle.join("Contents/added"), b"").unwrap(),
        ];
        for change in changes {
            let temp = tempfile::tempdir().unwrap();
            let (bundle, path) = bundle(temp.path());
            let helper = VerifiedHelper::adopt(path.clone(), &bundle, || Ok(())).unwrap();
            change(&bundle, &path);
            assert!(helper.require_unchanged().is_err());
            assert!(helper.read_inputs().is_err());
        }
    }

    #[test]
    fn a_helper_that_fails_or_changes_during_verification_is_not_used() {
        let temp = tempfile::tempdir().unwrap();
        let (bundle, path) = bundle(temp.path());
        assert!(VerifiedHelper::adopt(path.clone(), &bundle, || Err("署名".into())).is_err());
        assert!(VerifiedHelper::adopt(path, &bundle, || {
            std::fs::write(bundle.join("Contents/Info.plist"), b"changed").unwrap();
            Ok(())
        })
        .is_err());
    }
}
