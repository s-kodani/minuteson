//! Finds the bundled `mon-diarization-helper`.
use std::path::PathBuf;

#[cfg(windows)]
pub fn path() -> Result<PathBuf, String> {
    crate::diarization::known::windows_helper(
        "diarization-index.json",
        "mon-diarization-helper.exe",
        "話者分離ヘルパー",
    )
}

#[cfg(not(windows))]
pub fn path() -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut paths = Vec::new();
    // Tests inject an owned signed binary, without changing production lookup.
    #[cfg(any(test, feature = "test-support"))]
    if let Some(path) = std::env::var_os("MON_DIARIZATION_HELPER") {
        paths.push(PathBuf::from(path));
    }
    if let Some(contents) = executable
        .parent()
        .filter(|parent| parent.file_name().is_some_and(|name| name == "MacOS"))
        .and_then(std::path::Path::parent)
    {
        paths.push(contents.join("Resources/mon-diarization-helper"));
    }
    paths.push(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../probes/diarization-helper/.build/mon-diarization-helper"),
    );
    for path in paths {
        if let Ok(path) = path.canonicalize() {
            if path.is_file()
                && std::process::Command::new("/usr/bin/codesign")
                    .args(["--verify", "--strict"])
                    .arg(&path)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
            {
                return Ok(path);
            }
        }
    }
    Err("署名済み話者分離ヘルパーがありません。Mac用ビルドまたはprobes/diarization-helper/build.shを実行してください".into())
}
