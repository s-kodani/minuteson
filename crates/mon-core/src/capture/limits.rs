pub const SAFE_INTEGER: u64 = 9_007_199_254_740_991;
pub const MAX_SEGMENTS: u32 = 32_768;
pub const MAX_ENTRY_BYTES: u64 = 65 * 1024;
pub const MAX_METADATA_BYTES: u64 = 32 * 1024 * 1024;
pub const TIP_RESERVE_BYTES: u64 = 1024;
pub const MAX_CLOCK_MAPS: u64 = 65_536;
pub const MAX_PENDING_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_PENDING_NANOSECONDS: u64 = 20_000_000_000;
pub const MAX_PENDING_PACKETS: u32 = 4096;
// Acquisition stays small and drains independently of storage. Compact PCM
// waiting for a durable receipt may absorb two minutes of storage latency.
pub const MAX_STORAGE_PENDING_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_STORAGE_PENDING_NANOSECONDS: u64 = 120_000_000_000;
pub const MAX_STORAGE_PENDING_JOBS: u32 = 4096;
pub const ACQUISITION_TIMEOUT_NANOSECONDS: u64 = 5_000_000_000;
pub const RETRY_NANOSECONDS: u64 = 1_000_000_000;
// 両 OS の録音ヘルパーが使う値。ヘルパーは `mon_capture_limit` で読み、書き写さない。
/// 1回の無音で変換器を続ける長さの上限。超える場合は変換器を終了して作り直す。
pub const MAX_SILENCE_NANOSECONDS: u64 = 16_000_000_000;
/// 入力を受け付けないまま、無音かどうかを確かめて位置を進め始めるまで。
pub const INPUT_STALL_NANOSECONDS: u64 = 750_000_000;
/// 無音の位置を進めるときに、現在の時刻より手前に残す幅。
pub const MIX_LATENCY_NANOSECONDS: u64 = 250_000_000;
/// 再生中と示されたまま受け付けがないとき、無音とみなすまで。
pub const PLAYING_OVERRIDE_NANOSECONDS: u64 = 5_000_000_000;
/// マイクの PCM が途絶えたと判定するまで。
pub const PCM_TIMEOUT_NANOSECONDS: u64 = 3_000_000_000;
/// 確定する1ブロックの大きさ（16 kHz のフレーム。約4秒）。
pub const CHECKPOINT_FRAMES: u64 = 64_000;
/// 入力レベルの1行の上限（改行を含む）。
pub const MAX_LEVEL_LINE_BYTES: u64 = 16 * 1024;
/// PC 音声の入力レベルを無音とするのは、合成処理の無音範囲が直近のこの時間に届き、
pub const QUIET_RANGE_NANOSECONDS: u64 = 1_000_000_000;
/// かつ直近のこの時間に測定値がないとき。
pub const QUIET_MEASUREMENT_NANOSECONDS: u64 = 500_000_000;

/// Test before creating the next receipt or advertising its prefix. Reserved
/// bytes keep the terminal tip update within the same reader budget.
pub fn permits_commit(
    segments: u32,
    metadata: u64,
    maps: u64,
    next_bytes: u64,
    next_maps: u64,
) -> bool {
    segments < MAX_SEGMENTS
        && next_bytes > 0
        && next_bytes <= MAX_ENTRY_BYTES
        && metadata
            .checked_add(next_bytes)
            .is_some_and(|n| n <= MAX_METADATA_BYTES - TIP_RESERVE_BYTES)
        && next_maps > 0
        && maps
            .checked_add(next_maps)
            .is_some_and(|n| n <= MAX_CLOCK_MAPS)
}

pub fn permits_pending(
    bytes: u64,
    nanoseconds: u64,
    packets: u32,
    next_bytes: u64,
    next_nanoseconds: u64,
) -> bool {
    packets < MAX_PENDING_PACKETS
        && bytes
            .checked_add(next_bytes)
            .is_some_and(|n| n <= MAX_PENDING_BYTES)
        && nanoseconds
            .checked_add(next_nanoseconds)
            .is_some_and(|n| n <= MAX_PENDING_NANOSECONDS)
}

/// Includes the active assembler and in-flight IO. Popping a job must not
/// release its reservation: only the durable tip commits its audio.
pub fn permits_storage_pending(
    bytes: u64,
    nanoseconds: u64,
    jobs: u32,
    next_bytes: u64,
    next_nanoseconds: u64,
) -> bool {
    jobs < MAX_STORAGE_PENDING_JOBS
        && bytes
            .checked_add(next_bytes)
            .is_some_and(|n| n <= MAX_STORAGE_PENDING_BYTES)
        && nanoseconds
            .checked_add(next_nanoseconds)
            .is_some_and(|n| n <= MAX_STORAGE_PENDING_NANOSECONDS)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_storage_can_absorb_100_seconds_but_never_exceed_two_minutes() {
        // Both mono PCM16 inputs fit in the shared byte limit. Duration is
        // checked per lane, independently of the larger byte allowance.
        assert!(permits_storage_pending(
            2 * 100 * 32_000,
            100_000_000_000,
            50,
            128_068,
            4_000_000_000
        ));
        assert!(permits_storage_pending(
            MAX_STORAGE_PENDING_BYTES - 1,
            MAX_STORAGE_PENDING_NANOSECONDS - 1,
            MAX_STORAGE_PENDING_JOBS - 1,
            1,
            1
        ));
        for (bytes, time, jobs, next_bytes, next_time) in [
            (MAX_STORAGE_PENDING_BYTES, 0, 0, 1, 0),
            (0, MAX_STORAGE_PENDING_NANOSECONDS, 0, 0, 1),
            (0, 0, MAX_STORAGE_PENDING_JOBS, 0, 0),
            (u64::MAX, 0, 0, 1, 0),
            (0, u64::MAX, 0, 0, 1),
        ] {
            assert!(!permits_storage_pending(
                bytes, time, jobs, next_bytes, next_time
            ));
        }
        assert!(!permits_pending(0, 100_000_000_000, 0, 1, 1));
    }
    #[test]
    fn commit_boundaries_reject_before_prefix_changes() {
        assert!(permits_commit(
            MAX_SEGMENTS - 1,
            MAX_METADATA_BYTES - TIP_RESERVE_BYTES - 1,
            MAX_CLOCK_MAPS - 1,
            1,
            1
        ));
        assert!(!permits_commit(MAX_SEGMENTS, 0, 0, 1, 1));
        assert!(!permits_commit(
            0,
            MAX_METADATA_BYTES - TIP_RESERVE_BYTES,
            0,
            1,
            1
        ));
        assert!(!permits_commit(0, 0, MAX_CLOCK_MAPS, 1, 1));
        assert!(!permits_commit(0, u64::MAX, 0, 1, 1));
        assert!(!permits_commit(0, 0, 0, MAX_ENTRY_BYTES + 1, 1));
    }
    #[test]
    fn pending_budget_has_independent_byte_time_and_packet_limits() {
        assert!(permits_pending(
            MAX_PENDING_BYTES - 1,
            MAX_PENDING_NANOSECONDS - 1,
            MAX_PENDING_PACKETS - 1,
            1,
            1
        ));
        assert!(!permits_pending(MAX_PENDING_BYTES, 0, 0, 1, 1));
        assert!(!permits_pending(0, MAX_PENDING_NANOSECONDS, 0, 1, 1));
        assert!(!permits_pending(0, 0, MAX_PENDING_PACKETS, 1, 1));
        assert!(!permits_pending(u64::MAX, 0, 0, 1, 1));
    }
}
