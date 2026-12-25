import AVFoundation
import CoreAudio
import XCTest

@testable import MONMacOSCapture

/// 録音中の監視を軽くするための変更（停止要求のフラグ・機器一覧の保持・状態ファイルの書換え間引き・
/// HAL の変更通知）の検査。音声の取得・時刻補正・保存には触れない。
final class StopMonitorTests: XCTestCase {
  private final class Probe: @unchecked Sendable {
    private let lock = NSLock()
    private var calls = 0
    private var allowed = true
    var count: Int { lock.withLock { calls } }
    func stop() { lock.withLock { allowed = false } }
    func check() -> Bool {
      lock.withLock {
        calls += 1
        return allowed
      }
    }
  }

  func testPacketPathReadsTheFlagAndNeverTouchesTheFilesystemWhileTheLoopOwnsTheCheck() {
    let probe = Probe()
    let monitor = StopMonitor { probe.check() }
    monitor.controlLoopStarted()
    for _ in 0..<10_000 { XCTAssertTrue(monitor.mayContinue()) }
    XCTAssertEqual(probe.count, 0, "audio packets must not call stat/kill")
    XCTAssertTrue(monitor.refresh())
    XCTAssertEqual(probe.count, 1, "one confirmation per control-loop turn")
  }

  func testStopIsSeenByPacketsAfterTheNextControlLoopTurnAndNeverReverts() {
    let probe = Probe()
    let monitor = StopMonitor { probe.check() }
    monitor.controlLoopStarted()
    probe.stop()
    XCTAssertTrue(monitor.mayContinue(), "not yet confirmed by the control loop")
    XCTAssertFalse(monitor.refresh())
    XCTAssertFalse(monitor.mayContinue())
    let before = probe.count
    XCTAssertFalse(monitor.refresh())
    XCTAssertEqual(probe.count, before, "a detected stop is not re-read")
  }

  func testStartupAndShutdownConfirmEveryCallDirectly() {
    let probe = Probe()
    let monitor = StopMonitor { probe.check() }
    XCTAssertTrue(monitor.mayContinue())
    XCTAssertTrue(monitor.mayContinue())
    XCTAssertEqual(probe.count, 2)
    monitor.controlLoopStarted()
    monitor.controlLoopEnded()
    probe.stop()
    XCTAssertFalse(monitor.mayContinue(), "after the loop ends the stop request is read directly")
  }
}

final class PublicationGateTests: XCTestCase {
  func testUnchangedContentIsWrittenOnlyAtTheHeartbeatAndChangesAreWrittenAtOnce() {
    var gate = PublicationGate<Int>(heartbeatNanoseconds: 500)
    XCTAssertTrue(gate.shouldPublish(1, at: 0))
    gate.published(1, at: 0)
    XCTAssertFalse(gate.shouldPublish(1, at: 100))
    XCTAssertFalse(gate.shouldPublish(1, at: 499))
    XCTAssertTrue(gate.shouldPublish(1, at: 500), "heartbeat")
    gate.published(1, at: 500)
    XCTAssertFalse(gate.shouldPublish(1, at: 600))
    XCTAssertTrue(gate.shouldPublish(2, at: 600), "a change is written at the next tick")
  }

  func testAFailedWriteIsRetriedAndHeartbeatStaysBelowTheAppFreshnessLimit() {
    let clock = ClockBox()
    let publisher = GatedPublisher<Int>(now: { clock.value })
    let written = ValueBox()
    struct Failure: Error {}
    publisher.publish(1) { _ in throw Failure() }
    publisher.publish(1) { written.append($0) }
    XCTAssertEqual(written.values, [1], "a failed write is not remembered")
    publisher.publish(1) { written.append($0) }
    XCTAssertEqual(written.values, [1])
    clock.value = PublicationGate<Int>.heartbeatNanoseconds
    publisher.publish(1) { written.append($0) }
    XCTAssertEqual(written.values, [1, 1])
    // アプリは更新時刻からの年齢が 5,000 ms（FRESH_MS）を超えると接続を確認できないとする。
    XCTAssertLessThanOrEqual(PublicationGate<Int>.heartbeatNanoseconds, 500_000_000)
  }

  private final class ClockBox: @unchecked Sendable {
    private let lock = NSLock()
    private var current: UInt64 = 1_000
    var value: UInt64 {
      get { lock.withLock { current } }
      set { lock.withLock { current = newValue + 1_000 } }
    }
  }
  private final class ValueBox: @unchecked Sendable {
    private let lock = NSLock()
    private var items: [Int] = []
    func append(_ value: Int) { lock.withLock { items.append(value) } }
    var values: [Int] { lock.withLock { items } }
  }
}

