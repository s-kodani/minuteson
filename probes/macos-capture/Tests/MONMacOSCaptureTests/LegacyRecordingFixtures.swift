import AVFoundation
import CoreMedia
import CryptoKit
import Foundation
import MONCaptureCore
import XCTest

@testable import MONMacOSCapture

/// 以前の版が保存した録音の形（区間ごとの CAF と受領記録、schema 4 の manifest）を作る。
/// 製品はこの形で書かない。Rust の読み込み側の試験の材料にする。
struct LegacyRawStatus: Encodable {
  var schemaVersion = 2
  let ownerId: String
  let lane: String
  let sealedSegments: Int
  let sealedFrames: Int64
  let lastEntrySHA256: String?
  let producerClosed: Bool
  var failure: String? = nil
}

/// 区間の受領記録の連なりを、共通の Rust の判定で進める。
private struct LegacyPrefix {
  private(set) var value = mon_capture_prefix_empty()
  var segments: Int { Int(value.segments) }
  var frames: Int64 { Int64(value.frames) }
  var hash: String? {
    var input = value
    var bytes = [UInt8](repeating: 0, count: 64)
    let valid = bytes.withUnsafeMutableBufferPointer {
      mon_capture_prefix_hash(&input, $0.baseAddress, $0.count)
    }
    return valid ? String(bytes: bytes, encoding: .utf8) : nil
  }
  mutating func extend(_ receipt: Data) throws {
    var input = value
    var next = mon_capture_prefix_empty()
    var tip = [UInt8](repeating: 0, count: 1024)
    let count = receipt.withUnsafeBytes { bytes in
      tip.withUnsafeMutableBufferPointer { output in
        mon_capture_prepare_commit(
          &input, bytes.bindMemory(to: UInt8.self).baseAddress,
          bytes.count, &next, output.baseAddress, output.count)
      }
    }
    guard count > 0 else { throw ProbeError.capture("legacy receipt does not extend the prefix") }
    value = next
  }
  func tip(owner: String, lane: String) throws -> Data {
    var input = value
    var tip = [UInt8](repeating: 0, count: 1024)
    let count = Array(owner.utf8).withUnsafeBufferPointer { owner in
      Array(lane.utf8).withUnsafeBufferPointer { lane in
        tip.withUnsafeMutableBufferPointer { output in
          mon_capture_prefix_tip(
            &input, owner.baseAddress, owner.count,
            lane.baseAddress, lane.count, true, output.baseAddress, output.count)
        }
      }
    }
    guard count > 0 else { throw ProbeError.capture("legacy prefix identity is invalid") }
    return Data(tip.prefix(count))
  }
}

final class LegacySegmentedTrack {
  /// 1 区間の時刻の対応は 128 件まで。受け付けた塊ごとに最大 1 件増える。
  static let maximumClockSegments = 128
  private struct Endpoints: Encodable {
    let startNanoseconds: Int64
    let endNanoseconds: Int64
  }
  private struct Entry: Encodable {
    let schemaVersion = 3
    let sampleEncoding = "pcm16"
    let ownerId: String
    let lane: String
    let sequence: Int
    let audioName: String
    let sourceFrameStart: Int64
    let frames: Int64
    let sampleRate: Int64
    let channels: Int
    let captureOriginNanoseconds: Int64
    let clockSegments: [CapturedClockSegment]
    let clockNanoseconds: [Endpoints]
    let audioBytes: Int64
    let audioSHA256: String
    let previousEntrySHA256: String?
  }
  private struct Segment {
    let origin: Int64
    var pcm = Data()
    var frames: Int64 = 0
    var timing: CaptureTrackTiming
    // 対応の区切りになるフレーム位置の、実時刻。
    var starts: [Int64: Int64] = [:]
    var ends: [Int64: Int64] = [:]
    var lastEnd: Int64?
  }

  private let root: URL
  private let owner: String
  private let lane: String
  private let rebasing: Bool
  private var alignment = CapturePCMAlignment()
  private var converter: VoicePCM?
  private var sourceCaptureEnd: Int64?
  private var compactCaptureEnd: Int64?
  private var epoch: UInt64 = 0
  private var prefix = LegacyPrefix()
  private var segment: Segment?
  private var stats = TrackStats()

  init(root: URL, owner: String, lane: String, rebasing: Bool = false) {
    self.root = root
    self.owner = owner
    self.lane = lane
    self.rebasing = rebasing
    stats.clockCapacity = CapturedClockMap.maximumTrackSegments
  }

