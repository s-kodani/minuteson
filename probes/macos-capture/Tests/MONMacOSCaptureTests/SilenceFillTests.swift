import AVFoundation
import Foundation
import XCTest

@testable import MONMacOSCapture

/// 配達が遅れても変換器を作り直さず、無音を流して続けること、遅れて届いた音声を後ろへずらさ
/// ないことを、実際の録音所有者（RawRecordingSegments）と共通 WAV まで通して確かめる。
final class SilenceFillTests: XCTestCase {
  private let rate = 48_000
  private let packetFrames = 480
  private let packetNanoseconds: Int64 = 10_000_000
  private let second: Int64 = 1_000_000_000

  private struct Recording {
    let root: URL
    let writer: LiveWavSession
    let input: RawRecordingSegments
    let origin: Int64
  }

  private func directory() throws -> URL {
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(
      at: root, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
    let path = try XCTUnwrap(realpath(root.path, nil))
    defer { free(path) }
    return URL(fileURLWithPath: String(cString: path), isDirectory: true)
  }

  private func recording(rebasing: Bool = true) throws -> Recording {
    let root = try directory()
    let owner = UUID().uuidString.lowercased()
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(output: root, owner: owner, commits: commits)
    let input = try RawRecordingSegments(
      output: root, owner: owner, lane: "microphone", allowsClockRebasing: rebasing,
      commits: commits, wavSession: writer)
    // 受け付けた PCM の後の観測を省く判定は実際の時計で測る。
    let origin = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    return Recording(root: root, writer: writer, input: input, origin: origin)
  }

  /// 1 kHz の正弦波（振幅 0.5）の `index` 番目のパケット。185〜195 番は 0 で、190 番だけ先頭に
  /// 単発の音（クリック）を置く。
  private func packet(_ index: Int, click: Bool = false) throws -> AVAudioPCMBuffer {
    let format = try XCTUnwrap(
      AVAudioFormat(standardFormatWithSampleRate: Double(rate), channels: 1))
    let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 480))
    buffer.frameLength = 480
    let samples = try XCTUnwrap(buffer.floatChannelData)[0]
    for frame in 0..<packetFrames {
      let position = Double(index * packetFrames + frame)
      if (185...195).contains(index) {
        let impulse: Float = click && frame == 0 ? Float(0.9) : Float(0)
        samples[frame] = impulse
      } else {
        samples[frame] = Float(0.5 * sin(2 * .pi * 1000 * position / Double(rate)))
      }
    }
    return buffer
  }

  private func deliver(_ recording: Recording, _ index: Int, click: Bool = false) throws {
    try recording.input.enqueue(
      packet(index, click: click),
      observation: .timestamp(recording.origin + Int64(index) * packetNanoseconds),
      sourceFrame: Int64(index * packetFrames), sourceEpoch: 1)
    try recording.input.drainNormalization()
  }

  /// `index` を含む時刻の観測（その時点から 250 ms 手前まで進む）。
  private func observe(_ recording: Recording, at offset: Int64, _ evidence: UnreceivedEvidence)
    -> Bool
  {
    let result = recording.input.observeUnreceived(
      at: recording.origin + offset, evidence: evidence)
    _ = try? recording.input.drainNormalization()
    return result
  }

  private func finish(_ recording: Recording) throws -> [Int16] {
    try recording.input.finish()
    try recording.writer.closeLane("system")
    try recording.writer.finish()
    let wav = try Data(contentsOf: recording.root.appendingPathComponent("recording.wav"))
    return stride(from: 80, to: wav.count, by: 2).map {
      Int16(bitPattern: UInt16(wav[$0]) | UInt16(wav[$0 + 1]) << 8)
    }
  }

  func testADeliveryDelayNeverFinishesOrRebuildsTheConverter() throws {
    let recording = try recording()
    defer { try? FileManager.default.removeItem(at: recording.root) }
    for index in 0..<5 { try deliver(recording, index) }
    let converter = try XCTUnwrap(recording.input.converterIdentity)
    let generation = recording.input.outputGeneration
    // 接続中のマイクの途絶は、再取得まで待つ。時刻も進めない。
    let end = recording.writer.captureGeometry().microphoneEnd
    XCTAssertFalse(observe(recording, at: 30 * second, .delivering))
    XCTAssertEqual(recording.writer.captureGeometry().microphoneEnd, end)
    // 再生中と示されている間は、5 秒たつまで待つ。
    XCTAssertFalse(observe(recording, at: 3 * second, .playing))
    XCTAssertEqual(recording.input.converterIdentity, converter)
    XCTAssertEqual(recording.input.silenceFill.playingOverrides, 0)
    // 再生中と示されていても 5 秒受け付けなければ無音とみなして進め、数える。
    XCTAssertTrue(observe(recording, at: 6 * second, .playing))
    XCTAssertEqual(recording.input.silenceFill.playingOverrides, 1)
    XCTAssertEqual(recording.input.converterIdentity, converter)
    XCTAssertEqual(recording.input.outputGeneration, generation)
    XCTAssertEqual(recording.input.silenceFill.silenceFills, 1)
    XCTAssertGreaterThan(recording.input.silenceFill.silenceFilledFrames, 5 * 48_000)
    // 無音の確証がある場合も同じ変換器のまま続く。
    XCTAssertTrue(observe(recording, at: 8 * second, .silent))
    XCTAssertEqual(recording.input.converterIdentity, converter)
    XCTAssertEqual(recording.input.outputGeneration, generation)
  }

  /// まだ何も受け付けていない入力には、待って守るものがない。時刻を進めて他方の入力を解放する。
  func testAnInputThatNeverReceivedAnythingStillAdvancesItsPosition() throws {
    let recording = try recording()
    defer { try? FileManager.default.removeItem(at: recording.root) }
    XCTAssertTrue(observe(recording, at: 3 * second, .delivering))
    XCTAssertGreaterThan(recording.writer.captureGeometry().microphoneEnd, recording.origin)
    XCTAssertNil(recording.input.converterIdentity)
  }

  func testOnlyDisconnectionOrAGapOverSixteenSecondsRebuildsTheConverter() throws {
    for (evidence, offset) in [
      (UnreceivedEvidence.absent, 3 * second), (.silent, 20 * second),
    ] {
      let recording = try recording()
      defer { try? FileManager.default.removeItem(at: recording.root) }
      for index in 0..<5 { try deliver(recording, index) }
      let generation = recording.input.outputGeneration
      XCTAssertTrue(observe(recording, at: offset, evidence))
      XCTAssertNil(recording.input.converterIdentity, "\(evidence)")
      XCTAssertEqual(recording.input.outputGeneration, generation + 1, "\(evidence)")
    }
  }

  func testOneSilentRunIsLimitedToSixteenSecondsAtEveryInputRate() throws {
    let discard: ([Int16], Int64, Int64) throws -> Void = { _, _, _ in }
    for rate: UInt32 in [16_000, 48_000, 96_000] {
      let limit = Int(rate) * 16
      XCTAssertNoThrow(
        try VoicePCM(rate: rate, channels: 1).pushSilence(
          frames: limit, start: 0, end: 16 * second, write: discard), "\(rate) Hz")
      XCTAssertThrowsError(
        try VoicePCM(rate: rate, channels: 1).pushSilence(
          frames: limit + 1, start: 0, end: 16 * second, write: discard), "\(rate) Hz")
    }
  }

  /// 無音の確証で位置を進めた区間のあとに、同じ区間の PCM が遅れて届く。
  /// 参照は、同じ入力を 1 つの変換器へ（無音を入れて）通した出力。
  func testLateAudioAfterASilentStretchIsBitExactAndKeepsItsOriginalTime() throws {
    let recording = try recording()
    defer { try? FileManager.default.removeItem(at: recording.root) }
    let resume = 175  // 1.75 秒
    for index in 0..<50 { try deliver(recording, index) }
    let converter = try XCTUnwrap(recording.input.converterIdentity)
    // 2 秒の時点まで進める（観測は 250 ms 手前の 1.75 秒まで）。
    XCTAssertTrue(observe(recording, at: 2 * second, .silent))
    // 遅れて、0.5 秒から 2.0 秒までの PCM が元の時刻のまま届く。1.75 秒より前は捨てる。
    for index in 50..<200 { try deliver(recording, index, click: index == 190) }
    XCTAssertEqual(recording.input.converterIdentity, converter)
    XCTAssertEqual(recording.input.outputGeneration, 0)
    let fill = recording.input.silenceFill
    XCTAssertEqual(fill.lateOverlapPackets, 125)
    XCTAssertEqual(fill.lateOverlapFrames, Int64(125 * packetFrames))
    let output = try finish(recording)

    // クリックは元の時刻（1.9 秒）に、0±5 ms で置かれる。後ろへずらさない。
    let clicks = output.enumerated().filter {
      (1.85 * 16_000...1.95 * 16_000).contains(Double($0.offset))
    }
    let peak = try XCTUnwrap(clicks.max { abs(Int($0.element)) < abs(Int($1.element)) })
    XCTAssertGreaterThan(abs(Int(peak.element)), 3000)
    let expected = 1.9 * 16_000
    XCTAssertEqual(Double(peak.offset), expected, accuracy: 0.005 * 16_000)

    // 参照: 同じ入力を 1 つの変換器へ。0.5〜1.75 秒は無音。
    let expectedOutput = try referenceOutput(
      recording: recording, delivered: Array(0..<50) + Array(resume..<200), clickIndex: 190,
      silenceFrom: 50, silenceTo: resume, count: output.count)
    XCTAssertEqual(output, expectedOutput)
  }

  private func referenceOutput(
    recording: Recording, delivered: [Int], clickIndex: Int?, silenceFrom: Int, silenceTo: Int,
    count: Int
  ) throws -> [Int16] {
    var output = [Int16](repeating: 0, count: count)
    let converter = try VoicePCM(rate: UInt32(rate), channels: 1)
    let write: ([Int16], Int64, Int64) throws -> Void = { pcm, start, _ in
      let first = Int((Double(start - recording.origin) * 16_000 / 1e9).rounded())
      for (offset, value) in pcm.enumerated() where first + offset < output.count {
        output[first + offset] = value
      }
    }
    for index in delivered {
      if index == silenceTo {
        try converter.pushSilence(
          frames: (silenceTo - silenceFrom) * packetFrames,
          start: recording.origin + Int64(silenceFrom) * packetNanoseconds,
          end: recording.origin + Int64(silenceTo) * packetNanoseconds, write: write)
      }
      let samples = try VoicePCM.interleaved(try packet(index, click: index == clickIndex))
      try converter.push(
        samples, start: recording.origin + Int64(index) * packetNanoseconds,
        end: recording.origin + Int64(index + 1) * packetNanoseconds, write: write)
    }
    try converter.finish(write: write)
    return output
  }

  /// 配達が遅れているだけの間は何も進めず、遅れて届いた PCM は同じ変換器へ続く。
  /// 継ぎ目に段差がなく（1 kHz 正弦波の 2 階差が正弦波自身の上限内）、途切れなしに変換した
  /// 出力とビット一致する。
  func testADelayedBurstLeavesAContinuousSineWithoutASeam() throws {
    let recording = try recording()
    defer { try? FileManager.default.removeItem(at: recording.root) }
    for index in 0..<50 { try deliver(recording, index) }
    let converter = try XCTUnwrap(recording.input.converterIdentity)
    // 750 ms 以上受け付けない。マイクは配達の異常として、PC 音声は再生中として待つ。
    XCTAssertFalse(observe(recording, at: 3 * second, .delivering))
    XCTAssertFalse(observe(recording, at: 3 * second, .playing))
    for index in 50..<100 { try deliver(recording, index) }
    XCTAssertEqual(recording.input.converterIdentity, converter)
    XCTAssertEqual(recording.input.outputGeneration, 0)
    XCTAssertEqual(recording.input.silenceFill, SilenceFillDiagnostics())
    let output = try finish(recording)
    XCTAssertEqual(output.count, 16_000)
    let expected = try referenceOutput(
      recording: recording, delivered: Array(0..<100), clickIndex: nil, silenceFrom: 0,
      silenceTo: -1, count: output.count)
    XCTAssertEqual(output, expected)
    // 2 階差。16 kHz での 1 kHz の振幅 0.5 の正弦波: |d2| <= A * (2 - 2 cos ω)、量子化の余裕を足す。
    let amplitude = 0.5 * 32_767.0
    let omega = 2 * Double.pi * 1000 / 16_000
    let bound = amplitude * (2 - 2 * cos(omega)) + 4
    var worst = 0.0
    for index in 40..<(output.count - 40) {
      let d2 = Double(output[index + 1]) - 2 * Double(output[index]) + Double(output[index - 1])
      worst = max(worst, abs(d2))
    }
    XCTAssertLessThanOrEqual(worst, bound)
    // 継ぎ目（0.5 秒）の前後を含めて、振幅が落ちていない。
    let seam = Array(output[(8000 - 64)..<(8000 + 64)])
    XCTAssertGreaterThan(seam.map { abs(Int($0)) }.max() ?? 0, 16_000)
  }

  /// 受け付けなかった区間（カウンターの穴）は、無音を入れて変換器を続ける。無音だけで決まる出力は
  /// 渡されないため、WAV 上では無音ではなく欠落として残る。
  func testACounterGapKeepsTheConverterAndIsRecordedAsMissing() throws {
    let recording = try recording()
    defer { try? FileManager.default.removeItem(at: recording.root) }
    for index in 0..<50 { try deliver(recording, index) }
    let converter = try XCTUnwrap(recording.input.converterIdentity)
    // 50〜99 番（0.5 秒）が届かず、100 番から再開する。
    for index in 100..<150 { try deliver(recording, index) }
    XCTAssertEqual(recording.input.converterIdentity, converter)
    XCTAssertEqual(recording.input.outputGeneration, 0)
    let fill = recording.input.silenceFill
    XCTAssertEqual(fill.gapFills, 1)
    XCTAssertEqual(fill.gapFilledFrames, 50 * 480)
    let output = try finish(recording)
    XCTAssertEqual(output.count, 24_000)
    let receipts = try FileManager.default.contentsOfDirectory(atPath: recording.root.path)
      .filter { $0.hasPrefix("wav-") && $0.hasSuffix(".json") }.sorted()
    let last = try XCTUnwrap(
      JSONSerialization.jsonObject(
        with: Data(contentsOf: recording.root.appendingPathComponent(try XCTUnwrap(receipts.last))))
        as? [String: Any])
    let missing = try XCTUnwrap(last["missingRanges"] as? [[Int]])
    XCTAssertEqual(missing.count, 1)
    // 欠落は 0.5〜1.0 秒（8000〜16000 フレーム）ちょうど。無音の位置を中心とする出力は渡されない。
    XCTAssertEqual(missing[0][0], 8000)
    XCTAssertEqual(missing[0][1], 16_000)
    let expected = try referenceOutput(
      recording: recording, delivered: Array(0..<50) + Array(100..<150), clickIndex: nil,
      silenceFrom: 50, silenceTo: 100, count: output.count)
    XCTAssertEqual(output, expected)
  }
}