final class InputDeviceCatalogTests: XCTestCase {
  private final class Environment: @unchecked Sendable {
    private let lock = NSLock()
    private var nowValue: UInt64 = 5_000_000_000
    private(set) var deviceReads = 0
    private(set) var permissionReads = 0
    private var changed: (@Sendable () -> Void)?
    var permission: AVAuthorizationStatus = .authorized
    var defaultUID = "built-in"
    func advance(_ nanoseconds: UInt64) { lock.withLock { nowValue += nanoseconds } }
    var now: UInt64 { lock.withLock { nowValue } }
    func read() -> CaptureInputDevices {
      lock.withLock { deviceReads += 1 }
      let current = lock.withLock { defaultUID }
      return CaptureInputDevices(
        microphonePermission: "authorized",
        devices: [
          CaptureInputDevice(
            uid: "built-in", name: "Built-in", isDefault: current == "built-in", objectID: 11),
          CaptureInputDevice(uid: "usb", name: "USB", isDefault: current == "usb", objectID: 12),
        ])
    }
    func readPermission() -> AVAuthorizationStatus {
      lock.withLock { permissionReads += 1 }
      return permission
    }
    func observe(_ block: @escaping @Sendable () -> Void) -> Bool {
      lock.withLock { changed = block }
      return true
    }
    func fire() { lock.withLock { changed }?() }
  }

  private func catalog(_ environment: Environment, listening: Bool = true) -> InputDeviceCatalog {
    InputDeviceCatalog(
      readDevices: { environment.read() }, readPermission: { environment.readPermission() },
      now: { environment.now }, observe: { block in listening ? environment.observe(block) : false }
    )
  }

  func testTheDeviceListIsReadOnceUntilAHardwareNotificationOrTheHeartbeat() throws {
    let environment = Environment()
    let catalog = catalog(environment)
    for _ in 0..<50 {
      _ = try catalog.devices()
      environment.advance(10_000_000)  // 100 ms の制御ループを 10 ms 刻みで見る
    }
    XCTAssertEqual(environment.deviceReads, 1, "0.5 s of control-loop turns read the HAL once")
    environment.defaultUID = "usb"
    environment.fire()
    XCTAssertEqual(try catalog.devices().devices.first(where: \.isDefault)?.uid, "usb")
    XCTAssertEqual(environment.deviceReads, 2, "a default-input notification rebuilds at once")
    environment.advance(InputDeviceCatalog.heartbeatNanoseconds + 1)
    _ = try catalog.devices()
    XCTAssertEqual(environment.deviceReads, 3, "a missed notification is covered within one second")
  }

  func testWithoutAHardwareListenerEveryCallReadsLikeBefore() throws {
    let environment = Environment()
    let catalog = catalog(environment, listening: false)
    for _ in 0..<5 { _ = try catalog.devices() }
    XCTAssertEqual(environment.deviceReads, 5)
  }

  func testPermissionIsReadAtTheHeartbeatAndNeverFresherThanOneSecondOld() {
    let environment = Environment()
    let catalog = catalog(environment)
    for _ in 0..<20 {
      XCTAssertEqual(catalog.permission(), .authorized)
      environment.advance(50_000_000)
    }
    XCTAssertLessThanOrEqual(environment.permissionReads, 2)
    environment.permission = .denied
    environment.advance(InputDeviceCatalog.heartbeatNanoseconds + 1)
    XCTAssertEqual(catalog.permission(), .denied)
  }
}

final class TelemetryStatusWritesTests: XCTestCase {
  private let owner = "735027d4-a03e-43d3-830a-21e767dfaf88"
  private final class Inputs: @unchecked Sendable {
    private let lock = NSLock()
    private var system = MicrophoneRecovery.Status(
      state: "connected", sourceEpoch: 1, interruptions: 0, reason: nil)
    private var history = InputEventHistory()
    func snapshots() -> (TrackStats, TrackStats) {
      lock.withLock {
        var mic = TrackStats()
        var pc = TrackStats()
        mic.microphoneRecovery = .init(
          state: "connected", sourceEpoch: 1, interruptions: 0, reason: nil)
        mic.inputEventHistory = InputEventHistory()
        pc.systemRecovery = system
        pc.inputEventHistory = history
        return (mic, pc)
      }
    }
    func systemEnded() {
      lock.withLock {
        system = .init(
          state: "disconnected", sourceEpoch: 1, interruptions: 1, reason: "stream_stopped")
        history.append("interrupted", status: system)
      }
    }
  }

  private func statusRevision(_ directory: URL) -> Int? {
    guard let data = try? Data(contentsOf: directory.appendingPathComponent("input-status.json")),
      let value = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    else { return nil }
    return value["revision"] as? Int
  }

