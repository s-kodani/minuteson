import AVFoundation
import CoreMedia
import Foundation
import MONCaptureCore
import ScreenCaptureKit
import XCTest

@testable import MONMacOSCapture

private let second: Int64 = 1_000_000_000

private final class QuietControl: @unchecked Sendable {
  private let lock = NSLock()
  private var time: Int64 = 100 * second
  private var attempts = 0
  private var failing = 0
  private var held = false
  private var latest: QuietSource?
  private var activation: (@Sendable (SystemAudioRecorder, QuietSource) throws -> Void)?
  func now() -> Int64 { lock.withLock { time } }
  func advance() { lock.withLock { time += 60 * second } }
  func failAttempts(_ count: Int) { lock.withLock { failing = count } }
  func hold(_ value: Bool) { lock.withLock { held = value } }
  var isHeld: Bool { lock.withLock { held } }
  var source: QuietSource? { lock.withLock { latest } }
  func beforeActivation(
    _ action: @escaping @Sendable (SystemAudioRecorder, QuietSource) throws -> Void
  ) {
    lock.withLock { activation = action }
  }
  func make(_ recorder: SystemAudioRecorder) throws -> QuietSource {
    try lock.withLock {
      attempts += 1
      if attempts <= failing { throw ProbeError.capture("synthetic preparation failure") }
      let action = activation
      let source = QuietSource()
      source.starting = { [weak recorder, weak source] in
        guard let recorder, let source else { return }
        try action?(recorder, source)
      }
      latest = source
      return source
    }
  }
}

private final class QuietSource: SystemCaptureStream, @unchecked Sendable {
  let native: SCStream? = nil
  let applicationName: String? = nil
  let bundleIdentifier: String? = nil
  var starting: (() throws -> Void)?
  /// OS が示す再生の有無（既定は不明）。
  private let playingLock = NSLock()
  private var playing: Bool?
  var playingOutput: Bool? { playingLock.withLock { playing } }
  func setPlaying(_ value: Bool?) { playingLock.withLock { playing = value } }
  func start() async throws { try starting?() }
  func stop() async throws {}
  func requestStop(_ completion: @escaping @Sendable (Error?) -> Void) { completion(nil) }
  func detach() throws {}
}

/// 実際の録音所有者・正規化 FIFO・共通ミキサーを通し、PC 音声の時刻を進める
/// 呼び出しだけを手で発行する。音声取得だけを制御用の入力に置き換える。
private struct QuietRecording {
  let root: URL
  let commits = RawSegmentCommitWorker()
  let writer: LiveWavSession
  let raw: RawRecordingSegments
  let recorder: SystemAudioRecorder
  let control = QuietControl()
  let origin: Int64

  init(root: URL, origin: Int64 = second) throws {
    self.root = root
    self.origin = origin
    let owner = UUID().uuidString.lowercased()
    writer = try LiveWavSession(output: root, owner: owner, commits: commits)
    raw = try RawRecordingSegments(
      output: root, owner: owner, lane: "system", commits: commits, wavSession: writer)
    let control = control
    recorder = SystemAudioRecorder(
      outputURL: root.appendingPathComponent("system.wav"), clock: try CaptureClockDomain.live(),
      retries: true,
      factory: { recorder, _ in
        while control.isHeld { try await Task.sleep(for: .milliseconds(5)) }
        return try control.make(recorder)
      }, now: { control.now() }, rawSegments: raw)
  }

  /// PC 音声の時刻を `origin + offset` まで進める観測を1回発行し、反映を待つ。
  func observe(through offset: Int64) throws {
    recorder.observeUnreceived(at: origin + offset + 250_000_000)
    try waitUntil("system frontier") { writer.captureGeometry().systemEnd == origin + offset }
    try raw.drainNormalization()
  }

  func waitUntil(_ label: String, _ condition: () -> Bool) throws {
    let deadline = ContinuousClock.now.advanced(by: .seconds(5))
    while !condition() {
      guard ContinuousClock.now < deadline else { throw ProbeError.capture("timed out: \(label)") }
      Thread.sleep(forTimeInterval: 0.005)
    }
  }

