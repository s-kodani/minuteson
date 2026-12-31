import AVFoundation
import CoreAudio
import Darwin
import Foundation
import XCTest

@testable import MONMacOSCapture

private final class StartupConditions: @unchecked Sendable {
  private let lock = NSLock()
  private var allowed = true
  private var authorization: AVAuthorizationStatus = .authorized
  private var requested = 0
  private var connected = true
  func mayContinue() -> Bool { lock.withLock { allowed } }
  func requestStop() { lock.withLock { allowed = false } }
  func permission() -> AVAuthorizationStatus { lock.withLock { authorization } }
  func setPermission(_ value: AVAuthorizationStatus) { lock.withLock { authorization = value } }
  func requestedPermission() { lock.withLock { requested += 1 } }
  var requests: Int { lock.withLock { requested } }
  func disconnect() { lock.withLock { connected = false } }
  func connect() { lock.withLock { connected = true } }
  var deviceConnected: Bool { lock.withLock { connected } }
}

private final class StartupClock: @unchecked Sendable {
  private let lock = NSLock()
  private var host: Int64 = 1_000_000_000
  func set(_ value: Int64) { lock.withLock { host = value } }
  func read() -> CaptureClockReading {
    lock.withLock {
      CaptureClockReading(
        hostBeforeNs: host, continuousNs: host + 510,
        utcMs: 1_700_000_000_000, hostAfterNs: host + 20)
    }
  }
  func domain() throws -> CaptureClockDomain {
    try CaptureClockDomain(units: MachTimeUnits(numerator: 1, denominator: 1), read: read)
  }
}

private final class StartupControlClock: @unchecked Sendable {
  private let lock = NSLock()
  private var instant = ContinuousClock.now
  func read() -> ContinuousClock.Instant { lock.withLock { instant } }
  func advance(_ milliseconds: Int = 100) {
    lock.withLock { instant = instant.advanced(by: .milliseconds(milliseconds)) }
  }
  func settle(_ recorder: MicrophoneRecorder) {
    for _ in 0..<3 {
      advance()
      recorder.maintain()
    }
  }
}

private final class StartupFactory: @unchecked Sendable {
  private let lock = NSLock()
  private let engines: [SilentMicrophoneEngine]
  private var count = 0
  init(_ engines: [SilentMicrophoneEngine]) { self.engines = engines }
  func make() throws -> any MicrophoneCaptureEngine {
    try lock.withLock {
      guard count < engines.count else { throw ProbeError.capture("unexpected new engine") }
      let engine = engines[count]
      count += 1
      return engine
    }
  }
  var calls: Int { lock.withLock { count } }
}

private final class StartupDeviceCatalog: @unchecked Sendable {
  private let lock = NSLock()
  private var defaultUID = "first"
  func setDefault(_ uid: String) { lock.withLock { defaultUID = uid } }
  func read() -> CaptureInputDevices {
    let current = lock.withLock { defaultUID }
    return CaptureInputDevices(
      microphonePermission: "authorized",
      devices: [
        CaptureInputDevice(
          uid: "first", name: "First", isDefault: current == "first", objectID: 11),
        CaptureInputDevice(
          uid: "second", name: "Second", isDefault: current == "second", objectID: 12),
      ])
  }
}

/// Synthetic buffers and metadata only. This adapter never creates an
/// AVAudioEngine, Core Audio input unit, OS prompt or hardware recording.
private final class SilentMicrophoneEngine: MicrophoneCaptureEngine, @unchecked Sendable {
  private let lock = NSLock()
  private var format = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1)!
  private var running = false
  private var binding: MicrophoneRecovery.Binding?
  private var uid: String?
  private var objectID: AudioObjectID?
  private var observer: (@Sendable () -> Void)?
  private var tap: (@Sendable (AVAudioPCMBuffer, AVAudioTime) -> Void)?
  private var starts = 0, stops = 0, removals = 0, verifies = 0, runningReads = 0
  private var inNotification = false, controlInNotification = false
  private var proofPending = false
  var onPrepare: (@Sendable (SilentMicrophoneEngine) -> Void)?
  var onInstall: (@Sendable () throws -> Void)?
  var onStart: (@Sendable (SilentMicrophoneEngine, Int) throws -> Void)?
  var onVerify: (@Sendable (SilentMicrophoneEngine, Int) -> Void)?
  var onStop: (@Sendable () throws -> Void)?
  var inputFormat: AVAudioFormat { lock.withLock { format } }
  var isRunning: Bool {
    lock.withLock {
      runningReads += 1
      return running
    }
  }
  var runningReadCount: Int { lock.withLock { runningReads } }
  var startCount: Int { lock.withLock { starts } }
  var stopCount: Int { lock.withLock { stops } }
  var removalCount: Int { lock.withLock { removals } }
  var verificationCount: Int { lock.withLock { verifies } }
  var hasObserver: Bool { lock.withLock { observer != nil } }
  var hasTap: Bool { lock.withLock { tap != nil } }
  var controlledInNotification: Bool { lock.withLock { controlInNotification } }
  var selectedBinding: MicrophoneRecovery.Binding? { lock.withLock { binding } }
  func setFormat(_ value: AVAudioFormat) { lock.withLock { format = value } }
  func setRunning(_ value: Bool) { lock.withLock { running = value } }
  func setProofPending(_ value: Bool) { lock.withLock { proofPending = value } }
  func setIdentity(uid: String, objectID: AudioObjectID) {
    lock.withLock {
      self.uid = uid
      self.objectID = objectID
    }
  }
  func selectDevice(_ binding: MicrophoneRecovery.Binding) throws {
    lock.withLock {
      self.binding = binding
      uid = binding.uid
      objectID = binding.objectID
    }
    try verifyDevice(binding)
  }
  func verifyDevice(_ binding: MicrophoneRecovery.Binding) throws {
    let count = lock.withLock {
      verifies += 1
      return verifies
    }
    onVerify?(self, count)
    try lock.withLock {
      if proofPending { throw MicrophoneDeviceProofPending() }
      guard uid == binding.uid, objectID == binding.objectID else {
        throw ProbeError.capture("synthetic microphone identity changed")
      }
    }
  }
  func observeConfiguration(_ handler: (@Sendable () -> Void)?) {
    lock.withLock { observer = handler }
  }
  func installTap(
    format: AVAudioFormat, handler: @escaping @Sendable (AVAudioPCMBuffer, AVAudioTime) -> Void
  ) throws {
    try onInstall?()
    lock.withLock { tap = handler }
  }
  func savedTap() -> (@Sendable (AVAudioPCMBuffer, AVAudioTime) -> Void)? {
    lock.withLock { tap }
  }
  func savedObserver() -> (@Sendable () -> Void)? { lock.withLock { observer } }
  func notify(stopped: Bool = false) {
    let handler = lock.withLock {
      if stopped { running = false }
      inNotification = true
      return observer
    }
    handler?()
    lock.withLock { inNotification = false }
  }
  func prepare() {
    lock.withLock { if inNotification { controlInNotification = true } }
    onPrepare?(self)
  }
  func start() throws {
    let count = lock.withLock {
      if inNotification { controlInNotification = true }
      starts += 1
      running = true
      return starts
    }
    try onStart?(self, count)
  }
  func removeTap() {
    lock.withLock {
      if inNotification { controlInNotification = true }
      removals += 1
      tap = nil
    }
  }
  func stop() throws {
    try onStop?()
    lock.withLock {
      if inNotification { controlInNotification = true }
      stops += 1
      running = false
    }
  }
  func emit(
    frames: AVAudioFrameCount = 480, sampleTime: AVAudioFramePosition = 0,
    host: UInt64? = nil
  ) throws {
    let callback = savedTap()
    let buffer = try Self.pcm(format: inputFormat, frames: frames)
    let when =
      host.map {
        AVAudioTime(hostTime: $0, sampleTime: sampleTime, atRate: buffer.format.sampleRate)
      } ?? AVAudioTime(sampleTime: sampleTime, atRate: buffer.format.sampleRate)
    callback?(buffer, when)
  }
  static func pcm(format: AVAudioFormat, frames: AVAudioFrameCount = 480) throws
    -> AVAudioPCMBuffer
  {
    let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames))
    buffer.frameLength = frames
    for channel in 0..<Int(format.channelCount) {
      if let samples = buffer.floatChannelData?[channel] {
        for index in 0..<Int(frames) { samples[index] = 0.125 }
      }
    }
    return buffer
  }
}

final class MicrophoneStartupTests: XCTestCase, @unchecked Sendable {
  private static func devices() -> CaptureInputDevices {
    CaptureInputDevices(
      microphonePermission: "authorized",
      devices: [
        CaptureInputDevice(uid: "other-default", name: "same name", isDefault: true, objectID: 1),
        CaptureInputDevice(uid: "frozen-mic", name: "same name", isDefault: false, objectID: 2),
      ])
  }
  private func directory() throws -> URL {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent(
      "mon-silent-microphone-startup-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false)
    return url
  }

  func testAutomaticDefaultChangeRetiresOldCallbacksAndKeepsOneSavedTrack() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let old = SilentMicrophoneEngine()
    let next = SilentMicrophoneEngine()
    let catalog = StartupDeviceCatalog()
    let factory = StartupFactory([old, next])
    let control = StartupControlClock()
    let time = StartupClock()
    let recorder = MicrophoneRecorder(
      outputURL: dir.appendingPathComponent("microphone.caf"), clock: try time.domain(),
      microphoneUID: nil, controlNow: control.read, makeEngine: factory.make,
      devices: catalog.read, permission: { .authorized },
      requestPermission: {
        XCTFail("synthetic microphone switching must not request OS permission")
        return false
      })
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try old.emit(host: 1_000_000_000)
    let retiredCallback = try XCTUnwrap(old.savedTap())
    let originalEpoch = try XCTUnwrap(recorder.snapshot().microphoneRecovery?.sourceEpoch)
    XCTAssertEqual(recorder.deviceUID, "first")
    XCTAssertEqual(recorder.snapshot().frames, 480)

    catalog.setDefault("second")
    control.advance()
    recorder.maintain()
    XCTAssertEqual(recorder.deviceUID, "second")
    XCTAssertEqual(factory.calls, 2)
    XCTAssertFalse(old.isRunning)
    let stale = try SilentMicrophoneEngine.pcm(format: old.inputFormat)
    retiredCallback(stale, AVAudioTime(hostTime: 1_020_000_000, sampleTime: 480, atRate: 48000))
    XCTAssertEqual(recorder.snapshot().frames, 480)
    control.settle(recorder)
    time.set(1_030_000_000)
    try next.emit(host: 1_030_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 960)
    XCTAssertGreaterThan(
      try XCTUnwrap(recorder.snapshot().microphoneRecovery?.sourceEpoch), originalEpoch)
    XCTAssertEqual(
      try AVAudioFile(forReading: dir.appendingPathComponent("microphone.caf")).length, 960)
  }

