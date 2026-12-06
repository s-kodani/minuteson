import AVFoundation
import CoreMedia
import Foundation
import MONCaptureCore
import XCTest

@testable import MONMacOSCapture

final class InputLevelTests: XCTestCase {
  private let owner = "735027d4-a03e-43d3-830a-21e767dfaf88"
  private func buffer(_ values: [[Float]], interleaved: Bool = false) throws -> AVAudioPCMBuffer {
    let format = try XCTUnwrap(
      AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 48000,
        channels: AVAudioChannelCount(values.count), interleaved: interleaved))
    let buffer = try XCTUnwrap(
      AVAudioPCMBuffer(
        pcmFormat: format, frameCapacity: AVAudioFrameCount(values[0].count)))
    buffer.frameLength = buffer.frameCapacity
    let data = try XCTUnwrap(buffer.floatChannelData)
    for channel in values.indices {
      for frame in values[channel].indices {
        data[interleaved ? 0 : channel][interleaved ? frame * values.count + channel : frame] =
          values[channel][frame]
      }
    }
    return buffer
  }

  func testAntiPhaseStereoDoesNotDisappearInEitherLayout() throws {
    for interleaved in [true, false] {
      var level = PCMInputLevel()
      let pcm = try buffer([[0.25, -0.5], [-0.25, 0.5]], interleaved: interleaved)
      level.receive(pcm, at: 1_000_000_000)
      let result = level.snapshot(at: 1_123_000_000)
      XCTAssertEqual(result.state, "measured")
      XCTAssertEqual(result.windowFrames, 2)
      XCTAssertEqual(result.ageMs, 123)
      XCTAssertEqual(try XCTUnwrap(result.rms), sqrt(0.15625), accuracy: 1e-12)
      XCTAssertEqual(result.peak, 0.5)
      // Measuring does not mutate either channel's original audio.
      XCTAssertEqual(pcm.floatChannelData![0][0], 0.25)
      XCTAssertEqual(pcm.floatChannelData![interleaved ? 0 : 1][interleaved ? 1 : 0], -0.25)
    }
  }

  func testSilenceIsMeasuredButWaitingAndInvalidHaveNoNumericValues() throws {
    var level = PCMInputLevel()
    XCTAssertEqual(level.snapshot(at: 0).state, "waiting")
    level.receive(try buffer([[0, 0, 0]]), at: 0)
    XCTAssertEqual(level.snapshot(at: 0).rms, 0)
    XCTAssertEqual(level.snapshot(at: 0).peak, 0)
    level.invalidate()
    let invalid = level.snapshot(at: 1)
    XCTAssertEqual(invalid.state, "unavailable")
    XCTAssertNil(invalid.rms)
    XCTAssertNil(invalid.ageMs)
    let fields = try XCTUnwrap(
      JSONSerialization.jsonObject(with: JSONEncoder().encode(invalid)) as? [String: Any])
    XCTAssertEqual(fields.count, 5)
    XCTAssertTrue(fields["rms"] is NSNull)
  }

  func testFullScaleAndOverFullScaleRemainMeasurementsNotClampedEvidence() throws {
    var level = PCMInputLevel()
    level.receive(try buffer([[1, -2]]), at: 0)
    let result = level.snapshot(at: 0)
    XCTAssertEqual(result.peak, 2)
    XCTAssertEqual(try XCTUnwrap(result.rms), sqrt(2.5), accuracy: 1e-12)
  }

  func testNonFiniteUnsupportedEmptyAndClockErrorsDoNotFabricateSilence() throws {
    for value in [Float.nan, Float.infinity, -Float.infinity, 17] {
      var level = PCMInputLevel()
      level.receive(try buffer([[value]]), at: 0)
      XCTAssertEqual(level.snapshot(at: 0).state, "unavailable")
    }
    var level = PCMInputLevel()
    let empty = try buffer([[0]])
    empty.frameLength = 0
    level.receive(empty, at: 0)
    XCTAssertEqual(level.snapshot(at: 0).state, "unavailable")
    let pcm = try buffer([[0.5]])
    level.receive(pcm, at: 100)
    XCTAssertEqual(level.snapshot(at: nil).state, "unavailable")
    XCTAssertEqual(level.snapshot(at: 99).state, "unavailable")
    level.receive(pcm, at: 99)
    XCTAssertEqual(level.snapshot(at: 101).state, "unavailable")
    let format = try XCTUnwrap(
      AVAudioFormat(
        commonFormat: .pcmFormatFloat64, sampleRate: 48000, channels: 1, interleaved: false))
    let unsupported = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 1))
    unsupported.frameLength = 1
    level.receive(unsupported, at: 200)
    XCTAssertEqual(level.snapshot(at: 200).state, "unavailable")
  }

  func testIntegerFullScaleNormalizationInBothLayouts() throws {
    for formatType in [AVAudioCommonFormat.pcmFormatInt16, .pcmFormatInt32] {
      for interleaved in [true, false] {
        let format = try XCTUnwrap(
          AVAudioFormat(
            commonFormat: formatType, sampleRate: 48000, channels: 2, interleaved: interleaved))
        let pcm = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 2))
        pcm.frameLength = 2
        for channel in 0..<2 {
          for frame in 0..<2 {
            let c = interleaved ? 0 : channel
            let i = interleaved ? frame * 2 + channel : frame
            if formatType == .pcmFormatInt16 {
              pcm.int16ChannelData![c][i] = frame == 0 ? Int16.min : 16384
            } else {
              pcm.int32ChannelData![c][i] = frame == 0 ? Int32.min : 1_073_741_824
            }
          }
        }
        var level = PCMInputLevel()
        level.receive(pcm, at: 0)
        let result = level.snapshot(at: 0)
        XCTAssertEqual(result.peak, 1)
        XCTAssertEqual(try XCTUnwrap(result.rms), sqrt(0.625), accuracy: 1e-12)
      }
    }
  }

  func testScreenCaptureSampleUsesActualPCMNotPresentationOrConnection() throws {
    var asbd = AudioStreamBasicDescription(
      mSampleRate: 48000, mFormatID: kAudioFormatLinearPCM,
      mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
      mBytesPerPacket: 8, mFramesPerPacket: 1, mBytesPerFrame: 8,
      mChannelsPerFrame: 2, mBitsPerChannel: 32, mReserved: 0)
    var description: CMAudioFormatDescription?
    XCTAssertEqual(
      CMAudioFormatDescriptionCreate(
        allocator: kCFAllocatorDefault, asbd: &asbd, layoutSize: 0, layout: nil,
        magicCookieSize: 0, magicCookie: nil, extensions: nil, formatDescriptionOut: &description),
      noErr)
    let values: [Float] = [0.25, -0.25, 0.5, -0.5]
    var block: CMBlockBuffer?
    XCTAssertEqual(
      CMBlockBufferCreateWithMemoryBlock(
        allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: 16,
        blockAllocator: kCFAllocatorDefault, customBlockSource: nil, offsetToData: 0,
        dataLength: 16, flags: 0, blockBufferOut: &block), noErr)
    let bytes = try XCTUnwrap(block)
    values.withUnsafeBytes { data in
      XCTAssertEqual(
        CMBlockBufferReplaceDataBytes(
          with: data.baseAddress!, blockBuffer: bytes,
          offsetIntoDestination: 0, dataLength: data.count), noErr)
    }
    var sample: CMSampleBuffer?
    XCTAssertEqual(
      CMAudioSampleBufferCreateReadyWithPacketDescriptions(
        allocator: kCFAllocatorDefault, dataBuffer: bytes,
        formatDescription: try XCTUnwrap(description),
        sampleCount: 2, presentationTimeStamp: CMTime(value: 900, timescale: 1),
        packetDescriptions: nil,
        sampleBufferOut: &sample), noErr)
    var level = PCMInputLevel()
    level.receive(try XCTUnwrap(sample), at: 1_000_000_000)
    let result = level.snapshot(at: 1_020_000_000)
    XCTAssertEqual(result.ageMs, 20)
    XCTAssertEqual(result.peak, 0.5)
    XCTAssertEqual(try XCTUnwrap(result.rms), sqrt(0.15625), accuracy: 1e-12)
  }

  func testTelemetryOwnerRequiresCanonicalV4AndParentControls() throws {
    let args = ["--output", "/tmp/mon-level-options", "--input-level-owner", owner]
    XCTAssertThrowsError(try Options.parse(args))
    let controls = ["--stop-on-file", "--parent-pid", "1234"]
    XCTAssertEqual(try Options.parse(args + controls + ["--duration", "5"]).inputLevelOwner, owner)
    XCTAssertNil(try Options.parse(["--output", "/tmp/mon-level-options"]).inputLevelOwner)
    for invalid in [
      owner.uppercased(), "735027d4-a03e-13d3-830a-21e767dfaf88",
      "735027d4-a03e-43d3-030a-21e767dfaf88", "", "../outside",
    ] {
      XCTAssertThrowsError(
        try Options.parse(
          ["--output", "/tmp/mon-level-options"] + controls + ["--input-level-owner", invalid]))
    }
    XCTAssertThrowsError(try Options.parse(args + controls + ["--input-level-owner", owner]))
  }

  func testPlanarScreenCaptureSamplesCopyEveryChannelAndConservativelyAge() throws {
    let pcm = try buffer([[0.25, -0.5], [-0.25, 0.5]])
    var sample: CMSampleBuffer?
    var timing = CMSampleTimingInfo(
      duration: CMTime(value: 1, timescale: 48000),
      presentationTimeStamp: .zero, decodeTimeStamp: .invalid)
    XCTAssertEqual(
      CMSampleBufferCreate(
        allocator: kCFAllocatorDefault, dataBuffer: nil, dataReady: false,
        makeDataReadyCallback: nil, refcon: nil,
        formatDescription: pcm.format.formatDescription, sampleCount: 2,
        sampleTimingEntryCount: 1, sampleTimingArray: &timing,
        sampleSizeEntryCount: 0, sampleSizeArray: nil, sampleBufferOut: &sample), noErr)
    let sampleBuffer = try XCTUnwrap(sample)
    XCTAssertEqual(
      CMSampleBufferSetDataBufferFromAudioBufferList(
        sampleBuffer, blockBufferAllocator: kCFAllocatorDefault,
        blockBufferMemoryAllocator: kCFAllocatorDefault, flags: 0,
        bufferList: pcm.audioBufferList), noErr)
    XCTAssertEqual(CMSampleBufferSetDataReady(sampleBuffer), noErr)
    var level = PCMInputLevel()
    level.receive(sampleBuffer, at: 100)
    let result = level.snapshot(at: 101)
    XCTAssertEqual(result.state, "measured")
    XCTAssertEqual(result.ageMs, 1)
    XCTAssertEqual(result.peak, 0.5)
    XCTAssertEqual(try XCTUnwrap(result.rms), sqrt(0.15625), accuracy: 1e-12)
  }

  func testSwiftLevelPublicationAndManifestExclusion() throws {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent(
      "mon-input-level-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: directory) }
    var microphone = PCMInputLevel()
    var system = PCMInputLevel()
    microphone.receive(try buffer([[0.25, -0.5]]), at: 100_000_000)
    system.receive(try buffer([[0, 0]]), at: 100_000_000)
    let report = InputLevelReport(
      ownerId: owner, revision: 1,
      microphone: microphone.snapshot(at: 110_000_000), system: system.snapshot(at: 110_000_000),
      waveform: nil)
    try report.publish(to: directory)
    let data = try Data(contentsOf: directory.appendingPathComponent("input-levels.json"))
    let fields = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
    XCTAssertEqual(fields.count, 6)
    XCTAssertEqual(fields["schemaVersion"] as? Int, 2)
    // 波形がないときも、鍵は null として必ず出す。
    XCTAssertTrue(fields["waveform"] is NSNull)
    XCTAssertEqual(fields["ownerId"] as? String, owner)
    var stats = TrackStats()
    stats.inputLevel = microphone
    let saved = try XCTUnwrap(
      JSONSerialization.jsonObject(with: JSONEncoder().encode(stats)) as? [String: Any])
    XCTAssertNil(saved["inputLevel"])
    if let path = ProcessInfo.processInfo.environment["MON_INPUT_LEVEL_FIXTURE_DIR"] {
      try report.publish(to: URL(fileURLWithPath: path, isDirectory: true))
    }
  }

  private func waveform(
    microphone: [Int16], system: [Int16], firstBin: UInt64 = 120, origin: Int64 = 5_000_000_000,
    quietThrough: Int64? = nil
  ) -> MonWaveformSnapshot {
    var snapshot = MonWaveformSnapshot()
    snapshot.available = true
    snapshot.origin_ns = origin
    snapshot.first_bin = firstBin
    snapshot.count = UInt32(microphone.count)
    withUnsafeMutableBytes(of: &snapshot.microphone) { bytes in
      microphone.withUnsafeBytes { bytes.copyMemory(from: $0) }
    }
    withUnsafeMutableBytes(of: &snapshot.system) { bytes in
      system.withUnsafeBytes { bytes.copyMemory(from: $0) }
    }
    snapshot.has_quiet = quietThrough != nil
    snapshot.quiet_through_ns = quietThrough ?? 0
    return snapshot
  }

  private func json<T: Encodable>(_ value: T) throws -> NSDictionary {
    try XCTUnwrap(
      JSONSerialization.jsonObject(with: JSONEncoder().encode(value)) as? NSDictionary)
  }

  func testWaveformReportWritesGapsAsNullAndQuietAsMinusOne() throws {
    let snapshot = waveform(microphone: [312, 0, -2, 1000], system: [-1, -2, 840, 0])
    let report = try XCTUnwrap(
      WaveformReport.make(snapshot, nowNanoseconds: 5_000_000_000 + 61_234_999_999))
    XCTAssertEqual(
      try json(report),
      [
        "binMs": 250, "elapsedMs": 61_234,
        "microphone": ["firstBin": 120, "bins": [312, 0, NSNull(), 1000]] as [String: Any],
        "system": ["firstBin": 120, "bins": [-1, NSNull(), 840, 0]] as [String: Any],
      ] as NSDictionary)
    // 合成処理は少し先の時刻の音声を受け付けるため、経過時間は負にしない。
    XCTAssertEqual(
      try XCTUnwrap(WaveformReport.make(snapshot, nowNanoseconds: 4_000_000_000)).elapsedMs, 0)
  }

  func testWaveformReportBeforeOriginAndBeforeTheFirstBin() throws {
    XCTAssertNil(WaveformReport.make(MonWaveformSnapshot(), nowNanoseconds: 1))
    let empty = try XCTUnwrap(
      WaveformReport.make(
        waveform(microphone: [], system: [], firstBin: 0), nowNanoseconds: 5_100_000_000))
    let lane: [String: Any] = ["firstBin": 0, "bins": [Any]()]
    XCTAssertEqual(
      try json(empty),
      ["binMs": 250, "elapsedMs": 100, "microphone": lane, "system": lane] as NSDictionary)
  }

  func testLargestWaveformReportStaysWithinTheFileLimit() throws {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent(
      "mon-input-level-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: directory) }
    let bins = [Int16](repeating: 1000, count: 120)
    let full = waveform(
      microphone: bins, system: bins, firstBin: 9_007_199_254_740, origin: 0)
    var level = PCMInputLevel()
    level.receive(try buffer([[Float(1.0 / 3), Float(-2.0 / 3)]]), at: 0)
    try InputLevelReport(
      ownerId: owner, revision: 9_007_199_254_740_991, microphone: level.snapshot(at: 1),
      system: level.snapshot(at: 1),
      waveform: WaveformReport.make(full, nowNanoseconds: Int64.max)
    ).publish(to: directory)
  }

  func testQuietReplacesOnlyAStaleSystemLevelWithARecentQuietRange() throws {
    let now: Int64 = 100_000_000_000
    let recent = waveform(microphone: [], system: [], quietThrough: now - 1_000_000_000)
    let old = waveform(microphone: [], system: [], quietThrough: now - 1_000_000_001)
    func measured(_ age: Int64) -> InputLevelTrack {
      InputLevelTrack(state: "measured", windowFrames: 480, ageMs: age, rms: 0.1, peak: 0.3)
    }
    func state(
      _ track: InputLevelTrack, _ snapshot: MonWaveformSnapshot?, connected: Bool = true
    ) -> String {
      InputLevelTrack.system(track, snapshot: snapshot, nowNanoseconds: now, connected: connected)
        .state
    }
    XCTAssertEqual(state(.unknown("waiting"), recent), "quiet")
    XCTAssertEqual(state(.unknown("waiting"), old), "waiting")
    // 画面が1秒で古いと判断する前に届くよう、500ms を超えた測定値は新しくないとする。
    XCTAssertEqual(state(measured(1001), recent), "quiet")
    XCTAssertEqual(state(measured(1000), recent), "quiet")
    XCTAssertEqual(state(measured(501), recent), "quiet")
    XCTAssertEqual(state(measured(500), recent), "measured")
    XCTAssertEqual(state(measured(0), recent), "measured")
    XCTAssertEqual(state(measured(501), old), "measured")
    XCTAssertEqual(state(measured(1001), old), "measured")
    // 取得し直しで無効になった音量値も、無音範囲が新しければ quiet にする。
    XCTAssertEqual(state(.unknown("unavailable"), recent), "quiet")
    XCTAssertEqual(state(.unknown("unavailable"), old), "unavailable")
    // 切断した直後は、直前の無音範囲が1秒以内でも quiet にしない。
    XCTAssertEqual(state(.unknown("unavailable"), recent, connected: false), "unavailable")
    XCTAssertEqual(state(.unknown("waiting"), recent, connected: false), "waiting")
    XCTAssertEqual(state(measured(501), recent, connected: false), "measured")
    XCTAssertEqual(state(measured(1001), recent, connected: false), "measured")
    // 無音の記録がない場合と、5秒テスト（波形なし）と原点の確定前。
    XCTAssertEqual(state(.unknown("waiting"), waveform(microphone: [], system: [])), "waiting")
    XCTAssertEqual(state(.unknown("waiting"), nil), "waiting")
    var unavailable = recent
    unavailable.available = false
    XCTAssertEqual(state(.unknown("waiting"), unavailable), "waiting")
    XCTAssertEqual(
      try json(
        InputLevelTrack.system(
          measured(1001), snapshot: recent, nowNanoseconds: now, connected: true)),
      [
        "state": "quiet", "windowFrames": NSNull(), "ageMs": NSNull(), "rms": NSNull(),
        "peak": NSNull(),
      ] as NSDictionary)
  }

  func testPublisherWritesTheCachedWaveformAndQuietSystemLevel() throws {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent(
      "mon-input-level-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: directory) }
    let now = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    let snapshot = waveform(
      microphone: [5], system: [-1], firstBin: 3, origin: now - 2_000_000_000,
      quietThrough: now + 5_000_000_000)
    var connected = TrackStats()
    connected.systemRecovery = .init(
      state: "connected", sourceEpoch: 1, interruptions: 0, reason: nil)
    let system = connected
    let publisher = CaptureTelemetryPublisher(
      output: directory, owner: owner, publishesStatus: false,
      snapshots: { (TrackStats(), system) }, waveform: { snapshot })
    publisher.start()
    publisher.stop()
    let fields = try XCTUnwrap(
      JSONSerialization.jsonObject(
        with: Data(contentsOf: directory.appendingPathComponent("input-levels.json")))
        as? [String: Any])
    XCTAssertEqual((fields["microphone"] as? [String: Any])?["state"] as? String, "waiting")
    XCTAssertEqual((fields["system"] as? [String: Any])?["state"] as? String, "quiet")
    let report = try XCTUnwrap(fields["waveform"] as? [String: Any])
    XCTAssertGreaterThanOrEqual(try XCTUnwrap(report["elapsedMs"] as? Int), 2000)
    XCTAssertEqual(
      report["system"] as? NSDictionary, ["firstBin": 3, "bins": [-1]] as NSDictionary)
  }
}