  @MainActor
  func testUnchangedStatusIsRewrittenOnlyAtTheHeartbeatButAChangeIsWrittenWithinOneTick() throws {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent(
      "mon-telemetry-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: directory) }
    let inputs = Inputs()
    let levels = try LevelLineCapture()
    let publisher = CaptureTelemetryPublisher(
      output: directory, levels: levels.writer, owner: owner, publishesStatus: true,
      snapshots: inputs.snapshots)
    defer { publisher.stop() }
    publisher.start()
    var seen = Set<Int>()
    let deadline = Date().addingTimeInterval(2.2)
    while Date() < deadline {
      if let revision = statusRevision(directory) { seen.insert(revision) }
      Thread.sleep(forTimeInterval: 0.01)
    }
    // 100 ms ごとの書換え（約 22 回）ではなく、最初 + 500 ms ごとの heartbeat（約 5 回）。
    XCTAssertGreaterThanOrEqual(seen.count, 3, "heartbeat keeps the file fresh: \(seen.sorted())")
    XCTAssertLessThanOrEqual(seen.count, 7, "unchanged status must not be rewritten at 10 Hz")
    let last = seen.max() ?? 0
    inputs.systemEnded()
    let changed = Date().addingTimeInterval(0.35)
    var state: String?
    while Date() < changed, state != "disconnected" {
      if let data = try? Data(contentsOf: directory.appendingPathComponent("input-status.json")),
        let value = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
      {
        state = (value["system"] as? [String: Any])?["state"] as? String
      }
      Thread.sleep(forTimeInterval: 0.01)
    }
    XCTAssertEqual(state, "disconnected", "a change is written at the next 100 ms tick")
    XCTAssertGreaterThan(statusRevision(directory) ?? 0, last)
  }
}

final class TapChangeNotificationTests: XCTestCase {
  private func wait(_ condition: () -> Bool, timeout: Double) async throws -> Bool {
    let deadline = ContinuousClock.now.advanced(by: .seconds(timeout))
    while !condition(), ContinuousClock.now < deadline {
      try await Task.sleep(for: .milliseconds(10))
    }
    return condition()
  }

  func testNotificationsReplaceThe250msPollWithATwoSecondHeartbeatAndReactImmediately() async throws
  {
    let hal = SilentTapHAL()
    hal.supportNotifications()
    hal.setOutputRunning(false)
    let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: hal)
    try driver.start(sample: { _ in }, failure: { _ in XCTFail("no failure expected") })
    let first = try await wait({ driver.playingOutput == false }, timeout: 2)
    XCTAssertTrue(first, "the first monitor read still happens at 250 ms")
    XCTAssertTrue(hal.hasObservation)
    let reads = hal.processListReads
    try await Task.sleep(for: .milliseconds(1_000))
    XCTAssertLessThanOrEqual(
      hal.processListReads - reads, 1, "no 250 ms polling while notifications are active")
    // 出力 IO の変化は通知から約 50 ms で読む（heartbeat の 2 秒は待たない）。
    hal.setOutputRunning(true)
    hal.fireChange()
    let seen = try await wait({ driver.playingOutput == true }, timeout: 0.6)
    XCTAssertTrue(seen, "a notification triggers one immediate read")
    // 通知の連打は 1 回の読み取りにまとめる。
    let before = hal.processListReads
    for _ in 0..<50 { hal.fireChange() }
    try await Task.sleep(for: .milliseconds(300))
    XCTAssertLessThanOrEqual(hal.processListReads - before, 2)
    try driver.stop()
    XCTAssertEqual(hal.cancelledObservations, 1, "stop removes the listeners")
    let afterStop = hal.processListReads
    hal.fireChange()
    try await Task.sleep(for: .milliseconds(200))
    XCTAssertEqual(hal.processListReads, afterStop, "no read after the monitor is stopped")
    try driver.detach()
  }

  func testAFormatChangeNotificationReportsTheFailureWithoutWaitingForTheHeartbeat() async throws {
    let hal = SilentTapHAL()
    hal.supportNotifications()
    let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: hal)
    let failed = expectation(description: "format change")
    try driver.start(
      sample: { _ in },
      failure: { error in
        XCTAssertTrue(String(describing: error).contains("format changed"))
        failed.fulfill()
      })
    hal.changeFormat()
    hal.fireChange()
    await fulfillment(of: [failed], timeout: 1)
    try driver.stop()
    try driver.detach()
  }

  func testWithoutNotificationsTheMonitorKeepsPollingEvery250ms() async throws {
    let hal = SilentTapHAL()
    hal.setOutputRunning(false)
    let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: hal)
    try driver.start(sample: { _ in }, failure: { _ in })
    let reads = hal.processListReads
    try await Task.sleep(for: .milliseconds(1_300))
    XCTAssertGreaterThanOrEqual(hal.processListReads - reads, 3)
    XCTAssertFalse(hal.hasObservation)
    try driver.stop()
    try driver.detach()
  }
}

