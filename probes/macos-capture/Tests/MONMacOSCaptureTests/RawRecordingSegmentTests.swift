import AVFoundation
import CoreMedia
import CryptoKit
import Darwin
import Foundation
import XCTest

@testable import MONMacOSCapture

private final class RawSegmentGate: @unchecked Sendable {
  let entered = DispatchSemaphore(value: 0)
  let released = DispatchSemaphore(value: 0)
  private let lock = NSLock()
  private var waited = false
  func wait() {
    entered.signal()
    _ = released.wait(timeout: .now() + 5)
  }
  func waitOnce() {
    let first = lock.withLock {
      if waited { return false }
      waited = true
      return true
    }
    if first { wait() }
  }
  func holdOnce() {
    let first = lock.withLock {
      if waited { return false }
      waited = true
      return true
    }
    if first {
      entered.signal()
      released.wait()
    }
  }
}

private final class RawCommitLog: @unchecked Sendable {
  private let lock = NSLock()
  private var turns: [String] = []
  var order: [String] { lock.withLock { turns } }
  func turn(_ lane: String) { lock.withLock { turns.append(lane) } }
}

final class RawRecordingSegmentTests: XCTestCase, @unchecked Sendable {
  private let owner = "735027d4-a03e-43d3-830a-21e767dfaf88"
  // 共通 WAV は現在より先の時刻の音声を拒むため、起動から約 2 分の Mac でも過去になる値にする（最長で約 110 秒まで使う）。
  private let origin: Int64 = 10_000_000_000

