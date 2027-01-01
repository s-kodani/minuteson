import AVFoundation
import CoreMedia

/// マイクの保存先。製品は共通 WAV（`RawRecordingSegments`）、`--duration` の計測は
/// 連続 CAF（`ContinuousMicrophoneFile`）。`stats` を受け取る操作は録音側の lock の内側で呼ぶ。
protocol MicrophoneTrackWriter: AnyObject, Sendable {
  var clockCapacity: Int { get }
  /// 保存先だけが知る失敗。`TrackStats.captureFailure` より先に扱う。
  var failureDetail: String? { get }
  /// 取得の準備ごとに、入力の形式を保存先へ確定する。
  func prepare(_ format: AVAudioFormat, stats: inout TrackStats) throws
  /// `processingFormat` は取得の準備で確定した入力の形式。
  func write(
    _ buffer: AVAudioPCMBuffer, at when: AVAudioTime, observation: CaptureClockObservation?,
    sourceFrameOffset: Int64, sourceEpoch: UInt64, processingFormat: AVAudioFormat,
    stats: inout TrackStats
  ) throws
  @discardableResult
  func observeUnreceived(at now: Int64, evidence: UnreceivedEvidence) -> Bool
  /// 取得の停止後、保存を閉じずに区切りをつける。
  func retireSource() throws
  /// 取得を閉じた直後に呼ぶ。
  func closeAcquisition(stats: inout TrackStats)
  func finish() throws
  func applyingSavedAudio(to stats: TrackStats) -> TrackStats
}

/// 保存先が、確定した形式と違う入力を受け付けなかった。取り直さない録音では失敗にする。
struct MicrophoneFormatRejection: Error { let detail: String }

extension RawRecordingSegments: MicrophoneTrackWriter {
  var clockCapacity: Int { CapturedClockMap.maximumTrackSegments }

  func prepare(_ format: AVAudioFormat, stats: inout TrackStats) throws {
    stats.sampleRate = format.sampleRate
    stats.channels = format.channelCount
  }

  func write(
    _ buffer: AVAudioPCMBuffer, at when: AVAudioTime, observation: CaptureClockObservation?,
    sourceFrameOffset: Int64, sourceEpoch: UInt64, processingFormat: AVAudioFormat,
    stats: inout TrackStats
  ) throws {
    guard stats.acceptsMicrophonePCM(buffer, at: when, processingFormat: processingFormat) else {
      throw CaptureInputFault.invalidFormat
    }
    var sourceFrame: Int64?
    if when.isSampleTimeValid {
      let (frame, overflow) = when.sampleTime.addingReportingOverflow(sourceFrameOffset)
      guard !overflow else { throw CaptureInputFault.sourceCounter }
      sourceFrame = frame
    }
    try enqueue(
      buffer, observation: observation, sourceFrame: sourceFrame, sourceEpoch: sourceEpoch)
  }

  func closeAcquisition(stats: inout TrackStats) {}
}

/// PC 音声の保存先の操作。`SystemPCMWriter` が共通 WAV、`ContinuousSystemFile` が計測の連続 CAF。
protocol SystemTrackWriter: AnyObject, Sendable {
  var lock: NSLock { get }
  /// `lock` を保持して読み書きする。
  var savedStats: TrackStats { get set }
  var stats: TrackStats { get }
  var ready: Bool { get }
  @discardableResult
  func observeUnreceived(at now: Int64, evidence: UnreceivedEvidence) -> Bool
  func retireSource() throws
  func append(
    _ sample: CMSampleBuffer, observation: CaptureClockObservation?, sourceEpoch: UInt64,
    levelsEnabled: Bool, receivedAt: Int64?, continuesQuiet: Bool
  ) throws
  func finish(allowUnreceivedAudio: Bool) async throws
}

enum SystemAppendError: Error { case formatChanged }

extension SystemTrackWriter {
  // Test-window limits use native frames before the normalized public view.
  var acquiredFrames: Int64 { lock.withLock { savedStats.frames } }
  func invalidateLevels() { lock.withLock { savedStats.inputLevel.invalidate() } }
  func recordFailure(_ error: Error? = nil) {
    lock.withLock {
      savedStats.appendFailures += 1
      if let error { savedStats.retainCaptureFailure(error) }
      savedStats.inputLevel.invalidate()
    }
  }
  func retainFailure(_ error: Error) {
    lock.withLock { savedStats.retainCaptureFailure(error) }
  }
}
