import AVFoundation
import CoreMedia
import Darwin
import Foundation
import MONCaptureCore

// Telemetry is deliberately excluded from the saved recording manifest.
// A received PCM window is not evidence of durable CAF storage.
struct InputLevelTrack: Encodable {
  let state: String
  let windowFrames: Int?
  let ageMs: Int64?
  let rms: Double?
  let peak: Double?

  enum CodingKeys: String, CodingKey { case state, windowFrames, ageMs, rms, peak }
  func encode(to encoder: Encoder) throws {
    var c = encoder.container(keyedBy: CodingKeys.self)
    try c.encode(state, forKey: .state)
    try c.encode(windowFrames, forKey: .windowFrames)
    try c.encode(ageMs, forKey: .ageMs)
    try c.encode(rms, forKey: .rms)
    try c.encode(peak, forKey: .peak)
  }
  static func unknown(_ state: String) -> Self {
    Self(state: state, windowFrames: nil, ageMs: nil, rms: nil, peak: nil)
  }
  /// PC 音声の取得は正常で、再生がないため音声が届いていない。
  static let quiet = unknown("quiet")

  /// 発行時点で PC 音声の取得が接続中で、直近500ミリ秒の測定値がなく、合成処理の無音範囲が
  /// 直近1秒に届いていれば quiet にする。取得し直した後の unavailable も対象にする。
  /// 画面は1秒で測定値を古いと判断するため、それより先に quiet を届ける。
  /// 切断直後は直前の無音範囲がまだ新しいため、接続中の条件で除く。
  /// 波形がない場合（5秒テストと時刻原点の確定前）は元の値のままにする。
  static func system(
    _ track: InputLevelTrack, snapshot: MonWaveformSnapshot?, nowNanoseconds: Int64,
    connected: Bool
  ) -> InputLevelTrack {
    let recent: Bool =
      track.state == "measured"
      && track.ageMs.map { $0 <= CaptureCore.quietMeasurementMilliseconds } == true
    guard connected, !recent, let snapshot, snapshot.available, snapshot.has_quiet,
      snapshot.quiet_through_ns >= nowNanoseconds - CaptureCore.quietRangeNanoseconds
    else { return track }
    return .quiet
  }
}

struct PCMInputLevel {
  private var sampledAtNs: Int64?
  private var frames: Int?
  private var rms: Double?
  private var peak: Double?
  private var invalid = false

  static func nowNanoseconds() -> Int64? {
    var info = mach_timebase_info_data_t()
    guard mach_timebase_info(&info) == KERN_SUCCESS else { return nil }
    return try? MachTimeUnits(numerator: info.numer, denominator: info.denom)
      .nanoseconds(mach_continuous_time())
  }

  mutating func receive(_ buffer: AVAudioPCMBuffer, at nanoseconds: Int64?) {
    let count = Int(buffer.frameLength)
    let channels = Int(buffer.format.channelCount)
    guard let nanoseconds, nanoseconds >= 0, count > 0, count <= 1_000_000,
      channels > 0, channels <= 8,
      sampledAtNs.map({ nanoseconds >= $0 }) ?? true
    else {
      invalidate()
      return
    }
    var sum = 0.0
    var maximum = 0.0
    let interleaved = buffer.format.isInterleaved
    let stride = interleaved ? channels : 1
    func accumulate<T: BinaryFloatingPoint>(_ data: UnsafePointer<UnsafeMutablePointer<T>>) -> Bool
    {
      for channel in 0..<channels {
        let values = data[interleaved ? 0 : channel]
        for frame in 0..<count {
          let value = Double(values[frame * stride + (interleaved ? channel : 0)])
          guard value.isFinite, abs(value) <= 16 else { return false }
          sum += value * value
          maximum = max(maximum, abs(value))
        }
      }
      return true
    }
    func integers<T: FixedWidthInteger>(
      _ data: UnsafePointer<UnsafeMutablePointer<T>>, fullScale: Double
    ) {
      for channel in 0..<channels {
        let values = data[interleaved ? 0 : channel]
        for frame in 0..<count {
          let value = Double(values[frame * stride + (interleaved ? channel : 0)]) / fullScale
          sum += value * value
          maximum = max(maximum, abs(value))
        }
      }
    }
    switch buffer.format.commonFormat {
    case .pcmFormatFloat32:
      guard let data = buffer.floatChannelData, accumulate(data) else {
        invalidate()
        return
      }
    case .pcmFormatInt16:
      guard let data = buffer.int16ChannelData else {
        invalidate()
        return
      }
      integers(data, fullScale: 32768)
    case .pcmFormatInt32:
      guard let data = buffer.int32ChannelData else {
        invalidate()
        return
      }
      integers(data, fullScale: 2_147_483_648)
    default:
      invalidate()
      return
    }
    sampledAtNs = nanoseconds
    frames = count
    peak = maximum
    // Include every channel independently. Anti-phase stereo must not cancel.
    rms = min(maximum, sqrt(sum / Double(count * channels)))
    invalid = false
  }