  func append(_ sample: CMSampleBuffer, observation: CaptureClockObservation) throws {
    guard case .timestamp(let observed) = observation else {
      throw ProbeError.capture("legacy fixture requires a measured clock")
    }
    let buffer = try CaptureInputFault.copy(sample)
    let rate = UInt32(buffer.format.sampleRate)
    let frames = Int64(buffer.frameLength)
    let duration = frames * 1_000_000_000 / Int64(rate)
    let start =
      try rebasing ? alignment.projectedStart(observed, sourceEpoch: 0) : observed
    if converter != nil, let end = sourceCaptureEnd,
      start > end + (1_000_000_000 + Int64(rate) - 1) / Int64(rate)
    {
      try flushConverter()
      epoch += 1
    }
    if converter == nil {
      converter = try VoicePCM(rate: rate, channels: buffer.format.channelCount)
    }
    let mapped =
      try rebasing
      ? alignment.map(
        start: observed, duration: duration, frames: frames, sourceEpoch: 0,
        emittedThrough: compactCaptureEnd) : (start: start, end: start + duration)
    sourceCaptureEnd = mapped.end
    stats.callbackCount += 1
    try converter?.push(
      try VoicePCM.interleaved(buffer), start: mapped.start, end: mapped.end
    ) { [self] pcm, start, end in try save(pcm, start: start, end: end) }
  }

  private func flushConverter() throws {
    try converter?.finish { [self] pcm, start, end in try save(pcm, start: start, end: end) }
    converter = nil
  }

  private func save(_ pcm: [Int16], start: Int64, end: Int64) throws {
    guard !pcm.isEmpty else { return }
    let frames = Int64(pcm.count)
    if let current = segment,
      try current.frames + frames > Int64(CaptureCore.checkpointFrames) || full(current)
    {
      try seal()
    }
    var current =
      try segment
      ?? Segment(
        origin: start,
        timing: CaptureTrackTiming(
          sampleRate: 16000, maximumSegments: Self.maximumClockSegments))
    try current.timing.recordSaved(
      frames: frames, observation: .timestamp(start), sourceFrame: nil, sourceEpoch: epoch,
      captureEndNanoseconds: end)
    // 連続している塊の境目は次の塊の開始、空いた境目は前の塊の終わりになる。
    if current.lastEnd.map({ start - $0 <= 62_500 }) ?? true {
      current.ends[current.frames] = start
    }
    current.starts[current.frames] = start
    current.ends[current.frames + frames] = end
    current.lastEnd = end
    pcm.withUnsafeBytes { current.pcm.append(contentsOf: $0) }
    current.frames += frames
    segment = current
    if stats.timing == nil {
      stats.timing = try CaptureTrackTiming(
        sampleRate: 16000, maximumSegments: CapturedClockMap.maximumTrackSegments)
    }
    try stats.timing?.recordSaved(
      frames: frames, observation: .timestamp(start), sourceFrame: nil, sourceEpoch: epoch,
      captureEndNanoseconds: end)
    stats.frames += frames
    stats.sampleRate = 16000
    stats.channels = 1
    compactCaptureEnd = end
  }

  /// 時刻の対応が上限へ近づいた区間は、次の塊を足す前に閉じる。
  private func full(_ segment: Segment) throws -> Bool {
    var timing = segment.timing
    let maps = try timing.finish(
      originNanoseconds: segment.origin, expectedFrames: segment.frames)
    return maps.count > Self.maximumClockSegments - 2
  }

  private func seal() throws {
    guard var current = segment else { return }
    segment = nil
    let maps = try current.timing.finish(
      originNanoseconds: current.origin, expectedFrames: current.frames)
    var header = [UInt8](repeating: 0, count: 68)
    let count = header.withUnsafeMutableBufferPointer {
      mon_voice_caf_header(UInt64(current.frames), $0.baseAddress, $0.count)
    }
    XCTAssertEqual(count, 68)
    let audio = Data(header) + current.pcm
    let sequence = prefix.segments + 1
    let name = String(format: "raw-%@-%08d.caf", lane, sequence)
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.sortedKeys]
    let entry = try encoder.encode(
      Entry(
        ownerId: owner, lane: lane, sequence: sequence, audioName: name,
        sourceFrameStart: prefix.frames, frames: current.frames, sampleRate: 16000, channels: 1,
        captureOriginNanoseconds: current.origin, clockSegments: maps,
        clockNanoseconds: maps.map {
          Endpoints(
            startNanoseconds: try XCTUnwrap(current.starts[$0.sourceFrameStart]),
            endNanoseconds: try XCTUnwrap(current.ends[$0.sourceFrameEnd]))
        },
        audioBytes: Int64(audio.count),
        audioSHA256: SHA256.hash(data: audio).map { String(format: "%02x", $0) }.joined(),
        previousEntrySHA256: prefix.hash))
    try prefix.extend(entry)
    try write(audio, name: name)
    try write(entry, name: String(format: "raw-%@-%08d.json", lane, sequence))
  }

  private func write(_ data: Data, name: String) throws {
    let path = root.appendingPathComponent(name).path
    XCTAssertFalse(FileManager.default.fileExists(atPath: path))
    XCTAssertTrue(
      FileManager.default.createFile(
        atPath: path, contents: data, attributes: [.posixPermissions: 0o600]))
  }

  /// 残りを書き出して閉じる。`TrackStats` は以前の版の保存直後と同じ内容。
  func finish() throws -> (stats: TrackStats, raw: LegacyRawStatus) {
    try flushConverter()
    try seal()
    try write(try prefix.tip(owner: owner, lane: lane), name: "raw-\(lane).json")
    var result = stats
    result.clockAlignment = alignment.diagnostics
    return (
      result,
      LegacyRawStatus(
        ownerId: owner, lane: lane, sealedSegments: prefix.segments, sealedFrames: prefix.frames,
        lastEntrySHA256: prefix.hash, producerClosed: true)
    )
  }
}

