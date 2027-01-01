import Foundation
import MONCaptureCore

/// 1入力の確定済み区間。要素は最大振幅の千分率、-1（無音、PC 音声だけ）、nil（空白）。
struct WaveformLane: Encodable {
  let firstBin: UInt64
  let bins: [Int?]
}

/// `input-levels.json` の波形。区間は保存用 WAV の合成処理が集計したものを写すだけで、
/// 録音側では作らない。
struct WaveformReport: Encodable {
  let binMs: Int = CaptureCore.waveformBinMilliseconds
  /// 合成処理の時刻原点から発行時点までの経過ミリ秒。
  let elapsedMs: Int64
  let microphone: WaveformLane
  let system: WaveformLane

  /// 時刻原点が確定するまでは nil。
  static func make(_ s: MonWaveformSnapshot, nowNanoseconds: Int64) -> WaveformReport? {
    guard s.available else { return nil }
    let count: Int = min(Int(s.count), CaptureCore.waveformBins)
    func lane<Values>(_ values: Values, lowest: Int16) -> WaveformLane {
      let bins = withUnsafeBytes(of: values) { bytes in
        bytes.bindMemory(to: Int16.self).prefix(count).map { $0 >= lowest ? Int($0) : nil }
      }
      return WaveformLane(firstBin: count == 0 ? 0 : s.first_bin, bins: bins)
    }
    // 合成処理は少し先の時刻の音声を受け付けるため、原点が発行時点より後でも 0 にする。
    let (elapsed, overflow) = nowNanoseconds.subtractingReportingOverflow(s.origin_ns)
    return WaveformReport(
      elapsedMs: overflow ? 0 : max(0, elapsed / 1_000_000),
      microphone: lane(s.microphone, lowest: 0), system: lane(s.system, lowest: -1))
  }
}