  private final class SilentAutomaticChoice: @unchecked Sendable {
    private let lock = NSLock()
    private var uid = "first"
    private var evaluations = 0
    func use(_ uid: String) { lock.withLock { self.uid = uid } }
    var count: Int { lock.withLock { evaluations } }
    func choose(_ devices: [CaptureInputDevice]) throws -> InputDevices.AutomaticChoice {
      let uid = lock.withLock {
        evaluations += 1
        return self.uid
      }
      return InputDevices.AutomaticChoice(
        device: try InputDevices.choose(uid, from: devices), source: .application)
    }
  }

  func testAutomaticChoiceAndDeviceProofRunAboutOncePerSecondAndStillFollowASwitch() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let old = SilentMicrophoneEngine()
    let next = SilentMicrophoneEngine()
    let catalog = StartupDeviceCatalog()
    let choice = SilentAutomaticChoice()
    let factory = StartupFactory([old, next])
    let control = StartupControlClock()
    let time = StartupClock()
    let recorder = MicrophoneRecorder(
      outputURL: dir.appendingPathComponent("microphone.caf"), clock: try time.domain(),
      microphoneUID: nil, controlNow: control.read, makeEngine: factory.make,
      devices: catalog.read, permission: { .authorized }, automaticChoice: choice.choose)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try old.emit(host: 1_000_000_000)
    let evaluations = choice.count
    // 制御ループ（maintain）の中の読み取りだけを数える。
    var verifications = 0
    var runningReads = 0
    // 3 秒ぶんの制御ループ。PCM は届き続ける。
    for index in 1...30 {
      control.advance()
      let verified = old.verificationCount
      let read = old.runningReadCount
      recorder.maintain()
      verifications += old.verificationCount - verified
      runningReads += old.runningReadCount - read
      let host = Int64(1_000_000_000 + index * 10_000_000)
      time.set(host)
      try old.emit(sampleTime: Int64(index * 480), host: UInt64(host))
    }
    XCTAssertLessThanOrEqual(choice.count - evaluations, 3, "process enumeration")
    XCTAssertLessThanOrEqual(verifications, 3, "device property reads")
    XCTAssertLessThanOrEqual(runningReads, 3, "running state reads")
    XCTAssertEqual(factory.calls, 1)