/// 以前の版の録音の manifest。区間の記録は入力ごとの `rawSegments` に入る。
func legacyManifestData(_ manifest: Manifest, microphone: LegacyRawStatus, system: LegacyRawStatus)
  throws -> Data
{
  // schema 5 と同じ大きさの上限で符号化してから、以前の形へ直す。
  var large = manifest
  large.schemaVersion = 5
  var object = try XCTUnwrap(
    JSONSerialization.jsonObject(with: large.encodedData()) as? [String: Any])
  object["schemaVersion"] = manifest.schemaVersion
  object.removeValue(forKey: "audioFormat")
  for (lane, raw) in [("microphone", microphone), ("system", system)] {
    var track = try XCTUnwrap(object[lane] as? [String: Any])
    track["rawSegments"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(raw))
    object[lane] = track
  }
  return try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
}

/// 以前の版の終了処理。Rust の読み込み側の試験の材料に使う。製品の終了処理は
/// `CaptureSession.finishEnding`（共通 WAV）。
extension Manifest {
  mutating func finalizeClock(_ clock: CaptureClockDomain) throws {
    guard schemaVersion == 4,
      let micStart = microphone.firstCaptureNanoseconds,
      let systemStart = system.firstCaptureNanoseconds
    else { throw ProbeError.capture("both capture clocks are required for schema 2") }
    let origin = min(micStart, systemStart)
    try microphone.finishClock(originNanoseconds: origin)
    try system.finishClock(originNanoseconds: origin)
    captureClock = try clock.metadata(originNanoseconds: origin)
  }

  mutating func finalizeStoppedClock(
    _ clock: CaptureClockDomain, microphoneClosure: CaptureClosure?, systemClosure: CaptureClosure?
  ) throws {
    guard schemaVersion == 4, captureTest == nil,
      let owner = recordingOwnerId, InputLevelReport.validOwner(owner),
      let microphoneClosure, let systemClosure
    else { throw ProbeError.capture("recording owner and both acquisition closures are required") }
    let origin = try finishAvailableClocks()
    let (metadata, ending) = try clock.ending(
      originNanoseconds: origin, microphone: microphoneClosure, system: systemClosure)
    guard let micEnd = microphone.frames == 0 ? 0 : microphone.clockSegments?.last?.timelineEndUs,
      let pcEnd = system.frames == 0 ? 0 : system.clockSegments?.last?.timelineEndUs
    else { throw ProbeError.capture("saved PCM extends beyond its acquisition closure") }
    // A rebased lane has an estimated timeline: extend only that lane's logical
    // endpoint to cover retained PCM, and disclose a conservative uncertainty.
    let micClosed =
      microphone.clockAlignment == nil
      ? ending.microphoneClosedUs : max(micEnd, ending.microphoneClosedUs)
    let pcClosed =
      system.clockAlignment == nil ? ending.systemClosedUs : max(pcEnd, ending.systemClosedUs)
    guard micEnd <= micClosed, pcEnd <= pcClosed else {
      throw ProbeError.capture("saved PCM extends beyond its acquisition closure")
    }
    let estimated = microphone.clockAlignment != nil || system.clockAlignment != nil
    let end = max(micClosed, pcClosed)
    timingEstimated = estimated ? true : nil
    observedCaptureEnd = estimated ? ending : nil
    captureClock = CaptureClockMetadata(
      originUtcMs: metadata.originUtcMs,
      uncertaintyNs: estimated
        ? max(metadata.uncertaintyNs, end * 1000 + 1_000_000) : metadata.uncertaintyNs)
    captureEnd = CaptureEndMetadata(
      microphoneClosedUs: micClosed, systemClosedUs: pcClosed, endUs: end)
  }
}