/// 標準出力の入力レベルの行の `checkpoints`（公開済みの WAV の確定記録の数）。
final class LevelLineCheckpointsTests: XCTestCase {
  private let owner = "735027d4-a03e-43d3-830a-21e767dfaf88"

  private func object(_ line: Data) throws -> [String: Any] {
    try XCTUnwrap(JSONSerialization.jsonObject(with: line.dropLast()) as? [String: Any])
  }

  func testTheKeyIsAbsentUnlessTheRecordingIsASingleWav() throws {
    let capture = try LevelLineCapture()
    capture.writer.publish(
      InputLevelReport(
        ownerId: owner, revision: 1, microphone: .unknown("waiting"),
        system: .unknown("waiting"), waveform: nil))
    capture.writer.publish(
      InputLevelReport(
        ownerId: owner, revision: 2, microphone: .unknown("waiting"),
        system: .unknown("waiting"), waveform: nil, checkpoints: 0))
    let lines = try capture.lines()
    XCTAssertNil(try object(lines[0])["checkpoints"], "5-second tests and CAF recordings omit it")
    XCTAssertEqual(try object(lines[1])["checkpoints"] as? Int, 0, "0 before the first checkpoint")
    XCTAssertEqual(try object(lines[1])["schemaVersion"] as? Int, 2, "schemaVersion stays 2")
  }

  @MainActor
  func testEveryLineCarriesTheNumberOfPublishedCheckpointsAndNeverRunsAhead() throws {
    let root = FileManager.default.temporaryDirectory
      .appendingPathComponent(UUID().uuidString.lowercased())
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: root) }
    let path = try XCTUnwrap(realpath(root.path, nil))
    defer { free(path) }
    let directory = URL(fileURLWithPath: String(cString: path), isDirectory: true)
    let writer = try LiveWavSession(
      output: directory, owner: owner, commits: RawSegmentCommitWorker())
    let levels = try LevelLineCapture()
    let observed = ObservedCheckpoints(directory: directory)
    let publisher = CaptureTelemetryPublisher(
      output: directory, levels: levels.writer, owner: owner, publishesStatus: false,
      snapshots: { (TrackStats(), TrackStats()) },
      checkpoints: {
        let value = writer.snapshot().checkpoints
        observed.record(value)
        return value
      })
    publisher.start()
    defer { publisher.stop() }
    for second in 0..<12 {
      for lane in ["microphone", "system"] {
        for part in 0..<4 {
          let first = Int64(second) * 16_000 + Int64(part) * 4_000
          try writer.append(
            lane: lane, epoch: 0, pcm: [Int16](repeating: 1_000, count: 4_000),
            start: 1_000_000_000 + first * 1_000_000_000 / 16_000,
            end: 1_000_000_000 + (first + 4_000) * 1_000_000_000 / 16_000,
            acquiredNanoseconds: 0)
        }
      }
      Thread.sleep(forTimeInterval: 0.05)
    }
    try writer.closeLane("microphone")
    try writer.closeLane("system")
    try writer.finish(endNanoseconds: 13_000_000_000)
    Thread.sleep(forTimeInterval: 0.35)
    publisher.stop()
    let saved = writer.snapshot().checkpoints
    XCTAssertGreaterThanOrEqual(saved, 3)
    var previous: UInt32 = 0
    for line in try levels.lines() {
      let value = try XCTUnwrap(try object(line)["checkpoints"] as? Int)
      XCTAssertGreaterThanOrEqual(UInt32(value), previous, "never decreases")
      XCTAssertLessThanOrEqual(UInt32(value), saved)
      previous = UInt32(value)
    }
    XCTAssertEqual(previous, saved, "the final line carries the final count")
    XCTAssertTrue(observed.allPublishedWhenReported, "a count is never ahead of its files")
  }

  /// 数を読んだ時点で、その数までの確定記録（`wav-NNNNNNNN.json`）と `single-wav.json` が
  /// すでにある（先行して出さない）。
  private final class ObservedCheckpoints: @unchecked Sendable {
    private let lock = NSLock()
    private let directory: URL
    private var ok = true
    init(directory: URL) { self.directory = directory }
    func record(_ count: UInt32) {
      guard count > 0 else { return }
      let exists = (1...count).allSatisfy {
        FileManager.default.fileExists(
          atPath: directory.appendingPathComponent(String(format: "wav-%08u.json", $0)).path)
      }
      let tip =
        try? JSONSerialization.jsonObject(
          with: Data(contentsOf: directory.appendingPathComponent("single-wav.json")))
        as? [String: Any]
      let published = (tip?["checkpoints"] as? Int ?? 0) >= Int(count)
      lock.withLock { ok = ok && exists && published }
    }
    var allPublishedWhenReported: Bool { lock.withLock { ok } }
  }
}
