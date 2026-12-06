use std::{
    hash::{DefaultHasher, Hash, Hasher},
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

const RUSTC_ARGUMENTS: [&str; 5] = [
    "--edition=2021",
    "-C",
    "opt-level=1",
    "-C",
    "debug-assertions=yes",
];

/// 実行ファイルを変える入力（rustc の版と引数、libc、guard のソース）から作る名前。
fn executable_name(libc: &Path, sources: &Path) -> Result<String, String> {
    let version = Command::new("rustc")
        .arg("-vV")
        .output()
        .map_err(|e| e.to_string())?;
    if !version.status.success() {
        return Err("rustc version is unavailable".into());
    }
    let mut key = DefaultHasher::new();
    version.stdout.hash(&mut key);
    RUSTC_ARGUMENTS.hash(&mut key);
    libc.hash(&mut key);
    for source in ["guard_harness.rs", "guard_core.rs"] {
        std::fs::read(sources.join(source))
            .map_err(|e| e.to_string())?
            .hash(&mut key);
    }
    Ok(format!("mon-owned-engine-guard-{:016x}", key.finish()))
}

// Compile the exact production headless core, without a test harness's stdout
// banner or any Tauri/UI startup. No model/device is loaded.
fn build() -> Result<PathBuf, String> {
    let test_binary = std::env::current_exe().map_err(|e| e.to_string())?;
    let libc = libc_artifact(&test_binary)?;
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/local_engine");
    // CARGO_TARGET_TMPDIR は統合テストとベンチにしか渡らないため、テストの実行ファイルと
    // 同じ Cargo の出力先に置き、テストごとの別プロセス（nextest）でも使い回す。
    let directory = test_binary.parent().ok_or("test binary has no parent")?;
    let executable = directory.join(executable_name(&libc, &sources)?);
    if executable.is_file() {
        return Ok(executable);
    }
    // 別名のフォルダーで作ってから rename する。複数のプロセスが同時に作っても、
    // 公開する名前には完成した実行ファイルだけが現れる。
    let staging = tempfile::Builder::new()
        .prefix(".mon-owned-engine-guard-")
        .tempdir_in(directory)
        .map_err(|e| e.to_string())?;
    let output = staging.path().join("guard");
    let result = Command::new("rustc")
        .args(RUSTC_ARGUMENTS)
        .arg("--extern")
        .arg(format!("libc={}", libc.display()))
        .arg(sources.join("guard_harness.rs"))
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
    match std::fs::rename(&output, &executable) {
        // 先に公開されていれば同じ入力の実行ファイルなので、そのまま使う。
        Err(error) if !executable.is_file() => Err(error.to_string()),
        _ => Ok(executable),
    }
}

pub(super) fn executable() -> Result<PathBuf, String> {
    static BINARY: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    BINARY.get_or_init(build).clone()
}
