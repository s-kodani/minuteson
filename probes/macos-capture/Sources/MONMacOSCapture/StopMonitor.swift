import Foundation

/// 停止要求（停止ファイル・親プロセスの消失）の確認結果を保持する。
///
/// 音声パケットごと（マイクと PC 音声で約 190 回/秒）に `stat` と `kill` を呼ぶと、音声の
/// リアルタイム経路にシステムコールが載る。制御ループ（100 ms ごと）が `refresh()` で
/// 確認し、パケットの経路は結果のフラグを読むだけにする。停止の検出は制御ループの周期
/// （100 ms）以内。一度停止を検出したら戻さない。制御ループの前後（開始・終了処理）では
/// 呼び出しごとに直接確認する。
final class StopMonitor: @unchecked Sendable {
  private let lock = NSLock()
  private let check: @Sendable () -> Bool
  private var stopped = false
  private var controlLoopActive = false

  /// `check` は、録音を続けてよければ true を返す。
  init(_ check: @escaping @Sendable () -> Bool) { self.check = check }

  func mayContinue() -> Bool {
    let (stopped, active) = lock.withLock { (self.stopped, controlLoopActive) }
    if stopped { return false }
    return active ? true : refresh()
  }

  /// 制御ループが 1 周ごとに呼ぶ。停止を検出したら以後は常に false。
  @discardableResult
  func refresh() -> Bool {
    if lock.withLock({ stopped }) { return false }
    let ok = check()
    if !ok { lock.withLock { stopped = true } }
    return ok
  }

  func controlLoopStarted() { lock.withLock { controlLoopActive = true } }
  func controlLoopEnded() { lock.withLock { controlLoopActive = false } }
}
