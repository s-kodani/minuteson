import AVFoundation
import CoreAudio
import Foundation
import XCTest

@testable import MONMacOSCapture

final class SilentTapHAL: CoreAudioTapHAL, @unchecked Sendable {
  private let lock = NSLock()
  // 変更通知（HAL のプロパティリスナー）を使える HAL のふり。通知が無いときは従来の 250 ms ごとの確認。
  private var notificationsSupported = false
  private var changeBlock: (@Sendable () -> Void)?
  private var changeQueue: DispatchQueue?
  private var observationsCancelled = 0
  private var processCalls = 0
  func supportNotifications() { lock.withLock { notificationsSupported = true } }
  /// 通知を 1 回送る（OS の通知と同じく、登録に使ったキューで届く）。
  func fireChange() {
    let (block, queue) = lock.withLock { (changeBlock, changeQueue) }
    if let block, let queue { queue.async(execute: block) }
  }
  var hasObservation: Bool { lock.withLock { changeBlock != nil } }
  var cancelledObservations: Int { lock.withLock { observationsCancelled } }
  var processListReads: Int { lock.withLock { processCalls } }
  func observeChanges(
    aggregate: AudioObjectID, tap: AudioObjectID, queue: DispatchQueue,
    block: @escaping @Sendable () -> Void
  ) -> HALChangeObservation? {
    guard lock.withLock({ notificationsSupported }) else { return nil }
    lock.withLock {
      changeBlock = block
      changeQueue = queue
    }
    return HALChangeObservation { [weak self] in
      self?.lock.withLock {
        self?.changeBlock = nil
        self?.observationsCancelled += 1
      }
    }
  }
  private var failedPhase: String?
  private var events: [String] = []
  private var resources: Set<String> = []
  private var selectedPID: pid_t = 123
  private var changedFormat = false
  private var startResult: OSStatus = noErr
  private var stopResult: OSStatus = noErr
  private var catalog: [(pid: pid_t, objectID: AudioObjectID)]?
  private var tapped: [AudioObjectID] = []
  func setCatalog(_ rows: [(pid: pid_t, objectID: AudioObjectID)]) {
    lock.withLock { catalog = rows }
  }
  var selectedObjects: [AudioObjectID] { lock.withLock { tapped } }
  private var overloadBlock: (@Sendable () -> Void)?
  private var overloadObserved: [AudioObjectID] = []
  private var overloadRemoved = 0
  func fireOverload(_ times: Int) {
    let block = lock.withLock { overloadBlock }
    for _ in 0..<times { block?() }
  }
  var overloadDevices: [AudioObjectID] { lock.withLock { overloadObserved } }
  var overloadRemovals: Int { lock.withLock { overloadRemoved } }
  func observeProcessorOverload(
    _ device: AudioObjectID, queue: DispatchQueue, block: @escaping @Sendable () -> Void
  ) throws -> ProcessorOverloadObservation? {
    lock.withLock {
      overloadBlock = block
      overloadObserved.append(device)
    }
    return ProcessorOverloadObservation(device: device, queue: queue, listener: { _, _ in })
  }
  func removeProcessorOverloadObservation(_ observation: ProcessorOverloadObservation) {
    lock.withLock {
      overloadBlock = nil
      overloadRemoved += 1
    }
  }
  private var outputRunning: Bool?
  private var queriedForOutput: [[AudioObjectID]] = []
  func setOutputRunning(_ value: Bool?) { lock.withLock { outputRunning = value } }
  var outputQueries: [[AudioObjectID]] { lock.withLock { queriedForOutput } }
  func processesRunningOutput(_ processes: [AudioObjectID]) -> Bool? {
    lock.withLock {
      queriedForOutput.append(processes)
      return outputRunning
    }
  }
  var changePIDDuringIOCreation = false
  func fail(_ phase: String?) { lock.withLock { failedPhase = phase } }
  func setStartStatus(_ value: OSStatus) { lock.withLock { startResult = value } }
  func setStopStatus(_ value: OSStatus) { lock.withLock { stopResult = value } }
  func changeFormat() { lock.withLock { changedFormat = true } }
  var trace: [String] { lock.withLock { events } }
  var owned: Set<String> { lock.withLock { resources } }

