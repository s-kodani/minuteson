import Foundation

/// 状態ファイル（`input-status.json`・`input-journal-status.json`）の書換えを、内容が変わった
/// ときと、一定時間ごとの heartbeat だけにする。
///
/// 以前は 100 ms ごとに毎回、原子的な置換（作成・書込み・fsync・rename）をしていた。
/// アプリは「状態の年齢」（ファイルの更新時刻からの経過）が `FRESH_MS`（1 秒）を超えると接続を
/// 確認できないものとして扱うため、heartbeat はそれより十分短い 500 ms にする。変化は
/// 次の 100 ms の周期で必ず書く（変化の取りこぼしと、速い切断→復帰の履歴は、内容に含まれる）。
struct PublicationGate<Value: Equatable> {
  /// heartbeat の間隔。アプリの `FRESH_MS`（1,000 ms）より短くする。
  static var heartbeatNanoseconds: UInt64 { 500_000_000 }

  private var last: (value: Value, at: UInt64)?
  private let heartbeat: UInt64

  init(heartbeatNanoseconds: UInt64 = Self.heartbeatNanoseconds) {
    heartbeat = heartbeatNanoseconds
  }

  /// 書くべきか。書込みに成功したら `published(_:at:)` を呼ぶ（失敗したら次の周期で再度書く）。
  func shouldPublish(_ value: Value, at now: UInt64) -> Bool {
    guard let last else { return true }
    return last.value != value || now &- last.at >= heartbeat
  }

  mutating func published(_ value: Value, at now: UInt64) { last = (value, now) }
}

extension InputStatusReport {
  /// 版（revision）を除いた内容。`PublicationGate` が変化を判定する。
  struct Content: Equatable {
    let microphone: MicrophoneRecovery.Status
    let system: SystemAudioRecovery.Status?
    let microphoneHistory: InputEventHistory
    let systemHistory: InputEventHistory?
  }
  var content: Content {
    Content(
      microphone: microphone, system: system, microphoneHistory: microphoneHistory,
      systemHistory: systemHistory)
  }
}

/// 複数のスレッドから呼べる `PublicationGate`。`publish` が成功したときだけ内容を記録する。
final class GatedPublisher<Value: Equatable & Sendable>: @unchecked Sendable {
  private let lock = NSLock()
  private var gate = PublicationGate<Value>()
  private let now: @Sendable () -> UInt64

  init(now: @escaping @Sendable () -> UInt64 = { DispatchTime.now().uptimeNanoseconds }) {
    self.now = now
  }

  /// 内容が変わったか heartbeat の時間が過ぎたときだけ `write` を呼ぶ。書けなければ次回も試す。
  func publish(_ value: Value, write: (Value) throws -> Void) {
    let at = now()
    guard lock.withLock({ gate.shouldPublish(value, at: at) }) else { return }
    guard (try? write(value)) != nil else { return }
    lock.withLock { gate.published(value, at: at) }
  }
}