    // 会議アプリが使うマイクの切り替えには、最大 1 秒で追従する。
    choice.use("second")
    for _ in 0..<10 where recorder.deviceUID == "first" {
      control.advance()
      recorder.maintain()
    }
    XCTAssertEqual(recorder.deviceUID, "second")
    XCTAssertEqual(factory.calls, 2)
  }

  func testInputChangeWithoutANotificationIsFoundWithinOneSecond() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let old = SilentMicrophoneEngine()
    let next = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let time = StartupClock()
    let factory = StartupFactory([old, next])
    let recorder = recorder(dir, old, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try old.emit(host: 1_000_000_000)
    recorder.maintain()
    old.setFormat(AVAudioFormat(standardFormatWithSampleRate: 16000, channels: 1)!)
    control.advance(1000)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 2)
    XCTAssertFalse(old.isRunning)
  }

  /// PC 音声が再取得しない経路（計測用の probe）では、マイクも再取得しない。
  func testARecorderThatDoesNotRetryInputsKeepsItsFirstAcquisition() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let old = SilentMicrophoneEngine()
    let next = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let time = StartupClock()
    let factory = StartupFactory([old, next])
    let recorder = recorder(
      dir, old, clock: try time.domain(), factory: factory, control: control, retries: false)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try old.emit(host: 1_000_000_000)
    recorder.maintain()
    old.setFormat(AVAudioFormat(standardFormatWithSampleRate: 16000, channels: 1)!)
    control.advance(1000)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 1)
  }

  func testInvalidMicrophonePCMReacquiresWithoutPoisoningWriterOrAcceptingOldCallbacks()
    async throws
  {
    for value in [Float.nan, .infinity, 17] {
      let created = try directory()
      defer { try? FileManager.default.removeItem(at: created) }
      let canonical = try XCTUnwrap(realpath(created.path, nil))
      defer { free(canonical) }
      let dir = URL(fileURLWithPath: String(cString: canonical), isDirectory: true)
      let old = SilentMicrophoneEngine()
      let next = SilentMicrophoneEngine()
      let third = SilentMicrophoneEngine()
      let factory = StartupFactory([old, next, third])
      let catalog = StartupDeviceCatalog()
      let control = StartupControlClock()
      let time = StartupClock()
      let commits = RawSegmentCommitWorker()
      let raw = try RawRecordingSegments(
        output: dir, owner: "735027d4-a03e-43d3-830a-21e767dfaf88", lane: "microphone",
        commits: commits)
      let recorder = MicrophoneRecorder(
        outputURL: dir.appendingPathComponent("microphone.caf"),
        clock: try time.domain(), rawSegments: raw, controlNow: control.read,
        makeEngine: factory.make, devices: catalog.read, permission: { .authorized })
      defer { recorder.stop() }
      try await recorder.start()
      control.settle(recorder)
      try old.emit(host: 1_000_000_000)
      let stale = old.savedTap()
      let bad = try SilentMicrophoneEngine.pcm(format: old.inputFormat)
      bad.floatChannelData![0][0] = value
      time.set(1_010_000_000)
      stale?(bad, AVAudioTime(hostTime: 1_010_000_000, sampleTime: 480, atRate: 48000))
      XCTAssertEqual(recorder.snapshot().microphoneRecovery?.reason, "invalid_audio_data")
      XCTAssertNil(recorder.snapshot().captureFailure)
      XCTAssertEqual(recorder.snapshot().appendFailures, 0)
      recorder.maintain()
      XCTAssertFalse(old.isRunning)
      XCTAssertEqual(factory.calls, 1)
      control.advance(999)
      recorder.maintain()
      XCTAssertEqual(factory.calls, 1)
      control.advance(1)
      recorder.maintain()
      XCTAssertEqual(factory.calls, 2)
      control.settle(recorder)
      time.set(1_030_000_000)
      try next.emit(host: 1_030_000_000)
      stale?(bad, AVAudioTime(hostTime: 1_020_000_000, sampleTime: 960, atRate: 48000))
      XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
      control.advance(3000)
      recorder.maintain()
      XCTAssertFalse(next.isRunning)
      XCTAssertEqual(factory.calls, 2)
      control.advance(1999)
      recorder.maintain()
      XCTAssertEqual(factory.calls, 2, "a short recovery must not reset the two-second backoff")
      control.advance(1)
      recorder.maintain()
      XCTAssertEqual(factory.calls, 3)
      control.settle(recorder)
      recorder.stop()
      XCTAssertEqual(recorder.snapshot().frames, 320)
      XCTAssertNil(raw.snapshot().failure)
      XCTAssertEqual(commits.pending(lane: "microphone").nanoseconds, 0)
      try raw.verifyClosed(expected: recorder.snapshot())
    }
  }

  func testAutomaticDifferentRateNormalizesIntoTheExistingMicrophoneTrack() async throws {
    let created = try directory()
    let canonical = try XCTUnwrap(realpath(created.path, nil))
    defer { free(canonical) }
    let dir = URL(fileURLWithPath: String(cString: canonical), isDirectory: true)
    defer { try? FileManager.default.removeItem(at: dir) }
    let old = SilentMicrophoneEngine()
    let next = SilentMicrophoneEngine()
    next.setFormat(AVAudioFormat(standardFormatWithSampleRate: 44100, channels: 2)!)
    let catalog = StartupDeviceCatalog()
    let factory = StartupFactory([old, next])
    let control = StartupControlClock()
    let time = StartupClock()
    let commits = RawSegmentCommitWorker()
    let raw = try RawRecordingSegments(
      output: dir, owner: "735027d4-a03e-43d3-830a-21e767dfaf88", lane: "microphone",
      commits: commits)
    let recorder = MicrophoneRecorder(
      outputURL: dir.appendingPathComponent("microphone.caf"),
      clock: try time.domain(), microphoneUID: nil,
      rawSegments: raw, controlNow: control.read, makeEngine: factory.make,
      devices: catalog.read, permission: { .authorized },
      requestPermission: {
        XCTFail("synthetic microphone switching must not request OS permission")
        return false
      })
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try old.emit(host: 1_000_000_000)
    try raw.drainAcceptedPCM()
    let firstSaved = recorder.snapshot().frames
    XCTAssertGreaterThan(firstSaved, 0)
    XCTAssertLessThanOrEqual(firstSaved, 160)
    catalog.setDefault("second")
    control.advance()
    recorder.maintain()
    XCTAssertEqual(factory.calls, 2)
    XCTAssertEqual(recorder.deviceUID, "second")
    XCTAssertEqual(recorder.snapshot().frames, firstSaved)
    XCTAssertFalse(old.isRunning)
    control.settle(recorder)
    time.set(1_030_000_000)
    try next.emit(frames: 441, host: 1_030_000_000)
    for index in 1..<20 {
      let host = Int64(1_030_000_000 + index * 10_000_000)
      time.set(host)
      try next.emit(frames: 441, sampleTime: Int64(index * 441), host: UInt64(host))
    }
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
    try raw.drainAcceptedPCM()
    XCTAssertGreaterThan(recorder.snapshot().frames, 3_100)
    recorder.stop()
    let recorded = recorder.snapshot().frames
    XCTAssertEqual(recorded, 3360)
    XCTAssertNil(raw.snapshot().failure)
    XCTAssertEqual(raw.snapshot().sealedFrames, recorded)
    XCTAssertEqual(commits.pending(lane: "microphone").nanoseconds, 0)
    XCTAssertFalse(
      FileManager.default.fileExists(atPath: dir.appendingPathComponent("microphone.caf").path))
    try raw.verifyClosed(expected: recorder.snapshot())
    let file = try AVAudioFile(
      forReading: dir.appendingPathComponent("raw-microphone-00000001.caf"))
    XCTAssertEqual(file.length, recorded)
    let saved = try XCTUnwrap(
      AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: AVAudioFrameCount(recorded))
    )
    try file.read(into: saved)
    XCTAssertEqual(saved.frameLength, AVAudioFrameCount(recorded))
    XCTAssertEqual(try XCTUnwrap(saved.floatChannelData)[0][600], 0.125, accuracy: 0.005)
  }

  @MainActor
  func testSessionStopsBothAcquisitionsBeforeMicrophoneDiskFlushIncludingSystemFailure()
    async throws
  {
    for failSystemStop in [false, true] {
      let created = try directory()
      defer { try? FileManager.default.removeItem(at: created) }
      let canonical = try XCTUnwrap(realpath(created.path, nil))
      defer { free(canonical) }
      let dir = URL(fileURLWithPath: String(cString: canonical), isDirectory: true)
      let time = StartupClock()
      let clock = try time.domain()
      let native = RawRecordingSegments.StorageIO()
      let raw = try RawRecordingSegments(
        output: dir, owner: UUID().uuidString.lowercased(), lane: "microphone",
        storageIO: .init(
          write: native.write,
          synchronize: { descriptor in
            // Simulate two minutes spent in durable IO without sleeping. Native
            // closure receipts must already be frozen before this callback runs.
            time.set(121_100_000_000)
            try native.synchronize(descriptor)
          }))
      let engine = SilentMicrophoneEngine()
      let control = StartupControlClock()
      let microphone = MicrophoneRecorder(
        outputURL: dir.appendingPathComponent("microphone.caf"), clock: clock,
        microphoneUID: "frozen-mic", rawSegments: raw, controlNow: control.read,
        makeEngine: { engine }, devices: Self.devices, permission: { .authorized },
        requestPermission: { false })
      defer { microphone.stop() }
      try await microphone.start()
      control.settle(microphone)
      try engine.emit(host: 1_000_000_000)
      try raw.drainNormalization()
      let origin = try XCTUnwrap(microphone.snapshot().firstCaptureNanoseconds)
      time.set(1_100_000_000)
      var systemClosure: CaptureClosure?
      do {
        systemClosure = try await CaptureSession.stopInputs(microphone: microphone) {
          XCTAssertFalse(engine.isRunning)
          XCTAssertNotNil(microphone.captureClosure)
          XCTAssertFalse(raw.snapshot().producerClosed)
          XCTAssertEqual(time.read().continuousNs, 1_100_000_510)
          if failSystemStop { throw ProbeError.capture("synthetic system stop failed") }
          return try clock.close(.system)
        }
        XCTAssertFalse(failSystemStop)
      } catch {
        XCTAssertTrue(failSystemStop)
        XCTAssertTrue(String(describing: error).contains("synthetic system stop failed"))
      }
      // Failure of the other stop still drains the accepted microphone tail.
      XCTAssertTrue(raw.snapshot().producerClosed)
      XCTAssertEqual(raw.snapshot().sealedFrames, 160)
      XCTAssertEqual(time.read().continuousNs, 121_100_000_510)
      let inspectionSystem: CaptureClosure
      if let systemClosure {
        inspectionSystem = systemClosure
      } else {
        inspectionSystem = try clock.close(.system)
      }
      let (_, end) = try clock.ending(
        originNanoseconds: origin, microphone: XCTUnwrap(microphone.captureClosure),
        system: inspectionSystem)
      XCTAssertEqual(end.microphoneClosedUs, 100_000)
      if !failSystemStop { XCTAssertEqual(end.endUs, 100_000) }
    }
  }

  func testRecordingCanSwitchFixedAndAutomaticWithoutAdmittingRetiredPCM() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let first = SilentMicrophoneEngine()
    let second = SilentMicrophoneEngine()
    let returnToDefault = SilentMicrophoneEngine()
    let factory = StartupFactory([first, second, returnToDefault])
    let control = StartupControlClock()
    let time = StartupClock()
    let catalog = StartupDeviceCatalog()
    let recorder = MicrophoneRecorder(
      outputURL: dir.appendingPathComponent("microphone.caf"), clock: try time.domain(),
      microphoneUID: nil, controlNow: control.read, makeEngine: factory.make,
      devices: catalog.read, permission: { .authorized },
      requestPermission: {
        XCTFail("synthetic microphone switching must not request OS permission")
        return false
      })
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try first.emit(host: 1_000_000_000)
    let obsolete = try XCTUnwrap(first.savedTap())
    try recorder.selectInput("second")
    control.advance()
    recorder.maintain()
    XCTAssertEqual(recorder.deviceUID, "second")
    XCTAssertFalse(first.isRunning)
    obsolete(
      try SilentMicrophoneEngine.pcm(format: first.inputFormat),
      AVAudioTime(hostTime: 1_010_000_000))
    XCTAssertEqual(recorder.snapshot().frames, 480)
    control.settle(recorder)
    time.set(1_030_000_000)
    try second.emit(host: 1_030_000_000)
    try recorder.selectInput(nil)
    control.advance()
    recorder.maintain()
    XCTAssertEqual(recorder.deviceUID, "first")
    control.settle(recorder)
    time.set(1_060_000_000)
    try returnToDefault.emit(host: 1_060_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 1_440)
    recorder.stop()
    XCTAssertThrowsError(try recorder.selectInput("second"))
  }
  private func recorder(
    _ directory: URL, _ engine: SilentMicrophoneEngine,
    _ conditions: StartupConditions = StartupConditions(), clock: CaptureClockDomain? = nil,
    testWindow: CaptureTestWindow? = nil, factory: StartupFactory? = nil,
    control: StartupControlClock? = nil,
    request: (@Sendable () async -> Bool)? = nil,
    devices: (@Sendable () throws -> CaptureInputDevices)? = nil,
    retries: Bool = true
  ) -> MicrophoneRecorder {
    MicrophoneRecorder(
      outputURL: directory.appendingPathComponent("microphone.caf"), clock: clock,
      microphoneUID: "frozen-mic", testWindow: testWindow, retries: retries,
      mayContinue: conditions.mayContinue,
      controlNow: { control?.read() ?? .now },
      makeEngine: { try factory?.make() ?? engine }, devices: devices ?? Self.devices,
      permission: conditions.permission,
      requestPermission: request ?? {
        conditions.requestedPermission()
        return false
      })
  }
  private func expectFailure(
    _ recorder: MicrophoneRecorder, contains text: String,
    file: StaticString = #filePath, line: UInt = #line
  ) async {
    do {
      try await recorder.start()
      XCTFail("startup unexpectedly succeeded", file: file, line: line)
    } catch {
      XCTAssertTrue(String(describing: error).contains(text), "\(error)", file: file, line: line)
    }
  }
  private func assertClosed(
    _ engine: SilentMicrophoneEngine, _ recorder: MicrophoneRecorder,
    file: StaticString = #filePath, line: UInt = #line
  ) {
    XCTAssertFalse(engine.isRunning, file: file, line: line)
    XCTAssertFalse(engine.hasTap, file: file, line: line)
    XCTAssertFalse(engine.hasObserver, file: file, line: line)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "stopped", file: file, line: line)
    XCTAssertEqual(recorder.snapshot().frames, 0, file: file, line: line)
    XCTAssertFalse(engine.controlledInNotification, file: file, line: line)
  }

  func testPreparingNotificationsRequireProofAndDoNotAdmitEarlyPCMOrCountFailure() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let recorder = recorder(dir, engine)
    defer { recorder.stop() }
    engine.onPrepare = { source in
      source.notify()
      try? source.emit()
    }
    engine.onStart = { source, _ in
      source.notify()
      try source.emit()
    }
    try await recorder.start()
    XCTAssertEqual(engine.selectedBinding?.uid, "frozen-mic")
    XCTAssertEqual(engine.selectedBinding?.objectID, 2)
    XCTAssertEqual(engine.startCount, 1)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
    XCTAssertEqual(recorder.snapshot().frames, 0)
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
    try engine.emit()
    recorder.stop()
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
    XCTAssertEqual(
      try AVAudioFile(forReading: dir.appendingPathComponent("microphone.caf")).length, 480)
    XCTAssertFalse(engine.controlledInNotification)
  }

  func testStartupStoppedByNotificationRetriesOnlySameEngineAndBinding() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let recorder = recorder(dir, engine)
    defer { recorder.stop() }
    engine.onStart = { source, count in if count == 1 { source.notify(stopped: true) } }
    try await recorder.start()
    XCTAssertEqual(engine.startCount, 2)
    XCTAssertEqual(engine.selectedBinding?.epoch, 1)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
    XCTAssertFalse(engine.controlledInNotification)
  }

  func testRepeatedStoppedStartupIsBoundedAndCleansUpWithoutClaimingConnection() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let recorder = recorder(dir, engine)
    engine.onStart = { source, _ in source.notify(stopped: true) }
    await expectFailure(recorder, contains: "not running after initialization")
    assertClosed(engine, recorder)
    XCTAssertEqual(engine.startCount, 3)
    XCTAssertEqual(engine.removalCount, 1)
    XCTAssertEqual(engine.stopCount, 1)
    recorder.stop()
    XCTAssertEqual(engine.stopCount, 1)
    XCTAssertEqual(engine.removalCount, 1)
  }

  func testNotRunningWithoutNotificationIsNotRetried() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let recorder = recorder(dir, engine)
    engine.onStart = { source, _ in source.setRunning(false) }
    await expectFailure(recorder, contains: "not running after initialization")
    assertClosed(engine, recorder)
    XCTAssertEqual(engine.startCount, 1)
  }

  func testMissingInitialDeviceCanRecoverWithHistoryAndWithoutPermissionPrompt() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let conditions = StartupConditions()
    conditions.disconnect()
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let recorder = recorder(
      dir, engine, conditions, clock: try StartupClock().domain(), control: control,
      devices: {
        guard conditions.deviceConnected else {
          throw ProbeError.capture("synthetic device metadata missing")
        }
        return Self.devices()
      })
    defer { recorder.stop() }
    await expectFailure(recorder, contains: "synthetic device metadata missing")
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.reason, "metadata_unavailable")
    conditions.connect()
    recorder.maintain()
    control.settle(recorder)
    try engine.emit(host: 1_000_000_000)
    let stats = recorder.snapshot()
    XCTAssertEqual(stats.frames, 480)
    let status = try XCTUnwrap(stats.microphoneRecovery)
    XCTAssertTrue(InputStatusReport.validStatus(status, input: "microphone"))
    XCTAssertTrue(stats.inputEventHistory?.matches(status) == true)
    XCTAssertEqual(conditions.requests, 0)
    XCTAssertEqual(engine.selectedBinding?.uid, "frozen-mic")
  }

  func testFailedNormalInitializationRetriesSameUIDWithoutAnotherPermissionRequest() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let first = SilentMicrophoneEngine()
    first.onStart = { _, _ in throw ProbeError.capture("synthetic unavailable input") }
    let second = SilentMicrophoneEngine()
    let factory = StartupFactory([first, second])
    let control = StartupControlClock()
    let time = StartupClock()
    let conditions = StartupConditions()
    let recorder = recorder(
      dir, first, conditions, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    await expectFailure(recorder, contains: "synthetic unavailable input")
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "unavailable")
    XCTAssertFalse(first.hasTap)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 1)
    control.advance(999)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 1)
    control.advance(1)
    recorder.maintain()
    control.settle(recorder)
    try second.emit(host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertEqual(recorder.deviceUID, "frozen-mic")
    XCTAssertEqual(second.selectedBinding?.uid, "frozen-mic")
    XCTAssertEqual(conditions.requests, 0)
    XCTAssertEqual(factory.calls, 2)
  }

  func testLateInitialPermissionCanRecoverOnlyThroughNormalControlLoopWithoutReprompt() async throws
  {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let conditions = StartupConditions()
    conditions.setPermission(.notDetermined)
    let gate = PreparationGate()
    let engine = SilentMicrophoneEngine()
    let factory = StartupFactory([engine])
    let control = StartupControlClock()
    let recorder = recorder(
      dir, engine, conditions, clock: try StartupClock().domain(), factory: factory,
      control: control,
      request: {
        conditions.requestedPermission()
        await gate.wait()
        conditions.setPermission(.authorized)
        return true
      })
    defer { recorder.stop() }
    let result = await InitialCapturePreparation.run(
      timeout: .milliseconds(20),
      operation: { try await recorder.start() }, cancel: recorder.cancelInitialPreparation)
    XCTAssertEqual(result, .timedOut)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 0)
    gate.release()
    let deadline = ContinuousClock.now.advanced(by: .seconds(1))
    while recorder.initialAcquisitionPending, ContinuousClock.now < deadline {
      try await Task.sleep(for: .milliseconds(1))
    }
    XCTAssertFalse(recorder.initialAcquisitionPending)
    XCTAssertEqual(factory.calls, 0)
    recorder.maintain()
    control.settle(recorder)
    try engine.emit(host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertEqual(conditions.requests, 1)
    XCTAssertEqual(factory.calls, 1)
  }

  func testNativeFailureAndShortSilentRecoveriesBackOffUntilThreeSecondsOfHealthyPCM()
    async throws
  {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engines = (0..<9).map { _ in SilentMicrophoneEngine() }
    engines[0].onStart = { _, _ in throw ProbeError.capture("synthetic unavailable input") }
    let factory = StartupFactory(engines)
    let control = StartupControlClock()
    let time = StartupClock()
    let recorder = recorder(
      dir, engines[0], clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    await expectFailure(recorder, contains: "synthetic unavailable input")
    var host: UInt64 = 1_000_000_000
    for (index, delay) in [1000, 2000, 4000, 8000, 16000, 30000, 30000].enumerated() {
      control.advance(delay - 1)
      recorder.maintain()
      XCTAssertEqual(factory.calls, index + 1)
      control.advance(1)
      recorder.maintain()
      XCTAssertEqual(factory.calls, index + 2)
      control.settle(recorder)
      let engine = engines[index + 1]
      let silence = try SilentMicrophoneEngine.pcm(format: engine.inputFormat)
      silence.floatChannelData![0].initialize(repeating: 0, count: Int(silence.frameLength))
      time.set(Int64(host))
      engine.savedTap()?(silence, AVAudioTime(hostTime: host, sampleTime: 0, atRate: 48000))
      XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
      if index < 6 {
        host += 4_000_000_000
        control.advance(3000)
        recorder.maintain()
        XCTAssertEqual(factory.calls, index + 2, "a short recovery must not erase backoff")
        XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "unavailable")
      }
    }
    let stable = engines[7]
    for index in 0..<30 {
      control.advance(100)
      let packetHost = host + 10_000_000 + UInt64(index) * 100_000_000
      time.set(Int64(packetHost))
      try stable.emit(frames: 4800, sampleTime: 480 + Int64(index) * 4800, host: packetHost)
      recorder.maintain()
    }
    let accepted = recorder.snapshot().frames
    XCTAssertEqual(accepted, 7 * 480 + 30 * 4800)
    control.advance(3000)
    recorder.maintain()
    control.advance(999)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 8)
    control.advance(1)
    recorder.maintain()
    XCTAssertEqual(
      factory.calls, 9, "three seconds of real PCM resets the next delay to one second")
    XCTAssertEqual(recorder.snapshot().frames, accepted)
    XCTAssertNil(recorder.snapshot().captureFailure)
    recorder.stop()
    XCTAssertEqual(
      try AVAudioFile(forReading: dir.appendingPathComponent("microphone.caf")).length, accepted)
  }

  func testTimedOutSynchronousNativeStartCannotMintClosureOrStopEngineInParallel() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let entered = DispatchSemaphore(value: 0)
    let release = DispatchSemaphore(value: 0)
    engine.onStart = { _, _ in
      entered.signal()
      release.wait()
    }
    let recorder = recorder(dir, engine, clock: try StartupClock().domain())
    let initial = Task { try await recorder.start() }
    XCTAssertEqual(entered.wait(timeout: .now() + 1), .success)
    recorder.cancelInitialPreparation()
    recorder.stop()
    XCTAssertNil(recorder.captureClosure)
    XCTAssertEqual(engine.stopCount, 0)
    XCTAssertThrowsError(try recorder.snapshot().requireWritable())
    release.signal()
    do {
      try await initial.value
      XCTFail("late start must not activate")
    } catch {}
    XCTAssertGreaterThan(engine.stopCount, 0)
    XCTAssertEqual(recorder.snapshot().frames, 0)
    recorder.stop()
    XCTAssertThrowsError(try recorder.snapshot().requireWritable())
  }

  func testLatePermissionAfterInitialDeadlineCannotStartAnEngineOrReopenClosedProducer()
    async throws
  {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let conditions = StartupConditions()
    conditions.setPermission(.notDetermined)
    let gate = PreparationGate()
    let engine = SilentMicrophoneEngine()
    let factory = StartupFactory([engine])
    let recorder = recorder(
      dir, engine, conditions, clock: try StartupClock().domain(), factory: factory,
      request: {
        conditions.requestedPermission()
        await gate.wait()
        conditions.setPermission(.authorized)
        return true
      })
    let result = await InitialCapturePreparation.run(
      timeout: .milliseconds(20),
      operation: { try await recorder.start() }, cancel: recorder.cancelInitialPreparation)
    XCTAssertEqual(result, .timedOut)
    recorder.stop()
    gate.release()
    try await Task.sleep(for: .milliseconds(30))
    recorder.maintain()
    XCTAssertEqual(factory.calls, 0)
    XCTAssertEqual(conditions.requests, 1)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "stopped")
    XCTAssertEqual(recorder.snapshot().frames, 0)
  }

  func testDeniedMicrophoneClosesEmptyRawProducerWithoutCAFOrInventedPCM() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let owner = UUID().uuidString.lowercased()
    let canonical = try XCTUnwrap(realpath(dir.path, nil))
    defer { free(canonical) }
    let raw = try RawRecordingSegments(
      output: URL(fileURLWithPath: String(cString: canonical), isDirectory: true), owner: owner,
      lane: "microphone")
    let time = StartupClock()
    let recorder = MicrophoneRecorder(
      outputURL: dir.appendingPathComponent("microphone.caf"), clock: try time.domain(),
      rawSegments: raw,
      makeEngine: {
        XCTFail("permission denied")
        return SilentMicrophoneEngine()
      },
      devices: Self.devices, permission: { .denied },
      requestPermission: {
        XCTFail("denial must not prompt again")
        return false
      })
    do {
      try await recorder.start()
      XCTFail("must report unavailable microphone")
    } catch {}
    recorder.stop()
    let stats = recorder.snapshot()
    XCTAssertEqual(stats.frames, 0)
    XCTAssertEqual(stats.callbackCount, 0)
    XCTAssertNil(stats.sampleRate)
    XCTAssertNil(stats.captureFailure)
    XCTAssertNotNil(recorder.captureClosure)
    XCTAssertEqual(stats.microphoneRecovery?.state, "stopped")
    XCTAssertTrue(raw.snapshot().producerClosed)
    XCTAssertEqual(raw.snapshot().sealedFrames, 0)
    XCTAssertFalse(
      FileManager.default.fileExists(atPath: dir.appendingPathComponent("microphone.caf").path))
  }

  func testUnderlyingInitializationFailureIsRetainedAndResourcesAreClosed() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let recorder = recorder(dir, engine)
    engine.onStart = { _, _ in throw ProbeError.capture("synthetic engine OSStatus -10875") }
    await expectFailure(recorder, contains: "synthetic engine OSStatus -10875")
    assertClosed(engine, recorder)
    XCTAssertEqual(recorder.deviceUID, "frozen-mic")
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
  }

  func testUIDAndObjectChangesNeverActivateOrFallbackToDefault() async throws {
    for (uid, object) in [("other-default", AudioObjectID(2)), ("frozen-mic", AudioObjectID(1))] {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let engine = SilentMicrophoneEngine()
      let recorder = recorder(dir, engine)
      engine.onStart = { source, _ in
        source.setIdentity(uid: uid, objectID: object)
        source.notify()
      }
      await expectFailure(recorder, contains: "identity changed")
      assertClosed(engine, recorder)
      XCTAssertEqual(engine.selectedBinding?.uid, "frozen-mic")
      XCTAssertEqual(engine.selectedBinding?.objectID, 2)
      XCTAssertEqual(engine.startCount, 1)
    }
  }

  func testChangedRateChannelsRepresentationAndInterleavingNeverActivate() async throws {
    let formats = [
      AVAudioFormat(standardFormatWithSampleRate: 44100, channels: 1)!,
      AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 2)!,
      AVAudioFormat(
        commonFormat: .pcmFormatInt16, sampleRate: 48000, channels: 1, interleaved: false)!,
      AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 48000, channels: 1, interleaved: true)!,
    ]
    for format in formats {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let engine = SilentMicrophoneEngine()
      let recorder = recorder(dir, engine)
      engine.onStart = { source, _ in
        source.setFormat(format)
        source.notify()
      }
      await expectFailure(recorder, contains: "formatChanged")
      assertClosed(engine, recorder)
      XCTAssertEqual(engine.startCount, 1)
    }
  }

  func testNotificationDuringIdentityProofRequiresAnotherStableProof() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let recorder = recorder(dir, engine)
    defer { recorder.stop() }
    engine.onVerify = { source, count in
      if count == 2 {
        source.notify()
        try? source.emit()
      }
    }
    try await recorder.start()
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
    XCTAssertEqual(recorder.snapshot().frames, 0)
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
  }

  func testContinuouslyChangingProofCannotActivateAndDoesNotLoopForever() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let recorder = recorder(dir, engine)
    engine.onVerify = { source, count in if count > 1 { source.notify() } }
    await expectFailure(recorder, contains: "did not stabilize")
    assertClosed(engine, recorder)
    XCTAssertEqual(engine.startCount, 1)
  }

  func testStopRequestedDuringPrepareStartAndProofNeverActivates() async throws {
    for stage in 0..<3 {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let engine = SilentMicrophoneEngine()
      let conditions = StartupConditions()
      let recorder = recorder(dir, engine, conditions)
      if stage == 0 { engine.onPrepare = { _ in conditions.requestStop() } }
      if stage == 1 { engine.onStart = { _, _ in conditions.requestStop() } }
      if stage == 2 { engine.onVerify = { _, count in if count > 1 { conditions.requestStop() } } }
      await expectFailure(recorder, contains: "stop")
      assertClosed(engine, recorder)
      XCTAssertEqual(engine.startCount, stage == 0 ? 0 : 1)
    }
  }

  func testDeniedRestrictedAndUndecidedPermissionKeepRealGuidanceWithoutEngineStart() async throws {
    for (permission, message) in [
      (AVAuthorizationStatus.denied, "許可されていません"),
      (.restricted, "システムの制限"), (.notDetermined, "未決定"),
    ] {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let engine = SilentMicrophoneEngine()
      let conditions = StartupConditions()
      conditions.setPermission(permission)
      let recorder = recorder(dir, engine, conditions)
      await expectFailure(recorder, contains: message)
      XCTAssertEqual(conditions.requests, permission == .notDetermined ? 1 : 0)
      XCTAssertNil(engine.selectedBinding)
      XCTAssertFalse(engine.hasTap)
      XCTAssertFalse(
        FileManager.default.fileExists(atPath: dir.appendingPathComponent("microphone.caf").path))
    }
  }

  func testPermissionRequestReturnValueDoesNotReplaceFreshAuthorizationState() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let conditions = StartupConditions()
    conditions.setPermission(.notDetermined)
    let recorder = recorder(
      dir, engine, conditions,
      request: {
        conditions.requestedPermission()
        conditions.setPermission(.denied)
        return true
      })
    await expectFailure(recorder, contains: "許可されていません")
    XCTAssertEqual(conditions.requests, 1)
    XCTAssertNil(engine.selectedBinding)
  }

  func testGrantedPermissionUsesFreshStateAndStillRequiresFullEngineProof() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let conditions = StartupConditions()
    conditions.setPermission(.notDetermined)
    let recorder = recorder(
      dir, engine, conditions,
      request: {
        conditions.requestedPermission()
        conditions.setPermission(.authorized)
        return true
      })
    defer { recorder.stop() }
    try await recorder.start()
    XCTAssertEqual(conditions.requests, 1)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
  }

  func testActiveNotificationRejectsPCMAndLateCallbacksAfterStop() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let recorder = recorder(dir, engine)
    try await recorder.start()
    try engine.emit()
    let oldTap = try XCTUnwrap(engine.savedTap())
    let oldObserver = try XCTUnwrap(engine.savedObserver())
    engine.notify(stopped: true)
    try engine.emit(sampleTime: 480)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertEqual(recorder.snapshot().appendFailures, 1)
    recorder.stop()
    let snapshot = recorder.snapshot()
    oldObserver()
    oldTap(
      try SilentMicrophoneEngine.pcm(format: engine.inputFormat),
      AVAudioTime(sampleTime: 480, atRate: 48000))
    XCTAssertEqual(recorder.snapshot().frames, snapshot.frames)
    XCTAssertEqual(recorder.snapshot().appendFailures, snapshot.appendFailures)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery, snapshot.microphoneRecovery)
    XCTAssertEqual(
      try AVAudioFile(forReading: dir.appendingPathComponent("microphone.caf")).length, 480)
  }

  func testStartupStatusReadDoesNotWaitForEngineIdentityControl() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let recorder = recorder(dir, engine)
    defer {
      engine.onVerify = nil
      recorder.stop()
    }
    engine.onVerify = { [weak recorder] _, count in
      guard count == 2, let recorder else { return }
      let completed = DispatchSemaphore(value: 0)
      DispatchQueue.global().async {
        XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "reconnecting")
        completed.signal()
      }
      XCTAssertEqual(
        completed.wait(timeout: .now() + 1), .success,
        "status getter was blocked by engine verification")
    }
    try await recorder.start()
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
  }

  func testCallbackIdentityReadDoesNotBlockStatusOrDeadlockOnConfigurationNotification()
    async throws
  {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let recorder = recorder(dir, engine)
    defer {
      engine.onVerify = nil
      recorder.stop()
    }
    try await recorder.start()
    engine.onVerify = { [weak recorder] source, count in
      guard count == 3, let recorder else { return }
      let completed = DispatchSemaphore(value: 0)
      DispatchQueue.global().async {
        XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
        completed.signal()
      }
      XCTAssertEqual(completed.wait(timeout: .now() + 1), .success)
      source.notify(stopped: true)
    }
    try engine.emit()
    XCTAssertEqual(recorder.snapshot().frames, 0)
    XCTAssertEqual(recorder.snapshot().appendFailures, 1)
    XCTAssertFalse(engine.controlledInNotification)
  }

  func testFiveSecondWindowUsesNormalStartupProofWithoutAdmittingPreparationAudio() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let time = StartupClock()
    let engine = SilentMicrophoneEngine()
    let window = try CaptureTestWindow(ownerId: "735027d4-a03e-43d3-830a-21e767dfaf88")
    let recorder = recorder(dir, engine, clock: try time.domain(), testWindow: window)
    defer { recorder.stop() }
    engine.onPrepare = { source in
      source.notify()
      try? source.emit(host: 1_000_000_000)
    }
    engine.onStart = { source, _ in
      source.notify()
      try source.emit(host: 1_000_000_000)
    }
    try await recorder.start()
    XCTAssertEqual(recorder.snapshot().frames, 0)
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
    try engine.emit(host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 0, "closed test window admitted PCM")
    try window.open(at: 1_000_000_500)
    try engine.emit(host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    engine.notify(stopped: true)
    try engine.emit(sampleTime: 480, host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertEqual(recorder.snapshot().appendFailures, 1)
    XCTAssertThrowsError(try recorder.snapshot().requireWritable()) { error in
      XCTAssertTrue(String(describing: error).contains("microphone_configuration_changed"))
    }
    XCTAssertFalse(window.metadata().completed)
    XCTAssertFalse(engine.controlledInNotification)
  }

  func testTapPreparationBeforeMicrophoneDoesNotBecomeAnActiveTestWriteFailure() async throws {
    for tapFirst in [false, true] {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let time = StartupClock()
      let engine = SilentMicrophoneEngine()
      let window = try CaptureTestWindow(ownerId: "735027d4-a03e-43d3-830a-21e767dfaf88")
      let recorder = recorder(dir, engine, clock: try time.domain(), testWindow: window)
      defer { recorder.stop() }
      // Emulate only the configuration notification induced by a new tap
      // aggregate. This does not create hardware, OS taps or permission prompts.
      if tapFirst { engine.notify(stopped: true) }
      try await recorder.start()
      if !tapFirst { engine.notify(stopped: true) }
      XCTAssertEqual(recorder.snapshot().frames, 0)
      try await recorder.openTestWindow(now: { 1_000_000_500 }, pause: {})
      try engine.emit(host: 1_000_000_000)
      XCTAssertEqual(recorder.snapshot().appendFailures, 0)
      XCTAssertEqual(recorder.snapshot().frames, 480)
      XCTAssertEqual(recorder.deviceUID, "frozen-mic")
      XCTAssertNoThrow(try recorder.snapshot().requireWritable())
      XCTAssertEqual(engine.startCount, tapFirst ? 1 : 2)
      XCTAssertFalse(engine.controlledInNotification)
    }
  }

  func testDelayedTestPreparationNotificationRestartsSameBindingBeforeOpeningWindow() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let window = try CaptureTestWindow(ownerId: "735027d4-a03e-43d3-830a-21e767dfaf88")
    let recorder = recorder(dir, engine, clock: try StartupClock().domain(), testWindow: window)
    defer { recorder.stop() }
    try await recorder.start()
    // Delayed after the original synchronous activation, like the reported
    // incident. No native device, TCC request or real microphone is touched.
    engine.notify(stopped: true)
    try engine.emit(host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
    XCTAssertEqual(recorder.snapshot().frames, 0)
    try await recorder.openTestWindow(now: { 1_000_000_500 }, pause: {})
    XCTAssertTrue(window.accepting)
    XCTAssertEqual(engine.startCount, 2)
    XCTAssertEqual(engine.selectedBinding?.epoch, 1)
    XCTAssertEqual(engine.selectedBinding?.uid, "frozen-mic")
    XCTAssertEqual(window.metadata().windowEndNs, 6_000_000_500)
    try engine.emit(host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    engine.notify(stopped: true)
    XCTAssertThrowsError(try recorder.snapshot().requireWritable())
    XCTAssertEqual(recorder.snapshot().appendFailures, 1)
    XCTAssertFalse(engine.controlledInNotification)
  }

  func testTestPreparationProofRequiresThreeStableChecksAndRejectsEarlyPCM() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let window = try CaptureTestWindow(ownerId: "735027d4-a03e-43d3-830a-21e767dfaf88")
    let recorder = recorder(dir, engine, clock: try StartupClock().domain(), testWindow: window)
    defer { recorder.stop() }
    try await recorder.start()
    engine.onVerify = { source, count in
      XCTAssertTrue(window.preparing)
      if count == 4 { source.notify() }
    }
    try await recorder.openTestWindow(
      now: { 1_000_000_500 },
      pause: {
        XCTAssertTrue(window.preparing)
        try engine.emit(host: 1_000_000_000)
      })
    XCTAssertTrue(window.accepting)
    XCTAssertEqual(recorder.snapshot().frames, 0)
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
    XCTAssertEqual(engine.startCount, 1)
    XCTAssertEqual(engine.verificationCount, 9, "window opened before three stable proofs")
    XCTAssertFalse(engine.controlledInNotification)
  }

  func testTestPreparationChangingIdentityFormatPermissionOrStopNeverOpensWindow() async throws {
    for stage in 0..<9 {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let engine = SilentMicrophoneEngine()
      let conditions = StartupConditions()
      let window = try CaptureTestWindow(ownerId: "735027d4-a03e-43d3-830a-21e767dfaf88")
      let recorder = recorder(
        dir, engine, conditions, clock: try StartupClock().domain(), testWindow: window,
        devices: {
          let report = Self.devices()
          return CaptureInputDevices(
            microphonePermission: report.microphonePermission,
            devices: report.devices.filter { conditions.deviceConnected || $0.uid != "frozen-mic" })
        })
      try await recorder.start()
      switch stage {
      case 0: engine.setIdentity(uid: "other-default", objectID: 2)
      case 1: engine.setIdentity(uid: "frozen-mic", objectID: 1)
      case 2: engine.setFormat(AVAudioFormat(standardFormatWithSampleRate: 44100, channels: 1)!)
      case 3: engine.setFormat(AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 2)!)
      case 4:
        engine.setFormat(
          AVAudioFormat(
            commonFormat: .pcmFormatInt16, sampleRate: 48000, channels: 1,
            interleaved: false)!)
      case 5:
        engine.setFormat(
          AVAudioFormat(
            commonFormat: .pcmFormatFloat32, sampleRate: 48000, channels: 1,
            interleaved: true)!)
      case 6: conditions.setPermission(.denied)
      case 7: conditions.requestStop()
      default: conditions.disconnect()
      }
      engine.notify(stopped: true)
      do {
        try await recorder.openTestWindow(now: { 1_000_000_500 }, pause: {})
        XCTFail("changed preparation opened the window, stage \(stage)")
      } catch {
        XCTAssertFalse(window.accepting)
        XCTAssertNil(window.metadata().windowStartNs)
        XCTAssertEqual(engine.startCount, 1)
        XCTAssertEqual(recorder.snapshot().frames, 0)
      }
      recorder.stop()
      assertClosed(engine, recorder)
    }
  }

  func testTestPreparationStoppedWithoutNotificationNeverRestarts() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let window = try CaptureTestWindow(ownerId: "735027d4-a03e-43d3-830a-21e767dfaf88")
    let recorder = recorder(dir, engine, clock: try StartupClock().domain(), testWindow: window)
    try await recorder.start()
    engine.setRunning(false)
    do {
      try await recorder.openTestWindow(now: { 1_000_000_500 }, pause: {})
      XCTFail("unexplained engine stop opened the window")
    } catch {
      XCTAssertNil(window.metadata().windowStartNs)
      XCTAssertEqual(engine.startCount, 1)
    }
    recorder.stop()
    assertClosed(engine, recorder)
  }

  func testTestPreparationStopDuringRestartControlsNeverOpensWindow() async throws {
    for stage in 0..<2 {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let engine = SilentMicrophoneEngine()
      let conditions = StartupConditions()
      let window = try CaptureTestWindow(ownerId: "735027d4-a03e-43d3-830a-21e767dfaf88")
      let recorder = recorder(
        dir, engine, conditions, clock: try StartupClock().domain(), testWindow: window)
      try await recorder.start()
      engine.notify(stopped: true)
      if stage == 0 { engine.onPrepare = { _ in conditions.requestStop() } }
      if stage == 1 { engine.onStart = { _, _ in conditions.requestStop() } }
      do {
        try await recorder.openTestWindow(now: { 1_000_000_500 }, pause: {})
        XCTFail("stopped restart opened the window")
      } catch {
        XCTAssertNil(window.metadata().windowStartNs)
        XCTAssertEqual(engine.startCount, stage == 0 ? 1 : 2)
      }
      recorder.stop()
      assertClosed(engine, recorder)
    }
  }

  func testTestPreparationRepeatedNotificationsAndStoppedRestartsAreBounded() async throws {
    for stopped in [false, true] {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let engine = SilentMicrophoneEngine()
      let window = try CaptureTestWindow(ownerId: "735027d4-a03e-43d3-830a-21e767dfaf88")
      let recorder = recorder(dir, engine, clock: try StartupClock().domain(), testWindow: window)
      try await recorder.start()
      if stopped {
        engine.notify(stopped: true)
        engine.onStart = { source, _ in source.notify(stopped: true) }
      } else {
        engine.onVerify = { source, _ in source.notify() }
      }
      do {
        try await recorder.openTestWindow(now: { 1_000_000_500 }, pause: {})
        XCTFail("unstable preparation opened the window")
      } catch {
        XCTAssertFalse(window.accepting)
        XCTAssertNil(window.metadata().windowStartNs)
        XCTAssertEqual(engine.startCount, stopped ? 3 : 1)
        XCTAssertEqual(recorder.snapshot().frames, 0)
        XCTAssertEqual(recorder.snapshot().appendFailures, 0)
      }
      engine.onVerify = nil
      recorder.stop()
      assertClosed(engine, recorder)
    }
  }

  func testTestPreparationStopDuringProofAndCancelledWaitNeverOpenWindow() async throws {
    for cancelled in [false, true] {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let engine = SilentMicrophoneEngine()
      let conditions = StartupConditions()
      let window = try CaptureTestWindow(ownerId: "735027d4-a03e-43d3-830a-21e767dfaf88")
      let recorder = recorder(
        dir, engine, conditions, clock: try StartupClock().domain(), testWindow: window)
      try await recorder.start()
      if !cancelled { engine.onVerify = { _, _ in conditions.requestStop() } }
      do {
        try await recorder.openTestWindow(
          now: { 1_000_000_500 }, pause: { if cancelled { throw CancellationError() } })
        XCTFail("cancelled preparation opened the window")
      } catch {
        XCTAssertNil(window.metadata().windowStartNs)
        XCTAssertEqual(engine.startCount, 1)
      }
      recorder.stop()
      assertClosed(engine, recorder)
    }
  }

  func testNormalDelayedStartupRestartWaitsForStableProofsAndSavedPCM() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let factory = StartupFactory([engine])
    let recorder = recorder(
      dir, engine, clock: try StartupClock().domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "reconnecting")
    engine.notify(stopped: true)
    control.advance()
    recorder.maintain()
    XCTAssertEqual(engine.startCount, 2)
    try engine.emit(host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 0)
    for _ in 0..<20 { recorder.maintain() }
    XCTAssertEqual(recorder.snapshot().frames, 0)
    control.settle(recorder)
    // Continued heartbeats cannot retire a proven engine just because its
    // first callback has not arrived yet, or announce an unmeasured recovery.
    for _ in 0..<5 {
      control.advance()
      recorder.maintain()
    }
    XCTAssertEqual(factory.calls, 1)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "reconnecting")
    XCTAssertEqual(recorder.snapshot().inputEventHistory?.events.count, 0)
    try engine.emit(host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
    XCTAssertFalse(engine.controlledInNotification)
  }

  func testNormalRebindDelayedNotificationsDoNotPublishAlternatingFalseRecoveries() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let old = SilentMicrophoneEngine()
    let current = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let time = StartupClock()
    let factory = StartupFactory([old, current])
    let recorder = recorder(dir, old, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try old.emit(host: 1_000_000_000)
    old.notify(stopped: true)
    recorder.maintain()
    for _ in 0..<5 {
      current.notify()
      control.advance()
      recorder.maintain()
      try current.emit(host: 1_030_000_000)
      XCTAssertEqual(recorder.snapshot().frames, 480)
      XCTAssertEqual(recorder.snapshot().inputEventHistory?.events.map(\.kind), ["interrupted"])
    }
    control.settle(recorder)
    XCTAssertEqual(factory.calls, 2)
    XCTAssertEqual(current.startCount, 1)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "reconnecting")
    time.set(1_030_000_000)
    try current.emit(host: 1_030_000_000)
    let stats = recorder.snapshot()
    XCTAssertEqual(stats.frames, 960)
    XCTAssertEqual(stats.inputEventHistory?.events.map(\.kind), ["interrupted", "recovered"])
    XCTAssertTrue(stats.inputEventHistory!.matches(stats.microphoneRecovery!))
  }

  func testRunningInputSurvivesRepeatedUnchangedNotificationsWithoutRenegotiatingDevice()
    async throws
  {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let time = StartupClock()
    let factory = StartupFactory([engine])
    let recorder = recorder(
      dir, engine, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try engine.emit(host: 1_000_000_000)
    let epoch = recorder.snapshot().microphoneRecovery?.sourceEpoch
    for index in 1...40 {
      engine.notify()
      control.advance()
      recorder.maintain()
      let host = Int64(1_000_000_000 + index * 10_000_000)
      time.set(host)
      try engine.emit(sampleTime: Int64(index * 480), host: UInt64(host))
    }
    XCTAssertEqual(factory.calls, 1)
    XCTAssertEqual(engine.startCount, 1)
    XCTAssertEqual(engine.stopCount, 0)
    XCTAssertEqual(engine.removalCount, 0)
    XCTAssertEqual(recorder.snapshot().frames, 41 * 480)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.sourceEpoch, epoch)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.interruptions, 0)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
    XCTAssertNil(recorder.snapshot().captureFailure)
  }

  func testChangedRunningInputFormatRetiresOldSourceDespiteUnchangedDeviceIdentity()
    async throws
  {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let old = SilentMicrophoneEngine()
    let next = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let time = StartupClock()
    let factory = StartupFactory([old, next])
    let recorder = recorder(dir, old, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try old.emit(host: 1_000_000_000)
    let stale = try XCTUnwrap(old.savedTap())
    old.setFormat(AVAudioFormat(standardFormatWithSampleRate: 16000, channels: 1)!)
    old.notify()
    recorder.maintain()
    XCTAssertEqual(factory.calls, 2)
    XCTAssertFalse(old.isRunning)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    control.settle(recorder)
    time.set(1_030_000_000)
    try next.emit(host: 1_030_000_000)
    stale(
      try SilentMicrophoneEngine.pcm(format: old.inputFormat),
      AVAudioTime(hostTime: 1_040_000_000, sampleTime: 160, atRate: 16000))
    XCTAssertEqual(recorder.snapshot().frames, 960)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
  }

  func testNotificationRacingAnIdentityProofWaitsWithoutRetiringHealthyInput() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let time = StartupClock()
    let factory = StartupFactory([engine])
    let recorder = recorder(
      dir, engine, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try engine.emit(host: 1_000_000_000)
    engine.setProofPending(true)
    // A native listener may invalidate its proof just before the Recorder's
    // notification arrives. Neither the callback nor the heartbeat may reopen
    // an otherwise unchanged device merely because revalidation is pending.
    try engine.emit(sampleTime: 480, host: 1_010_000_000)
    recorder.maintain()
    engine.notify()
    recorder.maintain()
    XCTAssertEqual(factory.calls, 1)
    XCTAssertEqual(engine.stopCount, 0)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.interruptions, 0)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    engine.setProofPending(false)
    recorder.maintain()
    time.set(1_020_000_000)
    try engine.emit(sampleTime: 960, host: 1_020_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 960)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
  }

  func testRepeatedPendingPreparationProofsStillRespectTheOriginalDeadline() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let factory = StartupFactory([engine])
    let recorder = recorder(
      dir, engine, clock: try StartupClock().domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    engine.setProofPending(true)
    for _ in 0..<21 {
      control.advance()
      recorder.maintain()
    }
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "unavailable")
    XCTAssertEqual(recorder.snapshot().frames, 0)
    XCTAssertEqual(engine.startCount, 1)
    XCTAssertEqual(engine.stopCount, 1)
    XCTAssertEqual(factory.calls, 1)
  }

  func testFailedNativeStopCannotProveClosureOrOpenAnotherInput() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let time = StartupClock()
    let factory = StartupFactory([engine])
    let recorder = recorder(
      dir, engine, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try engine.emit(host: 1_000_000_000)
    let stale = try XCTUnwrap(engine.savedTap())
    engine.onStop = { throw ProbeError.capture("synthetic native stop unproven") }
    recorder.stopAcquisition()
    XCTAssertNil(recorder.captureClosure)
    XCTAssertTrue(engine.isRunning)
    XCTAssertNotNil(recorder.snapshot().captureFailure)
    control.advance(30_000)
    recorder.maintain()
    stale(
      try SilentMicrophoneEngine.pcm(format: engine.inputFormat),
      AVAudioTime(hostTime: 1_030_000_000, sampleTime: 480, atRate: 48000))
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertEqual(factory.calls, 1)
    engine.onStop = nil
    time.set(1_050_000_000)
    recorder.stopAcquisition()
    XCTAssertFalse(engine.isRunning)
    XCTAssertNotNil(recorder.captureClosure)
    XCTAssertEqual(
      try AVAudioFile(forReading: dir.appendingPathComponent("microphone.caf")).length, 480)
  }

  func testRebindTapFailureRetainsSavedPCMAndRetriesWithoutEndingRecording() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let old = SilentMicrophoneEngine()
    let rejected = SilentMicrophoneEngine()
    let current = SilentMicrophoneEngine()
    rejected.onInstall = {
      throw NSError(domain: "jp.mon.capture.audio-engine", code: 1)
    }
    let control = StartupControlClock()
    let time = StartupClock()
    let factory = StartupFactory([old, rejected, current])
    let recorder = recorder(dir, old, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try old.emit(host: 1_000_000_000)
    old.notify(stopped: true)
    recorder.maintain()
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "unavailable")
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.reason, "restart_failed")
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertNil(recorder.snapshot().captureFailureDetail)
    XCTAssertFalse(rejected.hasObserver)
    XCTAssertFalse(rejected.hasTap)
    XCTAssertEqual(rejected.startCount, 0)
    for _ in 0..<5 { recorder.maintain() }
    XCTAssertEqual(factory.calls, 2)
    control.advance(1000)
    time.set(1_030_000_000)
    recorder.maintain()
    control.settle(recorder)
    try current.emit(host: 1_030_000_000)
    XCTAssertEqual(factory.calls, 3)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
    XCTAssertEqual(recorder.snapshot().frames, 960)
    time.set(1_050_000_000)
    recorder.stop()
    let file = try AVAudioFile(forReading: dir.appendingPathComponent("microphone.caf"))
    XCTAssertEqual(file.length, 960)
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
  }

  func testMissingFirstOrSubsequentPCMReacquiresOnlyExpiredBindingAndKeepsSavedAudio()
    async throws
  {
    for receivedFirst in [false, true] {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let old = SilentMicrophoneEngine()
      let current = SilentMicrophoneEngine()
      let control = StartupControlClock()
      let time = StartupClock()
      let factory = StartupFactory([old, current])
      let recorder = recorder(
        dir, old, clock: try time.domain(), factory: factory, control: control)
      defer { recorder.stop() }
      try await recorder.start()
      control.settle(recorder)
      if receivedFirst { try old.emit(host: 1_000_000_000) }
      let oldPCM = try XCTUnwrap(old.savedTap())
      control.advance(2999)
      recorder.maintain()
      XCTAssertEqual(factory.calls, 1)
      control.advance(1)
      recorder.maintain()
      XCTAssertEqual(factory.calls, 1)
      XCTAssertFalse(old.isRunning)
      XCTAssertEqual(old.removalCount, 1)
      XCTAssertEqual(recorder.snapshot().microphoneFlowTimeouts, 1)
      XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "unavailable")
      XCTAssertNil(recorder.snapshot().captureFailureDetail)
      control.advance(1000)
      recorder.maintain()
      XCTAssertEqual(factory.calls, 2)
      control.settle(recorder)
      let frames = recorder.snapshot().frames
      oldPCM(
        try SilentMicrophoneEngine.pcm(format: old.inputFormat),
        AVAudioTime(hostTime: 1_000_000_000, sampleTime: 480, atRate: 48000))
      XCTAssertEqual(recorder.snapshot().frames, frames)
      time.set(4_500_000_000)
      try current.emit(host: 4_500_000_000)
      XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
      XCTAssertEqual(recorder.snapshot().frames, receivedFirst ? 960 : 480)
      XCTAssertEqual(
        recorder.snapshot().inputEventHistory?.events.map(\.kind), ["interrupted", "recovered"])
      time.set(4_600_000_000)
      recorder.stop()
      let file = try AVAudioFile(forReading: dir.appendingPathComponent("microphone.caf"))
      XCTAssertEqual(file.length, receivedFirst ? 960 : 480)
      XCTAssertEqual(recorder.snapshot().appendFailures, 0)
    }
  }

  func testSilentPCMRefreshesFlowDeadlineAndStopCannotReacquire() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let time = StartupClock()
    let factory = StartupFactory([engine])
    let recorder = recorder(
      dir, engine, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    let callback = try XCTUnwrap(engine.savedTap())
    let silence = try SilentMicrophoneEngine.pcm(format: engine.inputFormat)
    silence.floatChannelData![0].initialize(repeating: 0, count: Int(silence.frameLength))
    for index in 0..<5 {
      let host = Int64(1_000_000_000 + index * 2_000_000_000)
      time.set(host)
      callback(
        silence, AVAudioTime(hostTime: UInt64(host), sampleTime: Int64(index * 480), atRate: 48000))
      control.advance(2000)
      recorder.maintain()
    }
    XCTAssertEqual(factory.calls, 1)
    XCTAssertNil(recorder.snapshot().microphoneFlowTimeouts)
    XCTAssertEqual(recorder.snapshot().frames, 2400)
    time.set(11_000_000_000)
    recorder.stop()
    control.advance(10000)
    callback(silence, AVAudioTime(hostTime: 11_000_000_000))
    recorder.maintain()
    XCTAssertEqual(factory.calls, 1)
    XCTAssertEqual(recorder.snapshot().frames, 2400)
  }

  func testRetiredPCMDoesNotExtendReplacementDeadlineOrAnnounceRepeatedRecoveries() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let first = SilentMicrophoneEngine()
    let second = SilentMicrophoneEngine()
    let third = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let time = StartupClock()
    let factory = StartupFactory([first, second, third])
    let recorder = recorder(
      dir, first, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try first.emit(host: 1_000_000_000)
    let retired = try XCTUnwrap(first.savedTap())
    control.advance(3000)
    recorder.maintain()
    control.advance(1000)
    recorder.maintain()
    control.settle(recorder)
    control.advance(2999)
    retired(
      try SilentMicrophoneEngine.pcm(format: first.inputFormat),
      AVAudioTime(hostTime: 1_000_000_000, sampleTime: 480, atRate: 48000))
    recorder.maintain()
    XCTAssertEqual(factory.calls, 2)
    control.advance(1)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 2)
    control.advance(1999)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 2)
    control.advance(1)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 3)
    XCTAssertEqual(recorder.snapshot().microphoneFlowTimeouts, 2)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertEqual(recorder.snapshot().inputEventHistory?.events.map(\.kind), ["interrupted"])
  }

  func testNormalRepeatedStartupNotificationsAndSameEngineRestartsAreBounded() async throws {
    for stopped in [false, true] {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let engine = SilentMicrophoneEngine()
      let control = StartupControlClock()
      let factory = StartupFactory([engine])
      let recorder = recorder(
        dir, engine, clock: try StartupClock().domain(), factory: factory, control: control)
      defer { recorder.stop() }
      try await recorder.start()
      for _ in 0..<21 {
        engine.notify(stopped: stopped)
        control.advance()
        recorder.maintain()
      }
      XCTAssertEqual(engine.startCount, stopped ? 3 : 1)
      XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "unavailable")
      XCTAssertFalse(
        recorder.snapshot().inputEventHistory!.events.contains { $0.kind == "recovered" })
      XCTAssertEqual(recorder.snapshot().frames, 0)
      XCTAssertFalse(engine.hasTap)
      XCTAssertFalse(engine.controlledInNotification)
    }
  }

  func testNormalPreparationRejectsChangedFormatIdentityAndPermission() async throws {
    for failure in ["format", "identity", "permission", "disconnected", "unexplained-stop"] {
      let dir = try directory()
      defer { try? FileManager.default.removeItem(at: dir) }
      let engine = SilentMicrophoneEngine()
      let control = StartupControlClock()
      let conditions = StartupConditions()
      let recorder = recorder(
        dir, engine, conditions, clock: try StartupClock().domain(), control: control,
        devices: {
          CaptureInputDevices(
            microphonePermission: conditions.permission() == .authorized ? "authorized" : "denied",
            devices: conditions.deviceConnected ? Self.devices().devices : [])
        })
      defer { recorder.stop() }
      try await recorder.start()
      switch failure {
      case "format":
        engine.setFormat(AVAudioFormat(standardFormatWithSampleRate: 44100, channels: 1)!)
      case "identity": engine.setIdentity(uid: "other-default", objectID: 1)
      case "permission": conditions.setPermission(.denied)
      case "disconnected": conditions.disconnect()
      default: engine.setRunning(false)
      }
      control.advance()
      recorder.maintain()
      XCTAssertNotEqual(recorder.snapshot().microphoneRecovery?.state, "connected", failure)
      XCTAssertEqual(recorder.snapshot().frames, 0, failure)
      XCTAssertEqual(engine.startCount, 1, failure)
      XCTAssertFalse(engine.hasTap, failure)
      XCTAssertFalse(
        recorder.snapshot().inputEventHistory!.events.contains { $0.kind == "recovered" })
    }
  }

  func testNormalStopDuringStableProofCannotAdmitPCMOrRestart() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let conditions = StartupConditions()
    let recorder = recorder(
      dir, engine, conditions, clock: try StartupClock().domain(), control: control)
    defer { recorder.stop() }
    try await recorder.start()
    engine.onVerify = { _, _ in conditions.requestStop() }
    control.advance()
    recorder.maintain()
    try engine.emit(host: 1_000_000_000)
    control.settle(recorder)
    XCTAssertEqual(recorder.snapshot().frames, 0)
    XCTAssertEqual(engine.startCount, 1)
    XCTAssertFalse(engine.hasTap)
    XCTAssertNotEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
  }

  func testNormalFirstPCMWithWrongFormatCannotAnnounceRecovery() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let recorder = recorder(dir, engine, clock: try StartupClock().domain(), control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    engine.setFormat(AVAudioFormat(standardFormatWithSampleRate: 44100, channels: 1)!)
    try engine.emit(host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().frames, 0)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "unavailable")
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.reason, "format_changed")
    XCTAssertFalse(
      recorder.snapshot().inputEventHistory!.events.contains { $0.kind == "recovered" })
  }

  func testNormalPreparationBudgetStartsAfterOtherInputPermissionWait() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let recorder = recorder(dir, engine, clock: try StartupClock().domain(), control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.advance(30_000)
    engine.notify(stopped: true)
    recorder.maintain()
    control.settle(recorder)
    try engine.emit(host: 1_000_000_000)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.interruptions, 0)
    XCTAssertEqual(engine.startCount, 2)
    XCTAssertEqual(recorder.snapshot().frames, 480)
  }

  func testNormalInvalidFirstClockCannotAnnounceRecovery() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let engine = SilentMicrophoneEngine()
    let control = StartupControlClock()
    let recorder = recorder(dir, engine, clock: try StartupClock().domain(), control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try engine.emit()
    XCTAssertEqual(recorder.snapshot().frames, 0)
    XCTAssertNotEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
    XCTAssertThrowsError(try recorder.snapshot().requireWritable())
    XCTAssertFalse(
      recorder.snapshot().inputEventHistory!.events.contains { $0.kind == "recovered" })
  }

  func testNormalRebindPreservesCAFAndRetiresOldPCMAndNotificationEpochs() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let old = SilentMicrophoneEngine()
    let current = SilentMicrophoneEngine()
    let time = StartupClock()
    let factory = StartupFactory([old, current])
    let control = StartupControlClock()
    let recorder = recorder(dir, old, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try old.emit(host: 1_000_000_000)
    let latePCM = try XCTUnwrap(old.savedTap())
    let lateNotification = try XCTUnwrap(old.savedObserver())
    old.notify(stopped: true)
    time.set(1_030_000_000)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 2)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "reconnecting")
    control.settle(recorder)
    XCTAssertEqual(current.selectedBinding?.epoch, 2)
    XCTAssertEqual(recorder.snapshot().frames, 480)
    lateNotification()
    latePCM(
      try SilentMicrophoneEngine.pcm(format: old.inputFormat),
      AVAudioTime(hostTime: 1_000_000_000, sampleTime: 480, atRate: 48000))
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
    try current.emit(host: 1_030_000_000)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "connected")
    time.set(1_050_000_000)
    recorder.stop()
    XCTAssertEqual(recorder.snapshot().frames, 960)
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
    XCTAssertNil(recorder.snapshot().captureFailureDetail)
    let file = try AVAudioFile(forReading: dir.appendingPathComponent("microphone.caf"))
    XCTAssertEqual(file.length, 960)
    let buffer = try XCTUnwrap(
      AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: 960))
    try file.read(into: buffer)
    XCTAssertEqual(buffer.frameLength, 960)
    XCTAssertTrue((0..<960).allSatisfy { buffer.floatChannelData![0][$0] == 0.125 })
    XCTAssertEqual(old.removalCount, 1)
    XCTAssertEqual(old.stopCount, 1)
  }

  func testChangedRebindFormatRetainsExistingCAFAndCannotBecomeConnected() async throws {
    let dir = try directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    let old = SilentMicrophoneEngine()
    let changed = SilentMicrophoneEngine()
    let time = StartupClock()
    changed.setFormat(AVAudioFormat(standardFormatWithSampleRate: 44100, channels: 1)!)
    let factory = StartupFactory([old, changed])
    let control = StartupControlClock()
    let recorder = recorder(dir, old, clock: try time.domain(), factory: factory, control: control)
    defer { recorder.stop() }
    try await recorder.start()
    control.settle(recorder)
    try old.emit(host: 1_000_000_000)
    old.notify(stopped: true)
    recorder.maintain()
    XCTAssertEqual(factory.calls, 2)
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.state, "unavailable")
    XCTAssertEqual(recorder.snapshot().microphoneRecovery?.reason, "format_changed")
    XCTAssertEqual(recorder.snapshot().frames, 480)
    XCTAssertFalse(changed.hasTap)
    XCTAssertFalse(changed.hasObserver)
    XCTAssertEqual(changed.startCount, 0)
    XCTAssertEqual(changed.stopCount, 1)
    recorder.stop()
    XCTAssertEqual(
      try AVAudioFile(forReading: dir.appendingPathComponent("microphone.caf")).length, 480)
    XCTAssertEqual(recorder.snapshot().appendFailures, 0)
  }
}