  private func phase(_ name: String) throws {
    try lock.withLock {
      events.append(name)
      if failedPhase == name { throw ProbeError.capture("injected native \(name) failure") }
    }
  }
  func processes() throws -> [(pid: pid_t, objectID: AudioObjectID)] {
    lock.withLock {
      processCalls += 1
      return catalog ?? [(123, 21), (456, 22)]
    }
  }
  func createTap(_ description: CATapDescription) throws -> AudioObjectID {
    try phase("tap")
    lock.withLock {
      tapped = description.processes
      resources.insert("tap")
    }
    return 31
  }
  func tapUID(_ tap: AudioObjectID) throws -> String {
    try phase("uid")
    return "fixture-tap"
  }
  func createAggregate(tapUID: String) throws -> AudioObjectID {
    try phase("aggregate")
    _ = lock.withLock { resources.insert("aggregate") }
    return 41
  }
  func format(_ tap: AudioObjectID) throws -> AudioStreamBasicDescription {
    try phase("format")
    let format = AVAudioFormat(
      commonFormat: .pcmFormatFloat32,
      sampleRate: lock.withLock { changedFormat ? 44_100 : 48_000 }, channels: 2, interleaved: false
    )!
    return format.streamDescription.pointee
  }
  func processPID(_ object: AudioObjectID) throws -> pid_t {
    try lock.withLock {
      if let catalog {
        guard let row = catalog.first(where: { $0.objectID == object }) else {
          throw ProbeError.capture("object exited")
        }
        return row.pid
      }
      return selectedPID
    }
  }
  func alive(_ device: AudioObjectID) throws -> UInt32 { 1 }
  func createIO(
    _ device: AudioObjectID, queue: DispatchQueue,
    block: @escaping AudioDeviceIOBlock
  ) throws -> AudioDeviceIOProcID {
    try phase("io")
    lock.withLock {
      resources.insert("io")
      if changePIDDuringIOCreation { selectedPID = 456 }
    }
    return { _, _, _, _, _, _, _ in noErr }
  }
  func start(_ device: AudioObjectID, io: AudioDeviceIOProcID) -> OSStatus {
    lock.withLock {
      events.append("start")
      return failedPhase == "start" ? kAudioHardwareNotReadyError : startResult
    }
  }
  func stop(_ device: AudioObjectID, io: AudioDeviceIOProcID) -> OSStatus {
    lock.withLock {
      events.append("stop")
      return stopResult
    }
  }
  func destroyIO(_ device: AudioObjectID, io: AudioDeviceIOProcID) throws {
    try phase("destroyIO")
    _ = lock.withLock { resources.remove("io") }
  }
  func destroyAggregate(_ device: AudioObjectID) throws {
    try phase("destroyAggregate")
    _ = lock.withLock { resources.remove("aggregate") }
  }
  func destroyTap(_ tap: AudioObjectID) throws {
    try phase("destroyTap")
    _ = lock.withLock { resources.remove("tap") }
  }
}

final class CoreAudioNativeOwnershipTests: XCTestCase, @unchecked Sendable {
  private let identity = CaptureApplicationIdentity(
    pid: 123, bundleIdentifier: "com.example.confirmed", launchTimeUs: 1_791_100_000_000_001)