  func testNativeLowRateSlicesLargerThanQuarterSecondKeepEveryAcceptedFrame() throws {
    for rate in [8000, 16000] {
      for lane in ["microphone", "system"] {
        let root = try directory()
        defer { try? FileManager.default.removeItem(at: root) }
        let input = try SharedWavInput(root, lane: lane)
        let pcm = try buffer(frames: 4096, rate: Double(rate))
        try CaptureInputFault.validate(pcm)
        try input.raw.enqueue(
          pcm, observation: .timestamp(origin), sourceFrame: 0, sourceEpoch: 1)
        try input.raw.finish()
        let stats = input.raw.applyingSavedAudio(to: TrackStats(callbackCount: 1))
        XCTAssertEqual(stats.frames, Int64(4096 * 16000 / rate))
        XCTAssertNil(input.raw.failureDetail)
        try input.raw.verifyClosed(expected: stats)
        XCTAssertEqual(try input.savedSamples().count, 4096 * 16000 / rate)
      }
    }
    let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 8000, channels: 1))
    XCTAssertThrowsError(try CaptureInputFault.requireFormat(format, frames: 96_001))
  }

  func testRebasedOwnedLanesRetainEveryPCMFrameAndReportEstimatedTiming() throws {
    for rate in [8000, 48000] {
      for lane in ["microphone", "system"] {
        let root = try directory()
        defer { try? FileManager.default.removeItem(at: root) }
        let input = try SharedWavInput(root, lane: lane)
        let raw = input.raw
        let pcm = try buffer(frames: UInt32(rate / 4), rate: Double(rate))
        for index in 0..<40 {
          let observedIndex = index < 20 ? index : index - 18
          try raw.enqueue(
            pcm, observation: .timestamp(origin + Int64(observedIndex) * 250_000_000),
            sourceFrame: nil, sourceEpoch: 1)
          try raw.drainNormalization()
        }
        try raw.finish()
        let stats = raw.applyingSavedAudio(to: TrackStats(callbackCount: 40))
        try raw.verifyClosed(expected: stats)
        XCTAssertEqual(stats.frames, 160_000)
        XCTAssertTrue(raw.producerClosed)
        XCTAssertNil(raw.failureDetail)
        XCTAssertEqual(stats.clockAlignment?.clockAdjustments, 1)
        XCTAssertEqual(stats.clockAlignment?.retimedPackets, 20)
        XCTAssertEqual(stats.clockAlignment?.correctionNanoseconds, 4_500_000_000)
        // 最初の補正の後の 19 個は、パケットごとに 1000 ppm（250 ms の 250 µs）だけ OS の時刻へ戻す。
        XCTAssertEqual(stats.clockAlignment?.recoveredPackets, 19)
        XCTAssertEqual(stats.clockAlignment?.recoveredNanoseconds, 19 * 250_000)
        // 共通 WAV は補正後の時刻に並べる。10 秒から戻した分を除く全体に、受け付けた音声がある。
        let samples = try input.savedSamples()
        XCTAssertEqual(samples.count, 160_000 - 19 * 4, accuracy: 4)
        XCTAssertGreaterThan(samples.filter { abs(Int($0) + 4096) <= 33 }.count, 159_800)
      }
    }
  }

  func testRejectedSourceDataDoesNotPoisonSavedPrefixAndNewBindingContinues() throws {
    for lane in ["microphone", "system"] {
      for fault in ["counter", "nonfinite", "infinity", "amplitude", "format"] {
        let root = try directory()
        defer { try? FileManager.default.removeItem(at: root) }
        let input = try SharedWavInput(root, lane: lane)
        let raw = input.raw
        let pcm = try buffer()
        for index in 0..<17 {
          try raw.enqueue(
            pcm, observation: .timestamp(origin + Int64(index) * 250_000_000),
            sourceFrame: Int64(index * 2000), sourceEpoch: 1)
        }
        try raw.drainAcceptedPCM()
        let bad = try buffer(rate: fault == "format" ? 16000 : 8000)
        if fault == "nonfinite" { bad.floatChannelData![0][0] = .nan }
        if fault == "infinity" { bad.floatChannelData![0][0] = .infinity }
        if fault == "amplitude" { bad.floatChannelData![0][0] = 17 }
        XCTAssertThrowsError(
          try raw.enqueue(
            bad, observation: .timestamp(origin + 4_250_000_000),
            sourceFrame: fault == "counter" ? 0 : 34_000, sourceEpoch: 1)
        ) { error in
          XCTAssertTrue(error is CaptureInputFault)
        }
        XCTAssertNil(raw.failureDetail)
        try raw.retireSource()
        try raw.drainAcceptedPCM()
        XCTAssertEqual(
          raw.applyingSavedAudio(to: TrackStats()).frames, 68_000,
          "valid converter tail must survive")
        try raw.enqueue(
          pcm, observation: .timestamp(origin + 10_000_000_000), sourceFrame: 0, sourceEpoch: 2)
        try raw.finish()
        let stats = raw.applyingSavedAudio(to: TrackStats())
        XCTAssertEqual(stats.frames, 72_000)
        XCTAssertTrue(raw.producerClosed)
        XCTAssertNil(raw.failureDetail)
        try raw.verifyClosed(expected: stats)
        // 拒んだ入力の前の音声と、新しい取得の音声が、時刻どおりの位置に残る。
        let samples = try input.savedSamples()
        XCTAssertEqual(samples.count, 164_000)
        XCTAssertEqual(Int(samples[34_000]), -4096, accuracy: 33)
        XCTAssertEqual(Int(samples[162_000]), -4096, accuracy: 33)
      }
    }
  }

  func testRetiredBindingsAndUnrecoverableClockMappingStillFailClosed() throws {
    // "strict" は、時刻を付け替えない5秒テストの WAV。
    for fault in ["epoch", "strict"] {
      let root = try directory()
      defer { try? FileManager.default.removeItem(at: root) }
      let raw = try SharedWavInput(root, lane: "system", testWindow: fault == "strict").raw
      for index in 0..<17 {
        try raw.enqueue(
          buffer(), observation: .timestamp(origin + Int64(index) * 250_000_000),
          sourceFrame: Int64(index * 2000), sourceEpoch: 1)
      }
      try raw.drainAcceptedPCM()
      if fault == "epoch" {
        XCTAssertThrowsError(
          try raw.enqueue(
            buffer(), observation: .timestamp(origin + 4_250_000_000), sourceFrame: 34_000,
            sourceEpoch: 0)
        ) {
          XCTAssertFalse($0 is CaptureInputFault, "generation ownership is not a source error")
        }
      } else {
        try raw.enqueue(
          buffer(), observation: .timestamp(origin + 500_000_000), sourceFrame: 34_000,
          sourceEpoch: 1)
        XCTAssertThrowsError(try raw.finish())
        XCTAssertNotNil(raw.failureDetail)
      }
    }
  }

  func testEstimatedTimelineRequiresBothClosuresAndCoversPreservedAudioPastNativeStop() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(output: root, owner: owner, commits: commits)
    let inputs = try ["microphone", "system"].map {
      try RawRecordingSegments(
        owner: owner, lane: $0, allowsClockRebasing: true, commits: commits,
        wavSession: writer)
    }
    for index in 0..<8 {
      let observedIndex = index < 4 ? index : index - 3
      try inputs[1].enqueue(
        buffer(), observation: .timestamp(origin + Int64(observedIndex) * 250_000_000),
        sourceFrame: nil, sourceEpoch: 1)
      if index < 4 {
        try inputs[0].enqueue(
          buffer(), observation: .timestamp(origin + Int64(index) * 250_000_000),
          sourceFrame: nil, sourceEpoch: 1)
      }
    }
    for input in inputs { try input.finish() }
    func reading(_ time: Int64) -> CaptureClockReading {
      CaptureClockReading(
        hostBeforeNs: time, continuousNs: time + 10,
        utcMs: 1_700_000_000_000, hostAfterNs: time + 20)
    }
    let time = ReadingBox(reading(origin - 100))
    let clock = try CaptureClockDomain(
      units: MachTimeUnits(numerator: 1, denominator: 1), read: time.read)
    time.set(reading(origin + 1_500_000_000))
    let micClosed = try clock.close(.microphone)
    let pcClosed = try clock.close(.system)
    var saved = Manifest(
      schemaVersion: 4, scenario: "synthetic-rebased-stop", captureMode: "system",
      backend: "coreaudio",
      targetPID: nil, targetPIDs: [], startedAtUTC: "synthetic", requestedDurationSeconds: nil,
      osVersion: "synthetic", architecture: "arm64", state: "saved",
      microphone: inputs[0].applyingSavedAudio(to: TrackStats(callbackCount: 4)),
      system: inputs[1].applyingSavedAudio(to: TrackStats(callbackCount: 8)), errors: [],
      recordingOwnerId: owner)
    let geometry = writer.captureGeometry()
    XCTAssertEqual(geometry.origin, origin)
    for closures in [(nil, pcClosed), (micClosed, nil)] as [(CaptureClosure?, CaptureClosure?)] {
      var missingProof = saved
      XCTAssertThrowsError(
        try CaptureSession.finishEnding(
          &missingProof, clock: clock, geometry: geometry, microphoneClosure: closures.0,
          systemClosure: closures.1))
      XCTAssertNil(missingProof.captureEnd)
    }
    let end = try CaptureSession.finishEnding(
      &saved, clock: clock, geometry: geometry, microphoneClosure: micClosed,
      systemClosure: pcClosed)
    try writer.finish(endNanoseconds: end)
    XCTAssertEqual(saved.timingEstimated, true)
    XCTAssertEqual(saved.system.frames, 32_000)
    // 補正の後の 3 パケットは、1000 ppm（250 ms の 250 µs）ずつ OS の時刻へ戻す。
    let recovered: Int64 = 3 * 250
    XCTAssertEqual(saved.captureEnd?.endUs, 2_000_000 - recovered)
    XCTAssertEqual(end, origin + (2_000_000 - recovered) * 1000)
    XCTAssertEqual(saved.observedCaptureEnd?.endUs, 1_500_000)
    XCTAssertGreaterThanOrEqual(
      saved.captureClock!.uncertaintyNs, (2_001_000_000 - recovered * 1000))
    XCTAssertEqual(writer.snapshot().frames, UInt64(2_000_000 - recovered) * 16 / 1000)
    let json = try XCTUnwrap(
      JSONSerialization.jsonObject(with: saved.encodedData()) as? [String: Any])
    XCTAssertEqual(json["timingEstimated"] as? Bool, true)
  }

  private func directory() throws -> URL {
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(
      at: root, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
    let path = try XCTUnwrap(realpath(root.path, nil))
    defer { free(path) }
    return URL(fileURLWithPath: String(cString: path), isDirectory: true)
  }
  private func buffer(frames: UInt32 = 2000, rate: Double = 8000, interleaved: Bool = false) throws
    -> AVAudioPCMBuffer
  {
    let format = try XCTUnwrap(
      AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: rate, channels: 2, interleaved: interleaved))
    let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames))
    buffer.frameLength = frames
    let samples = try XCTUnwrap(buffer.floatChannelData)
    for frame in 0..<Int(frames) {
      samples[0][interleaved ? frame * 2 : frame] = 0.25
      samples[interleaved ? 0 : 1][interleaved ? frame * 2 + 1 : frame] = -0.5
    }
    return buffer
  }
  /// 合成処理が止まる間の受付は、20 秒と 16 MiB まで。録音は超えた分を取得の異常として続け、
  /// 5秒テストの WAV は失敗として閉じない。どちらも受け付けた分は残す。
  func testAdmissionLimitsRejectBeforeDiscardingAcceptedPCM() throws {
    for (frames, rate, accepted) in [(UInt32(2000), 8000.0, 80), (96_000, 384_000.0, 21)] {
      for testWindow in [false, true] {
        let root = try directory()
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = RawSegmentGate()
        defer { gate.released.signal() }
        let input = try SharedWavInput(
          root, lane: "microphone", testWindow: testWindow, beforeAppend: gate.waitOnce)
        let raw = input.raw
        let pcm = try buffer(frames: frames, rate: rate)
        let step: Int64 = 250_000_000
        for index in 0..<accepted {
          try raw.enqueue(
            pcm, observation: .timestamp(origin + Int64(index) * step),
            sourceFrame: Int64(index) * Int64(frames))
          if index == 0 { XCTAssertEqual(gate.entered.wait(timeout: .now() + 2), .success) }
        }
        XCTAssertThrowsError(
          try raw.enqueue(
            pcm, observation: .timestamp(origin + Int64(accepted) * step),
            sourceFrame: Int64(accepted) * Int64(frames))
        ) {
          XCTAssertEqual($0 as? CaptureInputFault == .acquisitionOverload, !testWindow)
        }
        gate.released.signal()
        let saved = accepted * 4000
        if testWindow {
          XCTAssertThrowsError(try raw.drainAcceptedPCM())
          try raw.finish()
          XCTAssertEqual(raw.failureDetail, "raw_segment_callback_rejected")
          // 失敗は統計に残り、5秒テストは成功にならない。受け付けた分は WAV にある。
          XCTAssertThrowsError(
            try raw.applyingSavedAudio(to: TrackStats()).requireWritable())
          XCTAssertEqual(try input.savedSamples().count, saved)
        } else {
          try raw.drainAcceptedPCM()
          XCTAssertNil(raw.failureDetail)
          try raw.finish()
          XCTAssertTrue(raw.producerClosed)
          XCTAssertEqual(try input.savedSamples().count, saved)
        }
      }
    }
  }

  func testProductionSystemPCMWriterStoresSameRealSamplesInTheSharedWAV() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let input = try SharedWavInput(root, lane: "system")
    let writer = SystemPCMWriter(input.raw)
    let fixture = CaptureClockFixtureTests()
    for index in 0..<17 {
      let sample = try fixture.sample(
        frames: 12000, value: 0.25, presentation: CMTime(value: Int64(index), timescale: 4),
        rightValue: -0.5)
      try writer.append(
        sample, observation: .timestamp(origin + Int64(index) * 250_000_000),
        sourceEpoch: 0, levelsEnabled: false, receivedAt: nil)
      try input.raw.drainAcceptedPCM()
    }
    try await writer.finish()
    XCTAssertEqual(writer.stats.frames, 68_000)
    XCTAssertFalse(
      FileManager.default.fileExists(atPath: root.appendingPathComponent("system.caf").path))
    try input.raw.verifyClosed(expected: writer.stats)
    let samples = try input.savedSamples()
    XCTAssertEqual(samples.count, 68_000)
    XCTAssertTrue(samples.allSatisfy { abs(Int($0) + 4096) <= 33 })
  }

  func testDiskSyncPauseDoesNotRetainNativePCMAndRecoversOneHundredSecondsWithoutLoss() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let gate = RawSegmentGate()
    defer { gate.released.signal() }
    let input = try SharedWavInput(root, lane: "microphone")
    let writer = input.raw
    let commits = input.commits
    // 共通 WAV の書き込みと同じ順番待ちの先頭を止める。
    try commits.beginControl()
    commits.submit(lane: "system", bytes: RawSegmentCommitWorker.controlReserveBytes) {
      gate.holdOnce()
    }
    XCTAssertEqual(gate.entered.wait(timeout: .now() + 2), .success)
    let quarter = try buffer()
    for index in 0..<400 {
      try writer.enqueue(
        quarter,
        observation: .timestamp(origin + Int64(index) * 250_000_000),
        sourceFrame: Int64(index) * 2000)
      try writer.drainNormalization()
    }
    XCTAssertEqual(input.writer.snapshot().frames, 0)
    XCTAssertEqual(commits.pending(lane: "microphone").nanoseconds, 100_000_000_000)
    XCTAssertNil(writer.failureDetail)
    gate.released.signal()
    try writer.finish()
    XCTAssertEqual(try input.savedSamples().count, 1_600_000)
    XCTAssertEqual(commits.pending(lane: "microphone").nanoseconds, 0)
    try writer.verifyClosed(expected: writer.applyingSavedAudio(to: TrackStats()))
  }

  func testSessionCommitWorkerAlternatesReadyLanesAndPreservesPerLaneOrder() throws {
    let worker = RawSegmentCommitWorker()
    let gate = RawSegmentGate()
    defer { gate.released.signal() }
    let log = RawCommitLog()
    try worker.beginSegment()
    worker.submit(lane: "microphone", bytes: RawSegmentCommitWorker.segmentReserveBytes) {
      gate.holdOnce()
      log.turn("microphone-1")
    }
    XCTAssertEqual(gate.entered.wait(timeout: .now() + 2), .success)
    for value in ["microphone-2", "microphone-3", "system-1"] {
      let lane = value.hasPrefix("system") ? "system" : "microphone"
      try worker.beginSegment()
      worker.submit(lane: lane, bytes: RawSegmentCommitWorker.segmentReserveBytes) {
        log.turn(value)
      }
    }
    gate.released.signal()
    worker.drain(lane: "microphone")
    worker.drain(lane: "system")
    XCTAssertEqual(log.order, ["microphone-1", "system-1", "microphone-2", "microphone-3"])
  }

  func testSystemInputStopsAfterAsynchronousStorageFailureWithoutGrowingConfirmedPrefix()
    async throws
  {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let input = try SharedWavInput(root, lane: "system")
    let writer = SystemPCMWriter(input.raw)
    let fixture = CaptureClockFixtureTests()
    func append(_ index: Int) throws {
      try writer.append(
        fixture.sample(frames: 12000, value: 0.25, presentation: .zero, rightValue: -0.5),
        observation: .timestamp(origin + Int64(index) * 250_000_000), sourceEpoch: 0,
        levelsEnabled: true, receivedAt: origin)
      try input.raw.drainNormalization()
      // マイクは受付がなく、位置だけを進める。
      try input.writer.observeUnreceived(
        lane: "microphone", through: origin + Int64(index + 1) * 250_000_000)
      input.commits.drain(lane: "system")
    }
    for index in 0..<20 { try append(index) }
    let confirmed = input.writer.snapshot()
    XCTAssertGreaterThan(confirmed.frames, 0)
    let audio = input.directory.appendingPathComponent("recording.wav")
    let original = input.directory.appendingPathComponent("original.wav")
    try FileManager.default.moveItem(at: audio, to: original)
    let replacement = Data("retain unrelated replacement".utf8)
    try replacement.write(to: audio)
    var index = 20
    while index < 60, (try? append(index)) != nil { index += 1 }
    XCTAssertLessThan(index, 60, "storage failure must stop acceptance")
    XCTAssertFalse(writer.ready)
    XCTAssertNotNil(writer.stats.captureFailureDetail)
    let frames = writer.stats.frames
    for _ in 0..<3 {
      XCTAssertThrowsError(try append(index))
    }
    XCTAssertEqual(writer.stats.frames, frames)
    do {
      try await writer.finish()
      XCTFail("storage failure cannot finalize successfully")
    } catch {}
    XCTAssertEqual(input.writer.snapshot().frames, confirmed.frames)
    XCTAssertFalse(input.writer.snapshot().producerClosed)
    XCTAssertEqual(try Data(contentsOf: audio), replacement)
    XCTAssertGreaterThanOrEqual(
      try Data(contentsOf: original).count, 80 + Int(confirmed.frames) * 2)
  }

  func testSystemCAFRejectsClockCapacityBeforeUnmappedPCMAndCannotResume() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = ContinuousSystemFile(root.appendingPathComponent("system.caf"))
    let fixture = CaptureClockFixtureTests()
    for index in 0..<1024 {
      try writer.append(
        fixture.sample(frames: 480, value: 0.25, presentation: .zero, rightValue: -0.5),
        observation: .timestamp(origin + Int64(index) * 20_000_000), sourceEpoch: 0,
        levelsEnabled: false, receivedAt: nil)
    }
    let frames = writer.stats.frames
    XCTAssertEqual(frames, 491_520)
    for index in 1024..<1027 {
      XCTAssertThrowsError(
        try writer.append(
          fixture.sample(frames: 480, value: 0.75, presentation: .zero),
          observation: .timestamp(origin + Int64(index) * 20_000_000), sourceEpoch: 0,
          levelsEnabled: false, receivedAt: nil))
      XCTAssertEqual(writer.stats.frames, frames)
    }
    XCTAssertNotNil(writer.stats.clockFailure)
    XCTAssertFalse(writer.ready)
    var stats = writer.stats
    XCTAssertThrowsError(try stats.finishClock(originNanoseconds: origin))
    XCTAssertNil(stats.clockSegments)
    do {
      try await writer.finish()
      XCTFail("clock failure cannot finalize successfully")
    } catch {}
    let file = try AVAudioFile(forReading: root.appendingPathComponent("system.caf"))
    XCTAssertEqual(file.length, frames)
    XCTAssertEqual(file.fileFormat.sampleRate, 48000)
    let output = try XCTUnwrap(
      AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: 4096))
    var read: Int64 = 0
    while read < frames {
      try file.read(into: output, frameCount: AVAudioFrameCount(min(4096, frames - read)))
      guard output.frameLength > 0 else { return XCTFail("unexpected end of CAF") }
      let values = try XCTUnwrap(output.floatChannelData)
      for index in 0..<Int(output.frameLength) {
        XCTAssertEqual(values[0][index], 0.25)
        XCTAssertEqual(values[1][index], -0.5)
      }
      read += Int64(output.frameLength)
    }
  }

  func testNativePrefixFixtureExportsBoundManifestForRustWithoutCaptureDevices() async throws {
    try await nativePrefixFixture(
      rebased: ProcessInfo.processInfo.environment["MON_RAW_SEGMENT_FIXTURE_REBASE"] == "1",
      exports: true)
  }

  func testRebasedNativePrefixFixtureKeepsManifestAndRawReceiptsCompatible() async throws {
    try await nativePrefixFixture(rebased: true, exports: false)
  }

  private func nativePrefixFixture(rebased: Bool, exports: Bool) async throws {
    let environment = ProcessInfo.processInfo.environment
    let external = exports ? environment["MON_RAW_SEGMENT_FIXTURE_DIR"] : nil
    let root = try external.map { URL(fileURLWithPath: $0, isDirectory: true) } ?? directory()
    defer { if external == nil { try? FileManager.default.removeItem(at: root) } }
    let recordingOwner = environment["MON_RAW_SEGMENT_FIXTURE_OWNER"] ?? owner
    let dense = environment["MON_RAW_SEGMENT_FIXTURE_DENSE"] == "1"
    let reference = { (time: Int64) in
      CaptureClockReading(
        hostBeforeNs: time, continuousNs: time + 10,
        utcMs: 1_700_000_000_000, hostAfterNs: time + 20)
    }
    let readings = ReadingBox(reference(origin))
    let clock = try CaptureClockDomain(units: MachTimeUnits(numerator: 1, denominator: 1)) {
      readings.read()
    }
    readings.set(reference(origin + (dense ? 42_000_000_000 : 5_000_000_000)))
    let fixture = CaptureClockFixtureTests()
    var tracks: [TrackStats] = []
    var raws: [LegacyRawStatus] = []
    for lane in ["microphone", "system"] {
      let writer = LegacySegmentedTrack(
        root: root, owner: recordingOwner, lane: lane, rebasing: rebased)
      for index in 0..<(dense ? 2048 : 17) {
        let sample = try fixture.sample(
          frames: dense ? 480 : 12000, value: 0.25,
          presentation: CMTime(value: Int64(index), timescale: 4), rightValue: -0.5)
        try writer.append(
          sample,
          observation: clock.observe(
            hostTicks: UInt64(
              origin + Int64(index) * (dense ? 20_000_000 : 250_000_000)
                - (rebased && index >= 8 ? (dense ? 100_000_000 : 500_000_000) : 0))))
      }
      let saved = try writer.finish()
      tracks.append(saved.stats)
      raws.append(saved.raw)
    }
    let micClosure = try clock.close(.microphone)
    let systemClosure = try clock.close(.system)
    var manifest = Manifest(
      schemaVersion: 4, scenario: "synthetic-raw-prefix", captureMode: "system",
      backend: "screencapturekit", targetPID: nil, targetPIDs: [], startedAtUTC: "synthetic",
      requestedDurationSeconds: nil, osVersion: "synthetic", architecture: "arm64", state: "saved",
      microphone: tracks[0], system: tracks[1], errors: [], recordingOwnerId: recordingOwner)
    try manifest.finalizeStoppedClock(
      clock, microphoneClosure: micClosure, systemClosure: systemClosure)
    let data = try legacyManifestData(manifest, microphone: raws[0], system: raws[1])
    try data.write(to: root.appendingPathComponent("manifest.json"))
    XCTAssertEqual(manifest.schemaVersion, 4)
    XCTAssertEqual(manifest.timingEstimated, rebased ? true : nil)
    XCTAssertEqual(raws[0].sealedFrames, dense ? 327_680 : 68_000)
    XCTAssertNotNil(raws[0].lastEntrySHA256)
    if dense {
      XCTAssertEqual(manifest.microphone.clockSegments?.count, 2048)
      XCTAssertGreaterThan(data.count, 256 * 1024)
      XCTAssertGreaterThan(raws[0].sealedSegments, 6)
      for raw in raws {
        for sequence in 1...raw.sealedSegments {
          let name = String(format: "raw-%@-%08d.json", raw.lane, sequence)
          let bytes = try Data(contentsOf: root.appendingPathComponent(name))
          let entry = try XCTUnwrap(
            JSONSerialization.jsonObject(with: bytes) as? [String: Any])
          XCTAssertLessThanOrEqual(
            (entry["clockSegments"] as? [Any])?.count ?? Int.max,
            LegacySegmentedTrack.maximumClockSegments)
          XCTAssertLessThanOrEqual(bytes.count, 65 * 1024)
        }
      }
    }
  }

}
