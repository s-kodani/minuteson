//! アプリが保存先の直下に作る名前。作る側と、初期化で消す側がここを使う。
//! 直下に名前を足すときは、[`reset_removes_meeting`]・[`reset_removes_data`] か、
//! 初期化で消さない理由を添えた一覧に入れる。

pub use crate::root_lease::{DATABASE, LOCK_FILE, RESET_PENDING};

// 保存先（会議データ）の直下。
pub const DATABASE_WAL: &str = "meetings.sqlite3-wal";
pub const DATABASE_SHM: &str = "meetings.sqlite3-shm";
pub const DATABASE_JOURNAL: &str = "meetings.sqlite3-journal";
pub const DATABASE_FILES: [&str; 4] = [DATABASE, DATABASE_WAL, DATABASE_SHM, DATABASE_JOURNAL];
pub const SCRATCH_DATABASE: &str = ".mon-scratch.sqlite3";
pub const HANDOFF_DATABASE: &str = ".mon-handoff.sqlite3";
pub const MEETINGS: &str = "meetings";
pub const VOICES: &str = "voices";
pub const TEMP: &str = "temp";
pub const JOURNAL: &str = "journal";
/// 固定版の推論の実行ファイルの写し。アプリに同梱した元から作り直せる。
pub const INFERENCE_RUNTIMES: &str = "inference-runtimes";
pub const STAGE_PREFIX: &str = ".mon-stage-";
pub const DELETE_PREFIX: &str = ".mon-delete-";
/// 初期化そのものの作業領域。初期化の対象にしない。
pub const RESET_WORKSPACE_PREFIX: &str = ".mon-delete-reset-";

// アプリのデータフォルダーの直下。
pub const MODELS: &str = "models";
pub const MODEL_DOWNLOADS: &str = "model-downloads";
pub const CAPTURE_TESTS: &str = ".mon-capture-tests";
pub const CAPTURE_TESTS_WINDOWS: &str = ".mon-capture-tests-windows-v1";
/// ジョブの履歴。初期化では名前を動かさず、履歴の消去で中身を消す。
pub const JOB_HISTORY: &str = "job-history";

// 起動設定フォルダーの直下。
pub const READ_CACHE: &str = ".mon-read-cache";
pub const BOOTSTRAP_RECOVERY_PREFIX: &str = ".bootstrap-recovery-";
pub const RELOCATION_PREFIX: &str = ".relocation-";

/// SQLite が DB の隣に作る付随ファイルの名前。
pub fn sqlite_sidecars(database: &str) -> [String; 3] {
    ["-wal", "-shm", "-journal"].map(|suffix| format!("{database}{suffix}"))
}

/// 初期化で、保存先の直下から消す名前。
pub fn reset_removes_meeting(name: &str) -> bool {
    DATABASE_FILES.contains(&name)
        || [MEETINGS, VOICES, TEMP, JOURNAL, INFERENCE_RUNTIMES].contains(&name)
        || [SCRATCH_DATABASE, HANDOFF_DATABASE].iter().any(|database| {
            name == *database || sqlite_sidecars(database).iter().any(|file| file == name)
        })
        || name.starts_with(STAGE_PREFIX)
        || name.starts_with(DELETE_PREFIX) && !name.starts_with(RESET_WORKSPACE_PREFIX)
}

/// 初期化で、アプリのデータフォルダーの直下から消す名前。
pub fn reset_removes_data(name: &str) -> bool {
    [
        MODELS,
        MODEL_DOWNLOADS,
        CAPTURE_TESTS,
        CAPTURE_TESTS_WINDOWS,
    ]
    .contains(&name)
}

/// 初期化で、起動設定フォルダーの直下から消す名前。
pub fn reset_removes_config(name: &str) -> bool {
    name == READ_CACHE
        || name.starts_with(BOOTSTRAP_RECOVERY_PREFIX)
        || name.starts_with(RELOCATION_PREFIX)
}
