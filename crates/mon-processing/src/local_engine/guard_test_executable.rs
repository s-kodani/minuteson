use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

fn libc_artifact(test_binary: &Path) -> Result<PathBuf, String> {
    let directory = test_binary.parent().ok_or("test binary has no parent")?;
    // Cargo 1.100 はテストと依存クレートを debug/build/<パッケージ>/<ハッシュ>/out
    // に分ける。旧配置ではテストと libc が同じ deps にある。
    let directories = if directory.ends_with("out") {
        let build = directory
            .ancestors()
            .nth(3)
            .filter(|p| p.ends_with("build"))
            .ok_or("test binary has no Cargo build directory")?;
        std::fs::read_dir(build.join("libc"))
            .map_err(|e| e.to_string())?
            .map(|entry| entry.map(|entry| entry.path().join("out")))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    } else {
        vec![directory.to_path_buf()]
    };
    directories
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("liblibc-") && name.ends_with(".rlib"))
        })
        .max_by_key(|path| std::fs::metadata(path).ok().and_then(|m| m.modified().ok()))
        .ok_or_else(|| {
            format!(
                "compiled libc dependency is missing for {}",
                test_binary.display()
            )
        })
}

pub(super) fn executable() -> Result<PathBuf, String> {
    static BINARY: OnceLock<Result<(tempfile::TempDir, PathBuf), String>> = OnceLock::new();
    BINARY
        .get_or_init(|| {
            // Compile the exact production headless core, without a test harness's
            // stdout banner or any Tauri/UI startup. No model/device is loaded.
            let libc = libc_artifact(&std::env::current_exe().map_err(|e| e.to_string())?)?;
            let directory = tempfile::Builder::new()
                .prefix("mon-owned-engine-core-")
                .tempdir()
                .map_err(|e| e.to_string())?;
            let output = directory.path().join("guard");
            let result = Command::new("rustc")
                .args([
                    "--edition=2021",
                    "-C",
                    "opt-level=1",
                    "-C",
                    "debug-assertions=yes",
                ])
                .arg("--extern")
                .arg(format!("libc={}", libc.display()))
                .arg(
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/local_engine/guard_harness.rs"),
                )
                .arg("-o")
                .arg(&output)
                .output()
                .map_err(|e| e.to_string())?;
            if !result.status.success() {
                return Err(format!(
                    "headless core test build failed: {}",
                    String::from_utf8_lossy(&result.stderr[..result.stderr.len().min(65_536)])
                ));
            }
            Ok((directory, output))
        })
        .as_ref()
        .map(|(_, p)| p.clone())
        .map_err(Clone::clone)
}
