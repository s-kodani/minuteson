//! 利用者の取り消しで処理を止めたときの文言。作る側と判定する側が同じ定数を使い、片方だけを変えても
//! 取り消しが失敗と表示されないようにする。取り消しの最中に起きた別の失敗とは、文言で区別する。

pub const FILE_CHECK: &str = "ファイル照合を中断しました";
pub const AUDIO_FILE_CHECK: &str = "音声ファイルの照合を中断しました";
pub const RECORDED_AUDIO_CHECK: &str = "録音音声の照合を中断しました";
pub const FLAC: &str = "FLAC音声処理を中断しました";

pub const CAPTURE_TEST: &str = "録音前テストを取り消しました";
pub const CAPTURE_TEST_CHECK: &str = "テストの音声検証を取り消しました";

pub const IMPORT: &str = "音声取り込みを中断しました";
pub const IMPORT_SAVED_CHECK: &str = "取り込み保存の検証を停止しました";
pub const IMPORT_FORMAT_MIGRATION: &str = "取り込み形式の移行を停止しました";
pub const IMPORT_RECOVERY_CHECK: &str = "取り込み回復の検証を停止しました";
pub const ANALYSIS_STOP_WAIT: &str = "解析停止の待機を取り消しました";

/// 録音前テストの取り消しで返る文言か。
pub fn is_capture_test(error: &str) -> bool {
    matches!(
        error,
        CAPTURE_TEST | CAPTURE_TEST_CHECK | AUDIO_FILE_CHECK | RECORDED_AUDIO_CHECK | FLAC
    )
}
/// 音声の取り込みの取り消しで返る文言か。
pub fn is_import(error: &str) -> bool {
    matches!(
        error,
        IMPORT
            | ANALYSIS_STOP_WAIT
            | FILE_CHECK
            | AUDIO_FILE_CHECK
            | RECORDED_AUDIO_CHECK
            | FLAC
            | IMPORT_SAVED_CHECK
            | IMPORT_FORMAT_MIGRATION
            | IMPORT_RECOVERY_CHECK
    )
}