  mutating func receive(_ sample: CMSampleBuffer, at nanoseconds: Int64?) {
    guard sample.isValid, sample.numSamples > 0, sample.numSamples <= 1_000_000,
      let description = sample.formatDescription,
      let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(description)?.pointee,
      asbd.mFormatID == kAudioFormatLinearPCM, asbd.mSampleRate.isFinite,
      (8000...384000).contains(asbd.mSampleRate), (1...8).contains(asbd.mChannelsPerFrame)
    else {
      invalidate()
      return
    }
    let format = AVAudioFormat(cmAudioFormatDescription: description)
    guard
      format.channelCount > 0, format.channelCount <= 8,
      let buffer = AVAudioPCMBuffer(
        pcmFormat: format, frameCapacity: AVAudioFrameCount(sample.numSamples))
    else {
      invalidate()
      return
    }
    buffer.frameLength = AVAudioFrameCount(sample.numSamples)
    guard
      CMSampleBufferCopyPCMDataIntoAudioBufferList(
        sample, at: 0, frameCount: Int32(sample.numSamples),
        into: buffer.mutableAudioBufferList) == noErr
    else {
      invalidate()
      return
    }
    receive(buffer, at: nanoseconds)
  }

  mutating func invalidate() { invalid = true }
  func snapshot(at now: Int64?) -> InputLevelTrack {
    if invalid { return .unknown("unavailable") }
    guard let sampledAtNs else { return .unknown("waiting") }
    guard let now, now >= sampledAtNs else { return .unknown("unavailable") }
    let elapsed = now - sampledAtNs
    return InputLevelTrack(
      state: "measured", windowFrames: frames,
      ageMs: elapsed / 1_000_000 + (elapsed % 1_000_000 == 0 ? 0 : 1),
      rms: rms, peak: peak)
  }
}

struct InputLevelReport: Encodable {
  let schemaVersion = 2
  let ownerId: String
  let revision: Int64
  let microphone: InputLevelTrack
  let system: InputLevelTrack
  let waveform: WaveformReport?
  /// 公開済みの WAV の確定記録の数（`single-wav.json` の `checkpoints` と同じ値）。確定記録と
  /// `single-wav.json` を公開し終えた後の値で、減らない。アプリは増えたときだけ書込みを照合する。
  /// 単一 WAV の録音（wav-v1）の行にだけ入れ、5 秒テストや CAF の録音では鍵を出さない。
  var checkpoints: UInt32? = nil

  enum CodingKeys: String, CodingKey {
    case schemaVersion, ownerId, revision, microphone, system, waveform, checkpoints
  }
  func encode(to encoder: Encoder) throws {
    var c = encoder.container(keyedBy: CodingKeys.self)
    try c.encode(schemaVersion, forKey: .schemaVersion)
    try c.encode(ownerId, forKey: .ownerId)
    try c.encode(revision, forKey: .revision)
    try c.encode(microphone, forKey: .microphone)
    try c.encode(system, forKey: .system)
    // 読み取り側は鍵を必須にするため、波形がなくても null を出す。
    try c.encode(waveform, forKey: .waveform)
    try c.encodeIfPresent(checkpoints, forKey: .checkpoints)
  }

  static func validOwner(_ value: String) -> Bool {
    CaptureCore.validOwner(value)
  }

  /// JSON Lines の 1 行（本文＋改行）。以前の `input-levels.json` と同じ本文で、
  /// 改行を含めて `LevelLineWriter.lineLimit` 未満でなければならない。
  func line(limit: Int = LevelLineWriter.lineLimit) throws -> Data {
    guard Self.validOwner(ownerId), revision > 0, revision <= 9_007_199_254_740_991 else {
      throw ProbeError.capture("input level report owner or revision is invalid")
    }
    var data = try JSONEncoder().encode(self)
    guard !data.contains(0x0A) else {
      throw ProbeError.capture("input level report contains a newline")
    }
    data.append(0x0A)
    guard data.count < limit else { throw LevelLineWriter.Oversized() }
    return data
  }
}