  var state: String? { recorder.snapshot().systemRecovery?.state }

  func end() {
    if let source = control.source { recorder.sourceEnded(source) }
  }

  func reconnect() throws {
    control.advance()
    recorder.maintain()
    try waitUntil("reconnection") { state == "connected" && !recorder.acquisitionPending }
  }

  func deliver(from source: QuietSource, at start: Int64, frames: Int) throws {
    let format = try XCTUnwrap(
      AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 16000, channels: 1, interleaved: false))
    let buffer = try XCTUnwrap(
      AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)))
    buffer.frameLength = AVAudioFrameCount(frames)
    for index in 0..<frames { buffer.floatChannelData![0][index] = 0.25 }
    var time = AudioTimeStamp()
    time.mHostTime = mach_absolute_time()
    time.mSampleTime = 0
    time.mFlags = [.hostTimeValid, .sampleTimeValid]
    recorder.receive(
      from: source,
      sampleBuffer: try CoreAudioTapSample.copy(buffer.audioBufferList, time: time, format: format),
      observation: .timestamp(start))
    try raw.drainNormalization()
  }

  /// マイクの音声を `first` 秒から `last` 秒まで渡す。波形の時刻原点は最初に受け付けた音声の
  /// 開始時刻で決まるため、PC 音声より前の時間を波形に含めたい試験は、先に短く渡しておく。
  func microphone(from first: Double, to last: Double) throws {
    let begin = Int(first * 16000)
    let total = Int(last * 16000)
    for start in stride(from: begin, to: total, by: 4000) {
      let count = min(4000, total - start)
      try writer.append(
        lane: "microphone", epoch: 0, pcm: [Int16](repeating: 3200, count: count),
        start: origin + Int64(start) * 62_500, end: origin + Int64(start + count) * 62_500,
        acquiredNanoseconds: 0)
    }
  }

  /// マイクを `seconds` 秒分まで渡し、確定した PC 音声の区間を返す。`fed` 秒までは
  /// `microphone(from:to:)` で渡し済みとする。
  func systemBins(microphoneSeconds seconds: Double, fed: Double = 0) throws -> [Int16] {
    try microphone(from: fed, to: seconds)
    return try XCTUnwrap(writer.waveformSnapshot()).systemBins
  }
}