  func testEveryPartialInitializationIsCleanedInOwnershipOrderWithoutHardware() throws {
    for phase in ["tap", "uid", "aggregate", "format", "io", "start"] {
      let hal = SilentTapHAL()
      hal.fail(phase)
      let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: hal)
      XCTAssertThrowsError(try driver.start(sample: { _ in }, failure: { _ in }), phase)
      try driver.stop()
      try driver.detach()
      XCTAssertTrue(hal.owned.isEmpty, phase)
      let destroyed = hal.trace.filter { $0.hasPrefix("destroy") }
      let expected: [String]
      switch phase {
      case "tap": expected = []
      case "uid", "aggregate": expected = ["destroyTap"]
      case "format", "io": expected = ["destroyAggregate", "destroyTap"]
      default: expected = ["destroyIO", "destroyAggregate", "destroyTap"]
      }
      XCTAssertEqual(destroyed, expected, phase)
      XCTAssertThrowsError(try driver.start(sample: { _ in }, failure: { _ in }))
    }
  }

  func testStopFailureRetainsLiveIOAndPreventsAggregateDestruction() throws {
    let hal = SilentTapHAL()
    let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: hal)
    try driver.start(sample: { _ in }, failure: { _ in })
    hal.setStopStatus(kAudioHardwareUnspecifiedError)
    XCTAssertThrowsError(try driver.stop())
    XCTAssertThrowsError(try driver.detach())
    XCTAssertEqual(hal.owned, ["tap", "aggregate", "io"])
    XCTAssertFalse(hal.trace.contains("destroyIO"))
    hal.setStopStatus(noErr)
    try driver.stop()
    try driver.detach()
    XCTAssertTrue(hal.owned.isEmpty)
  }

  func testDestroyFailuresRetainExactResourceAndRetryWithoutDuplicateSuccessfulDestruction() throws
  {
    for phase in ["destroyIO", "destroyAggregate", "destroyTap"] {
      let hal = SilentTapHAL()
      let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: hal)
      try driver.start(sample: { _ in }, failure: { _ in })
      hal.fail(phase)
      if phase == "destroyIO" {
        XCTAssertThrowsError(try driver.stop())
        XCTAssertThrowsError(try driver.detach())
        XCTAssertEqual(hal.owned, ["tap", "aggregate", "io"])
      } else {
        try driver.stop()
        XCTAssertThrowsError(try driver.detach())
        XCTAssertEqual(hal.owned, phase == "destroyAggregate" ? ["tap", "aggregate"] : ["tap"])
      }
      hal.fail(nil)
      try driver.stop()
      try driver.detach()
      try driver.detach()
      XCTAssertTrue(hal.owned.isEmpty)
      for item in ["destroyIO", "destroyAggregate", "destroyTap"] {
        XCTAssertEqual(hal.trace.filter { $0 == item }.count, item == phase ? 2 : 1)
      }
    }
  }

  func testExplicitPermissionFailureKeepsOriginalReasonAndStillCleansOnlyOwnedResources() throws {
    let hal = SilentTapHAL()
    hal.setStartStatus(kAudioDevicePermissionsError)
    let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: hal)
    do {
      try driver.start(sample: { _ in }, failure: { _ in })
      XCTFail("permission rejection")
    } catch ProbeError.permission(let message) {
      XCTAssertTrue(message.contains("システムオーディオ録音のみ"))
      XCTAssertFalse(message.contains("ScreenCaptureKit"))
    }
    hal.setStopStatus(kAudioHardwareNotRunningError)
    try driver.stop()
    try driver.detach()
    XCTAssertTrue(hal.owned.isEmpty)
  }

  func testNotRunningErrorCannotProveStopForAStartedAcquisition() throws {
    let hal = SilentTapHAL()
    let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: hal)
    try driver.start(sample: { _ in }, failure: { _ in })
    hal.setStopStatus(kAudioHardwareNotRunningError)
    XCTAssertThrowsError(try driver.stop())
    XCTAssertThrowsError(try driver.detach())
    hal.setStopStatus(noErr)
    try driver.stop()
    try driver.detach()
  }

  func testReusedAudioObjectCannotStartOrFallbackToGlobalCapture() throws {
    let hal = SilentTapHAL()
    hal.changePIDDuringIOCreation = true
    let driver = NativeCoreAudioCaptureDriver(
      scope: .application(identity), hal: hal,
      requireIdentity: { _ in })
    XCTAssertThrowsError(try driver.start(sample: { _ in }, failure: { _ in }))
    XCTAssertFalse(hal.trace.contains("start"))
    try driver.stop()
    try driver.detach()
    XCTAssertTrue(hal.owned.isEmpty)
  }

  func testCancelledPreparationNeverStartsNativeIOOrRequestsAudioPermission() throws {
    let hal = SilentTapHAL()
    let driver = NativeCoreAudioCaptureDriver(
      scope: .system, hal: hal,
      mayContinue: { !hal.trace.contains("io") })
    XCTAssertThrowsError(try driver.start(sample: { _ in }, failure: { _ in }))
    XCTAssertFalse(hal.trace.contains("start"))
    try driver.stop()
    try driver.detach()
    XCTAssertTrue(hal.owned.isEmpty)
  }

  func testChildOnlyTapAndNewDescendantSignalSerializedRecoveryWithoutGlobalFallback() async throws
  {
    let catalog = FamilyCatalog()
    catalog.set([
      CaptureProcess(pid: 123, parentPID: 1, launchTimeUs: 100),
      CaptureProcess(pid: 456, parentPID: 123, launchTimeUs: 101),
    ])
    let hal = SilentTapHAL()
    hal.setCatalog([(456, 22), (999, 23)])
    let driver = NativeCoreAudioCaptureDriver(
      scope: .application(catalog.root), hal: hal, processFamily: catalog.family(),
      requireIdentity: catalog.require)
    let changed = expectation(description: "descendant audio set changed")
    try driver.start(
      sample: { _ in XCTFail("no actual audio") },
      failure: { error in
        XCTAssertTrue(String(describing: error).contains("audio processes changed"))
        changed.fulfill()
      })
    XCTAssertEqual(hal.selectedObjects, [22])
    catalog.set([
      CaptureProcess(pid: 123, parentPID: 1, launchTimeUs: 100),
      CaptureProcess(pid: 456, parentPID: 123, launchTimeUs: 101),
      CaptureProcess(pid: 789, parentPID: 123, launchTimeUs: 102),
    ])
    hal.setCatalog([(456, 22), (789, 24), (999, 23)])
    await fulfillment(of: [changed], timeout: 2)
    try driver.stop()
    try driver.detach()
    XCTAssertTrue(hal.owned.isEmpty)
  }

  func testFormatChangeNotifiesRecoveryWithoutReadingOrRequestingScreenPermission() async throws {
    let hal = SilentTapHAL()
    let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: hal)
    let failed = expectation(description: "format change")
    try driver.start(
      sample: { _ in XCTFail("mock HAL supplies no actual PCM") },
      failure: { error in
        XCTAssertTrue(String(describing: error).contains("format changed"))
        failed.fulfill()
      })
    hal.changeFormat()
    await fulfillment(of: [failed], timeout: 2)
    try driver.stop()
    try driver.detach()
    XCTAssertTrue(hal.owned.isEmpty)
  }

  /// 再生の有無は、IO の外の監視が OS の情報（プロセスの出力 IO）から読み、配達のキューを待たない。
  /// アプリ指定では選んだ対象だけ、PC 全体では全プロセスを見る。読めなければ不明（nil）。
  func testPlaybackEvidenceIsReadByTheMonitorFromTheSelectedProcessesOnly() async throws {
    func wait(_ driver: NativeCoreAudioCaptureDriver, _ value: Bool?) async throws {
      let deadline = ContinuousClock.now.advanced(by: .seconds(3))
      while driver.playingOutput != value, ContinuousClock.now < deadline {
        try await Task.sleep(for: .milliseconds(20))
      }
      XCTAssertEqual(driver.playingOutput, value)
    }
    let application = SilentTapHAL()
    application.setOutputRunning(true)
    let scoped = NativeCoreAudioCaptureDriver(
      scope: .application(identity), hal: application, requireIdentity: { _ in })
    try scoped.start(sample: { _ in }, failure: { _ in })
    XCTAssertNil(scoped.playingOutput, "not read before the first monitor tick")
    try await wait(scoped, true)
    application.setOutputRunning(false)
    try await wait(scoped, false)
    application.setOutputRunning(nil)
    try await wait(scoped, nil)
    XCTAssertTrue(
      application.outputQueries.allSatisfy { $0 == [21] }, "\(application.outputQueries)")
    try scoped.stop()
    try scoped.detach()
    XCTAssertNil(scoped.playingOutput)

    let global = SilentTapHAL()
    global.setOutputRunning(true)
    let system = NativeCoreAudioCaptureDriver(scope: .system, hal: global)
    try system.start(sample: { _ in }, failure: { _ in })
    try await wait(system, true)
    XCTAssertTrue(
      global.outputQueries.allSatisfy { $0 == [21, 22] }, "\(global.outputQueries)")
    try system.stop()
    try system.detach()
  }

  /// HAL の kAudioDeviceProcessorOverload の通知を数え（IO スレッドでは数えるだけ）、取得の停止で
  /// 登録を解除する。通知を受ける対象は、タップを含む集約デバイス。
  func testProcessorOverloadNotificationsAreCountedAndTheObserverIsRemoved() throws {
    let hal = SilentTapHAL()
    let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: hal)
    try driver.start(sample: { _ in }, failure: { _ in })
    XCTAssertEqual(hal.overloadDevices, [41])
    XCTAssertEqual(driver.processorOverloads, 0)
    hal.fireOverload(3)
    XCTAssertEqual(driver.processorOverloads, 3)
    DispatchQueue.concurrentPerform(iterations: 8) { _ in hal.fireOverload(100) }
    XCTAssertEqual(driver.processorOverloads, 803)
    try driver.stop()
    XCTAssertEqual(hal.overloadRemovals, 1)
    XCTAssertEqual(driver.processorOverloads, 803, "the count stays readable after the stop")
    try driver.detach()
    // 取得の再開（新しい取得）で数え直す前提のため、停止後の通知は数えない。
    hal.fireOverload(5)
    XCTAssertEqual(driver.processorOverloads, 803)
  }
}