final class UnreceivedSystemAudioTests: XCTestCase, @unchecked Sendable {
  private func directory() throws -> URL {
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(
      at: root, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
    let path = try XCTUnwrap(realpath(root.path, nil))
    defer { free(path) }
    return URL(fileURLWithPath: String(cString: path), isDirectory: true)
  }
  func testWriterPermitsOnlyExplicitCleanUnreceivedTestAndRetainsFailures() async throws {
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: root) }
    for mode in ["test", "ordinary", "failed-write", "failed-capture"] {
      let url = root.appendingPathComponent("\(mode).caf")
      let writer = SystemPCMWriter(outputURL: url)
      if mode == "failed-write" {
        writer.recordFailure(ProbeError.capture("synthetic write failure"))
      }
      if mode == "failed-capture" {
        writer.retainFailure(ProbeError.permission("synthetic denial"))
      }
      do {
        try await writer.finish(allowUnreceivedAudio: mode != "ordinary")
        XCTAssertEqual(mode, "test")
        try await writer.finish(allowUnreceivedAudio: true)
      } catch {
        XCTAssertNotEqual(mode, "test")
        let firstFailure = String(describing: error)
        do {
          try await writer.finish(allowUnreceivedAudio: true)
          XCTFail("retry must retain \(mode) failure")
        } catch { XCTAssertEqual(String(describing: error), firstFailure) }
      }
      XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
      XCTAssertEqual(writer.stats.frames, 0)
    }
  }

  func testCleanUnreceivedRecordingClosesEmptyRawProofWithoutCreatingAudio() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let owner = UUID().uuidString.lowercased()
    let raw = try RawRecordingSegments(output: root, owner: owner, lane: "system")
    let url = root.appendingPathComponent("system.caf")
    let writer = SystemPCMWriter(outputURL: url, rawSegments: raw)
    try await writer.finish(allowUnreceivedAudio: true)
    try await writer.finish(allowUnreceivedAudio: true)
    XCTAssertEqual(raw.snapshot().sealedFrames, 0)
    XCTAssertEqual(raw.snapshot().sealedSegments, 0)
    XCTAssertTrue(raw.snapshot().producerClosed)
    XCTAssertNil(raw.snapshot().failure)
    XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
  }

  func testOrdinaryUnreceivedManifestRequiresOwnedRawAndBothAcquisitionClosures() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let owner = UUID().uuidString.lowercased()
    let raw = try RawRecordingSegments(output: root, owner: owner, lane: "system")
    try raw.finish()
    func reading(_ value: Int64) -> CaptureClockReading {
      CaptureClockReading(
        hostBeforeNs: value, continuousNs: value + 10, utcMs: 1_700_000_000_000,
        hostAfterNs: value + 20)
    }
    let box = ReadingBox(reading(1_000_000_000))
    let clock = try CaptureClockDomain(units: MachTimeUnits(numerator: 1, denominator: 1)) {
      box.read()
    }
    var mic = TrackStats(callbackCount: 1, frames: 8000, sampleRate: 8000, channels: 2)
    mic.recordSavedClock(.timestamp(1_000_000_010), frames: 8000, sourceFrame: 0)
    var pc = TrackStats()
    pc.rawSegments = raw.snapshot()
    pc.systemRecovery = .init(state: "stopped", sourceEpoch: 1, interruptions: 0, reason: nil)
    box.set(reading(2_100_000_000))
    let micClosure = try clock.close(.microphone)
    let pcClosure = try clock.close(.system)
    let original = Manifest(
      schemaVersion: 4, scenario: "quiet-ordinary", captureMode: "system", backend: "coreaudio",
      targetPID: nil, targetPIDs: [], startedAtUTC: "synthetic", requestedDurationSeconds: nil,
      osVersion: "synthetic", architecture: "arm64", state: "saved", microphone: mic, system: pc,
      errors: [], recordingOwnerId: owner)
    for problem in ["raw", "owner", "capture", "callback", "format", "write", "state", "closure"] {
      var invalid = original
      switch problem {
      case "raw": invalid.system.rawSegments = nil
      case "owner": invalid.recordingOwnerId = UUID().uuidString.lowercased()
      case "capture": invalid.system.retainCaptureFailure(ProbeError.permission("synthetic denial"))
      case "callback": invalid.system.callbackCount = 1
      case "format": invalid.system.sampleRate = 8000
      case "write": invalid.system.appendFailures = 1
      case "state":
        invalid.system.systemRecovery = .init(
          state: "disconnected", sourceEpoch: 1, interruptions: 1, reason: "lost")
      default: break
      }
      XCTAssertThrowsError(
        try invalid.finalizeStoppedClock(
          clock, microphoneClosure: micClosure,
          systemClosure: problem == "closure" ? nil : pcClosure), problem)
    }
    var saved = original
    try saved.finalizeStoppedClock(clock, microphoneClosure: micClosure, systemClosure: pcClosure)
    XCTAssertEqual(saved.schemaVersion, 4)
    XCTAssertEqual(saved.systemAudioUnreceived, true)
    XCTAssertEqual(saved.system.clockSegments?.count, 0)
    XCTAssertEqual(saved.microphone.clockSegments?.last?.timelineEndUs, 1_000_000)
    XCTAssertEqual(saved.captureEnd?.endUs, 1_100_000)
  }

  func testOrdinaryUnreceivedMicrophoneManifestRequiresOwnedRawAndBothAcquisitionClosures()
    async throws
  {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let owner = UUID().uuidString.lowercased()
    let raw = try RawRecordingSegments(output: root, owner: owner, lane: "microphone")
    try raw.finish()
    func reading(_ value: Int64) -> CaptureClockReading {
      CaptureClockReading(
        hostBeforeNs: value, continuousNs: value + 10, utcMs: 1_700_000_000_000,
        hostAfterNs: value + 20)
    }
    let box = ReadingBox(reading(1_000_000_000))
    let clock = try CaptureClockDomain(units: MachTimeUnits(numerator: 1, denominator: 1)) {
      box.read()
    }
    var mic = TrackStats(callbackCount: 1, frames: 8000, sampleRate: 8000, channels: 2)
    mic.recordSavedClock(.timestamp(1_000_000_010), frames: 8000, sourceFrame: 0)
    var pc = TrackStats()
    pc.rawSegments = raw.snapshot()
    pc.microphoneRecovery = .init(state: "stopped", sourceEpoch: 1, interruptions: 0, reason: nil)
    box.set(reading(2_100_000_000))
    let micClosure = try clock.close(.system)
    let pcClosure = try clock.close(.microphone)
    let original = Manifest(
      schemaVersion: 4, scenario: "quiet-ordinary", captureMode: "system", backend: "coreaudio",
      targetPID: nil, targetPIDs: [], startedAtUTC: "synthetic", requestedDurationSeconds: nil,
      osVersion: "synthetic", architecture: "arm64", state: "saved", microphone: pc, system: mic,
      errors: [], recordingOwnerId: owner)
    for problem in ["raw", "owner", "capture", "callback", "format", "write", "state", "closure"] {
      var invalid = original
      switch problem {
      case "raw": invalid.microphone.rawSegments = nil
      case "owner": invalid.recordingOwnerId = UUID().uuidString.lowercased()
      case "capture":
        invalid.microphone.retainCaptureFailure(ProbeError.permission("synthetic denial"))
      case "callback": invalid.microphone.callbackCount = 1
      case "format": invalid.microphone.sampleRate = 8000
      case "write": invalid.microphone.appendFailures = 1
      case "state":
        invalid.microphone.microphoneRecovery = .init(
          state: "disconnected", sourceEpoch: 1, interruptions: 1, reason: "lost")
      default: break
      }
      XCTAssertThrowsError(
        try invalid.finalizeStoppedClock(
          clock, microphoneClosure: problem == "closure" ? nil : pcClosure,
          systemClosure: micClosure), problem)
    }
    var saved = original
    try saved.finalizeStoppedClock(clock, microphoneClosure: pcClosure, systemClosure: micClosure)
    XCTAssertEqual(saved.schemaVersion, 4)
    XCTAssertEqual(saved.microphoneAudioUnreceived, true)
    XCTAssertEqual(saved.microphone.clockSegments?.count, 0)
    XCTAssertEqual(saved.system.clockSegments?.last?.timelineEndUs, 1_000_000)
    XCTAssertEqual(saved.captureEnd?.endUs, 1_100_000)
  }

  func testTestClockUsesSavedMicrophoneOriginAndRejectsEmptyPCContradictions() throws {
    let reading = CaptureClockReading(
      hostBeforeNs: 10_000_000_000, continuousNs: 10_000_000_010,
      utcMs: 1_700_000_000_000, hostAfterNs: 10_000_000_020)
    let clock = try CaptureClockDomain(units: MachTimeUnits(numerator: 1, denominator: 1)) {
      reading
    }
    let window = try CaptureTestWindow(ownerId: "735027d4-a03e-43d3-830a-21e767dfaf88")
    try window.open(at: 1_000_000_000)
    let starting = window.metadata()
    var mic = TrackStats(callbackCount: 1, frames: 8000, sampleRate: 8000, channels: 2)
    mic.recordSavedClock(.timestamp(1_000_000_000), frames: 8000, sourceFrame: 0)
    let original = Manifest(
      schemaVersion: 4, scenario: "synthetic-unreceived-test", captureMode: "system",
      backend: "coreaudio", targetPID: nil, targetPIDs: [], startedAtUTC: "synthetic",
      requestedDurationSeconds: 5, osVersion: "synthetic", architecture: "arm64", state: "saved",
      microphone: mic, system: TrackStats(), errors: [], captureTest: starting)
    XCTAssertFalse(original.captureTest!.completed)
    window.finish(at: 6_000_000_000)
    var saved = original
    try saved.finalizeTestClock(clock, window: window)
    XCTAssertEqual(saved.captureTest?.completed, true)
    XCTAssertEqual(saved.systemAudioUnreceived, true)
    XCTAssertEqual(saved.system.clockSegments?.count, 0)
    XCTAssertEqual(saved.microphone.clockSegments?.first?.timelineStartUs, 0)
    XCTAssertNil(saved.system.firstCaptureNanoseconds)
    var received = original
    var pc = TrackStats(callbackCount: 1, frames: 8000, sampleRate: 8000, channels: 2)
    pc.recordSavedClock(.timestamp(1_100_000_000), frames: 8000, sourceFrame: 0)
    received.system = pc
    try received.finalizeTestClock(clock, window: window)
    XCTAssertEqual(received.captureTest?.completed, true)
    XCTAssertNil(received.systemAudioUnreceived)
    XCTAssertEqual(received.system.clockSegments?.first?.timelineStartUs, 100_000)
    XCTAssertEqual(received.microphone.clockSegments?.first?.timelineStartUs, 0)
    var pcOnly = original
    pcOnly.system = original.microphone
    pcOnly.microphone = TrackStats()
    try pcOnly.finalizeTestClock(clock, window: window)
    XCTAssertEqual(pcOnly.microphoneAudioUnreceived, true)
    XCTAssertEqual(pcOnly.microphone.clockSegments?.count, 0)
    XCTAssertEqual(pcOnly.system.clockSegments?.first?.timelineStartUs, 0)
    for kind in [
      "no-test", "wrong-window", "wrong-owner", "format", "write", "capture", "callback", "no-mic",
    ] {
      var changed = original
      switch kind {
      case "no-test": changed.captureTest = nil
      case "wrong-window":
        changed.captureTest = CaptureTestMetadata(
          ownerId: window.ownerId, windowStartNs: 1, windowEndNs: 5_000_000_001,
          firstSavedCaptureNs: nil, completed: false)
      case "wrong-owner":
        changed.captureTest = CaptureTestMetadata(
          ownerId: "635027d4-a03e-43d3-830a-21e767dfaf88", windowStartNs: 1_000_000_000,
          windowEndNs: 6_000_000_000, firstSavedCaptureNs: nil, completed: true)
      case "format": changed.system.sampleRate = 8000
      case "write": changed.system.appendFailures = 1
      case "capture": changed.system.retainCaptureFailure(ProbeError.capture("lost acquisition"))
      case "callback": changed.system.callbackCount = 1
      default: changed.microphone = TrackStats()
      }
      XCTAssertThrowsError(try changed.finalizeTestClock(clock, window: window), kind)
    }
    var ordinary = original
    XCTAssertThrowsError(try ordinary.finalizeClock(clock))

    let unfinished = try CaptureTestWindow(ownerId: window.ownerId)
    try unfinished.open(at: 1_000_000_000)
    for earlyStop in [false, true] {
      if earlyStop { unfinished.finish(at: 5_999_999_999) }
      var changed = original
      XCTAssertThrowsError(try changed.finalizeTestClock(clock, window: unfinished))
    }
  }

  private let gap = [Int16](repeating: -2, count: 4)
  private let quiet = [Int16](repeating: -1, count: 4)

  func testQuietNeedsAConnectedPreviousFrontierOfTheSameAcquisition() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let recording = try QuietRecording(root: root)
    recording.control.failAttempts(1)
    do {
      try await recording.recorder.start(targetPID: nil)
      XCTFail("preparation must fail")
    } catch {}
    XCTAssertEqual(recording.state, "unavailable")

    // ストリームがない間は、続けて時刻を進めても無音にしない。
    try recording.observe(through: 1 * second)
    try recording.observe(through: 2 * second)
    try recording.reconnect()
    // 準備中に止まっていた時刻を進める、接続直後の最初の呼び出し。
    try recording.observe(through: 3 * second)
    try recording.observe(through: 4 * second)

    // 取得し直しの間は時刻を進めず、接続の世代が変わった直後も無音にしない。
    recording.end()
    recording.control.hold(true)
    recording.control.advance()
    recording.recorder.maintain()
    XCTAssertTrue(recording.recorder.acquisitionPending)
    recording.recorder.observeUnreceived(at: recording.origin + 20 * second)
    try recording.raw.drainNormalization()
    XCTAssertEqual(recording.writer.captureGeometry().systemEnd, recording.origin + 4 * second)
    recording.control.hold(false)
    try recording.waitUntil("replacement") {
      recording.state == "connected" && !recording.recorder.acquisitionPending
    }
    try recording.observe(through: 5 * second)
    try recording.observe(through: 6 * second)

    // 切断した取得を所有したままの呼び出し。
    recording.end()
    XCTAssertEqual(recording.state, "disconnected")
    try recording.observe(through: 7 * second)

    XCTAssertEqual(
      try recording.systemBins(microphoneSeconds: 7),
      gap + gap + gap + quiet + gap + quiet + gap)
    _ = try? await recording.recorder.stopRecording()
  }

  /// 無音で 2秒まで進めた後に 2.35秒から始まる PC 音声を渡し、区間を返す。
  private func resumption(
    _ between: (QuietRecording, QuietSource) async throws -> QuietSource
  ) async throws -> [Int16] {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    // 録音側は受け付けた PCM の後の観測を省くため、実際の時計に合わせる。
    let origin = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    let recording = try QuietRecording(root: root, origin: origin)
    try await recording.recorder.start(targetPID: nil)
    // 波形の原点を録音の開始に置くため、PC 音声より先にマイクの音声を受け付ける。
    try recording.microphone(from: 0, to: 0.25)
    try recording.observe(through: 1 * second)
    try recording.observe(through: 2 * second)
    let source = try await between(recording, try XCTUnwrap(recording.control.source))
    // 変換器が短い入力を保持しても、同じ条件が最初の出力に適用される。
    try recording.deliver(from: source, at: origin + 2_350_000_000, frames: 8)
    try recording.deliver(from: source, at: origin + 2_350_500_000, frames: 8000)
    let bins = try recording.systemBins(microphoneSeconds: 3, fed: 0.25)
    _ = try? await recording.recorder.stopRecording()
    XCTAssertGreaterThan(bins.count, 9, "\(bins)")
    XCTAssertGreaterThan(bins[9], 0, "\(bins)")
    return Array(bins.prefix(9))
  }

  /// OS が再生中と示す間は、受付の遅れかもしれないため位置を進めず、5 秒受け付けなければ
  /// 無音とみなして進める。再生していない、または情報がなければ、接続中の継続だけで無音にする。
  func testPlayingOutputWaitsForDeliveryThenOverridesAfterFiveSeconds() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let origin = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    let recording = try QuietRecording(root: root, origin: origin)
    try await recording.recorder.start(targetPID: nil)
    let source = try XCTUnwrap(recording.control.source)
    // 接続直後の最初の更新は無音ではない（空白）。その後は接続中の継続。
    try recording.observe(through: 1 * second)
    source.setPlaying(false)
    try recording.observe(through: 2 * second)
    XCTAssertEqual(recording.raw.silenceFill.playingOverrides, 0)
    // 再生中: 5 秒未満は待つ。位置は進まない。
    source.setPlaying(true)
    recording.recorder.observeUnreceived(at: recording.origin + 4 * second)
    try recording.raw.drainNormalization()
    XCTAssertEqual(recording.writer.captureGeometry().systemEnd, recording.origin + 2 * second)
    // 5 秒受け付けなければ無音とみなして進め、数える。
    try recording.observe(through: 6 * second)
    XCTAssertEqual(recording.raw.silenceFill.playingOverrides, 1)
    // 情報が取れなくなれば、接続中の継続で無音にする。
    source.setPlaying(nil)
    try recording.observe(through: 7 * second)
    XCTAssertEqual(recording.raw.silenceFill.playingOverrides, 1)
    XCTAssertEqual(
      try recording.systemBins(microphoneSeconds: 7),
      gap + quiet + quiet + quiet + quiet + quiet + quiet)
    _ = try? await recording.recorder.stopRecording()
  }

  func testPlaybackAfterSilenceStaysQuietUpToTheFirstPCM() async throws {
    let bins = try await resumption { _, source in source }
    XCTAssertEqual(bins, gap + quiet + [-1])
  }

  func testPlaybackFromANewAcquisitionDoesNotExtendTheEarlierQuiet() async throws {
    let bins = try await resumption { recording, _ in
      recording.end()
      try recording.reconnect()
      return try XCTUnwrap(recording.control.source)
    }
    XCTAssertEqual(bins, gap + quiet + [-2])
  }

  func testPlaybackAfterRefusedPCMDoesNotExtendTheEarlierQuiet() async throws {
    let bins = try await resumption { recording, source in
      var reserved: Int64 = 0
      while recording.commits.reserveAcquired(lane: "system", nanoseconds: second) {
        reserved += second
      }
      try recording.deliver(from: source, at: recording.origin + 2_050_000_000, frames: 800)
      recording.commits.releaseAcquired(lane: "system", nanoseconds: reserved)
      return source
    }
    XCTAssertEqual(bins, gap + quiet + [-2])
  }

  func testPlaybackAfterAFrontierThatWasNotQuietStaysBlank() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let origin = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    let recording = try QuietRecording(root: root, origin: origin)
    try await recording.recorder.start(targetPID: nil)
    // 波形の原点を録音の開始に置くため、PC 音声より先にマイクの音声を受け付ける。
    try recording.microphone(from: 0, to: 0.25)
    // 接続直後の最初の更新は無音ではない。
    try recording.observe(through: 1 * second)
    try recording.deliver(
      from: try XCTUnwrap(recording.control.source), at: origin + 1_350_000_000, frames: 8000)
    let bins = try recording.systemBins(microphoneSeconds: 2, fed: 0.25)
    XCTAssertEqual(Array(bins.prefix(5)), gap + [-2])
    _ = try? await recording.recorder.stopRecording()
  }

  func testSilenceAfterReconnectionIsQuietWhileTheLevelStaysUnavailable() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let recording = try QuietRecording(root: root)
    try await recording.recorder.start(targetPID: nil)
    recording.end()
    try recording.reconnect()
    try recording.observe(through: 1 * second)
    try recording.observe(through: 2 * second)
    XCTAssertEqual(try recording.systemBins(microphoneSeconds: 2), gap + quiet)

    let now = recording.origin + 2 * second + 500_000_000
    // 無効になった音量値は、次の PCM まで unavailable のまま残る。
    let level = recording.recorder.snapshot().inputLevel.snapshot(at: now)
    XCTAssertEqual(level.state, "unavailable")
    XCTAssertEqual(
      InputLevelTrack.system(
        level, snapshot: recording.writer.waveformSnapshot(), nowNanoseconds: now, connected: true
      ).state, "quiet")
    _ = try? await recording.recorder.stopRecording()
  }

  func testPublishedQuietEndsAtDisconnectionWhileTheQuietRangeIsStillRecent() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    // 発行側は実際の時計で無音範囲の新しさを測る。範囲の終わりを少し先に置き、
    // 切断後の発行でも1秒以内に保つ。
    let origin = try XCTUnwrap(PCMInputLevel.nowNanoseconds()) + 3 * second
    let recording = try QuietRecording(root: root, origin: origin)
    try await recording.recorder.start(targetPID: nil)
    try recording.observe(through: 1 * second)
    try recording.observe(through: 2 * second)
    XCTAssertEqual(try recording.systemBins(microphoneSeconds: 2), gap + quiet)

    func published() throws -> (system: String?, quietThrough: Int64) {
      let writer = recording.writer
      let recorder = recording.recorder
      let levels = try LevelLineCapture()
      let publisher = CaptureTelemetryPublisher(
        output: root, levels: levels.writer, owner: UUID().uuidString.lowercased(),
        publishesStatus: false,
        snapshots: { (TrackStats(), recorder.snapshot()) },
        waveform: { writer.waveformSnapshot() })
      publisher.start()
      publisher.stop()
      let value = try XCTUnwrap(try levels.objects().last)
      return (
        (value["system"] as? [String: Any])?["state"] as? String,
        try XCTUnwrap(writer.waveformSnapshot()).quiet_through_ns
      )
    }
    XCTAssertEqual(try published().system, "quiet")
    recording.end()
    XCTAssertEqual(recording.state, "disconnected")
    let after = try published()
    XCTAssertGreaterThanOrEqual(
      after.quietThrough, try XCTUnwrap(PCMInputLevel.nowNanoseconds()) - second)
    XCTAssertEqual(after.system, "unavailable")
    _ = try? await recording.recorder.stopRecording()
  }

  func testPCMSavedWhileConnectedLetsTheNextSilenceBeQuiet() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    // 録音側は直近に PCM を受けた間の観測を省くため、実際の時計を使う。
    let origin = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    let recording = try QuietRecording(root: root, origin: origin)
    try await recording.recorder.start(targetPID: nil)
    let source = try XCTUnwrap(recording.control.source)
    try recording.deliver(from: source, at: origin, frames: 8000)
    try recording.observe(through: 2 * second)
    let bins = try recording.systemBins(microphoneSeconds: 2)
    XCTAssertEqual(bins.count, 8)
    XCTAssertTrue(bins.prefix(2).allSatisfy { $0 > 0 }, "\(bins)")
    XCTAssertEqual(Array(bins.dropFirst(2)), [Int16](repeating: -1, count: 6))
    _ = try? await recording.recorder.stopRecording()
  }

  func testPCMBeforeActivationDoesNotMakeTheFirstSilenceQuiet() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let origin = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    let recording = try QuietRecording(root: root, origin: origin)
    let deliver = recording
    recording.control.beforeActivation { _, source in
      try deliver.deliver(from: source, at: origin, frames: 8000)
    }
    try await recording.recorder.start(targetPID: nil)
    XCTAssertEqual(recording.state, "connected")
    // 直前の PCM のため省かれる観測は、位置を進めた記録にしない。
    recording.recorder.observeUnreceived(at: origin + second / 2)
    try recording.observe(through: 2 * second)
    try recording.observe(through: 3 * second)
    let bins = try recording.systemBins(microphoneSeconds: 3)
    XCTAssertTrue(bins.prefix(2).allSatisfy { $0 > 0 }, "\(bins)")
    XCTAssertEqual(Array(bins.dropFirst(2)), [Int16](repeating: -2, count: 6) + quiet)
    _ = try? await recording.recorder.stopRecording()
  }

  /// 保存が120秒以上遅れて受け付けなかった PC 音声は、再生がない区間ではない。
  func testPCMRefusedByStorageBacklogIsNeverReportedAsQuiet() async throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let recording = try QuietRecording(root: root)
    try await recording.recorder.start(targetPID: nil)
    let source = try XCTUnwrap(recording.control.source)
    try recording.observe(through: 1 * second)
    try recording.observe(through: 2 * second)
    var reserved: Int64 = 0
    while recording.commits.reserveAcquired(lane: "system", nanoseconds: second) {
      reserved += second
    }
    try recording.deliver(from: source, at: recording.origin + 2 * second, frames: 8000)
    recording.commits.releaseAcquired(lane: "system", nanoseconds: reserved)
    // 受け付けなかった範囲を越えるまでは無音にしない。
    try recording.observe(through: 2 * second + 250_000_000)
    try recording.observe(through: 3 * second)
    try recording.observe(through: 4 * second)
    XCTAssertEqual(
      try recording.systemBins(microphoneSeconds: 4), gap + quiet + gap + quiet)
    _ = try? await recording.recorder.stopRecording()
  }
}

extension MonWaveformSnapshot {
  var microphoneBins: [Int16] {
    withUnsafeBytes(of: microphone) { Array($0.bindMemory(to: Int16.self).prefix(Int(count))) }
  }
  var systemBins: [Int16] {
    withUnsafeBytes(of: system) { Array($0.bindMemory(to: Int16.self).prefix(Int(count))) }
  }
}
