import AVFoundation
import CoreAudio
import CoreMedia
import Darwin
import Foundation
import Synchronization

/// Explicit inclusive/exclusive scope. An empty application selection must
/// never be interpreted as permission to acquire global output.
enum CoreAudioTapScope: Equatable, Sendable {
  case system
  case application(CaptureApplicationIdentity)

  func description(
    objects: [(pid: pid_t, objectID: AudioObjectID)], ownPID: pid_t,
    family: CaptureProcessFamily.Members? = nil
  )
    throws -> CATapDescription
  {
    guard objects.count <= TapAudioProcesses.maximumObjects,
      objects.allSatisfy({ $0.pid > 0 && $0.objectID != kAudioObjectUnknown }),
      Set(objects.map(\.objectID)).count == objects.count
    else { throw ProbeError.capture("tap process catalog is invalid or ambiguous") }
    let description: CATapDescription
    switch self {
    case .system:
      guard ownPID > 0 else { throw ProbeError.capture("tap owner PID is invalid") }
      description = CATapDescription(
        stereoGlobalTapButExcludeProcesses: objects.filter { $0.pid == ownPID }.map(\.objectID))
    case .application(let identity):
      guard identity.valid, identity.pid != ownPID else {
        throw ProbeError.capture("selected tap application identity is invalid")
      }
      if let family, family[identity.pid] != identity.launchTimeUs {
        throw ProbeError.capture("tap application family has another root")
      }
      let selected = objects.filter { object in
        if let family { return family[object.pid] != nil }
        return object.pid == identity.pid
      }.map(\.objectID)
      // No name/bundle-only selection or global fallback. Production supplies
      // the verified root and descendants, including child-only audio objects.
      guard !selected.isEmpty else {
        throw ProbeError.capture("selected application has no audio process object; no fallback")
      }
      description = CATapDescription(stereoMixdownOfProcesses: selected)
    }
    description.name = "MON audio-only capture"
    description.isPrivate = true
    description.muteBehavior = .unmuted
    return description
  }
}

/// Allows native ownership/cleanup failures to be tested without creating any
/// OS tap, aggregate device, permission request or audio input.
protocol CoreAudioTapHAL: Sendable {
  func processes() throws -> [(pid: pid_t, objectID: AudioObjectID)]
  func createTap(_ description: CATapDescription) throws -> AudioObjectID
  func tapUID(_ tap: AudioObjectID) throws -> String
  func createAggregate(tapUID: String) throws -> AudioObjectID
  func format(_ tap: AudioObjectID) throws -> AudioStreamBasicDescription
  func processPID(_ object: AudioObjectID) throws -> pid_t
  func alive(_ device: AudioObjectID) throws -> UInt32
  func createIO(
    _ device: AudioObjectID, queue: DispatchQueue,
    block: @escaping AudioDeviceIOBlock
  ) throws -> AudioDeviceIOProcID
  /// IO が締め切りを過ぎたときの通知（kAudioDeviceProcessorOverload）を受け取る。通知は
  /// HAL の IO スレッドから同期で呼ばれるため、`block` は短く保つ。解除は `remove` を呼ぶ。
  func observeProcessorOverload(
    _ device: AudioObjectID, queue: DispatchQueue, block: @escaping @Sendable () -> Void
  ) throws -> ProcessorOverloadObservation?
  func removeProcessorOverloadObservation(_ observation: ProcessorOverloadObservation)
  /// OS が示す「再生しているか」。`processes` のどれかが出力の IO を動かしているか。
  /// 読めなければ nil。IO の外（制御側の監視）だけで呼ぶ。
  func processesRunningOutput(_ processes: [AudioObjectID]) -> Bool?
  /// 既定の出力機器が、いずれかのプロセスで動作中か。読めなければ nil。
  func defaultOutputRunningSomewhere() -> Bool?
  /// タップの状態の変化（プロセス一覧・各プロセスの出力 IO・集約機器の生存・タップの形式）を
  /// `queue` へ通知する。nil は未対応で、呼び出し側は従来どおり 250 ms ごとに読む。
  func observeChanges(
    aggregate: AudioObjectID, tap: AudioObjectID, queue: DispatchQueue,
    block: @escaping @Sendable () -> Void
  ) -> HALChangeObservation?
  func start(_ device: AudioObjectID, io: AudioDeviceIOProcID) -> OSStatus
  func stop(_ device: AudioObjectID, io: AudioDeviceIOProcID) -> OSStatus
  func destroyIO(_ device: AudioObjectID, io: AudioDeviceIOProcID) throws
  func destroyAggregate(_ device: AudioObjectID) throws
  func destroyTap(_ tap: AudioObjectID) throws
}

/// HAL の変更通知の登録。`cancel()` は何度呼んでもよい。解除の後は通知が来ない（実行中の通知は
/// 登録に使ったキューが直列のため、`queue.sync {}` で待てる）。
final class HALChangeObservation: @unchecked Sendable {
  private let lock = NSLock()
  private var action: (@Sendable () -> Void)?
  init(cancel: @escaping @Sendable () -> Void) { action = cancel }
  func cancel() {
    let run = lock.withLock { () -> (@Sendable () -> Void)? in
      defer { action = nil }
      return action
    }
    run?()
  }
}

/// IO スレッドから数えるための、ロックを使わない回数。
final class OverloadCounter: Sendable { let value = Atomic<Int>(0) }

/// 登録したリスナーの解除に使う。
struct ProcessorOverloadObservation: @unchecked Sendable {
  let device: AudioObjectID
  let queue: DispatchQueue
  let listener: AudioObjectPropertyListenerBlock
}

extension CoreAudioTapHAL {
  func observeProcessorOverload(
    _ device: AudioObjectID, queue: DispatchQueue, block: @escaping @Sendable () -> Void
  ) throws -> ProcessorOverloadObservation? { nil }
  func removeProcessorOverloadObservation(_ observation: ProcessorOverloadObservation) {}
  // テスト用の HAL は再生の情報を持たない。
  func processesRunningOutput(_ processes: [AudioObjectID]) -> Bool? { nil }
  func defaultOutputRunningSomewhere() -> Bool? { nil }
  func observeChanges(
    aggregate: AudioObjectID, tap: AudioObjectID, queue: DispatchQueue,
    block: @escaping @Sendable () -> Void
  ) -> HALChangeObservation? { nil }
}

/// All lifecycle methods are serialized by CoreAudioCaptureStream. HAL blocks
/// copy borrowed bytes on a separate synchronous callback queue before return.
final class NativeCoreAudioCaptureDriver: CoreAudioCaptureDriver, @unchecked Sendable {
  private let scope: CoreAudioTapScope
  private let hal: any CoreAudioTapHAL
  private let ioQueue = CaptureQueue.make(
    label: "app.mon.capture.tap-io", qos: CaptureQueue.delivery)
  private let monitorQueue = DispatchQueue(label: "app.mon.capture.tap-monitor")
  private var monitor: DispatchSourceTimer?
  private var changeObservation: HALChangeObservation?
  private var monitorActive = false
  private var tickScheduled = false
  /// 変更通知を使えるときの確認間隔（取りこぼしの保険）。使えないときは 250 ms ごと。
  static let heartbeatWithNotifications: DispatchTimeInterval = .seconds(2)
  static let pollingInterval: DispatchTimeInterval = .milliseconds(250)
  private var tap: AudioObjectID = AudioObjectID(kAudioObjectUnknown)
  private var aggregate: AudioObjectID = AudioObjectID(kAudioObjectUnknown)
  private var io: AudioDeviceIOProcID?
  private var startAttempted = false
  private var running = false
  private var acquired = false
  private var detached = false
  private let requireIdentity: @Sendable (CaptureApplicationIdentity) throws -> Void
  private let mayContinue: @Sendable () -> Bool
  private let processFamily: CaptureProcessFamily?
  private let playbackLock = NSLock()
  private var playback: Bool?
  // IO スレッドからの通知は数を数えるだけにする（記録・出力は監視側で行う）。
  private let overloadQueue = CaptureQueue.make(
    label: "app.mon.capture.tap-overload", qos: CaptureQueue.delivery)
  private let overloadCount = OverloadCounter()
  private var overloadObservation: ProcessorOverloadObservation?
  private var reportedOverloads = 0

  /// HAL が「IO の周期が締め切りを過ぎた」と通知した回数。負荷で配送が遅れた目安になる。
  var processorOverloads: Int { overloadCount.value.load(ordering: .relaxed) }

  /// 250 ms ごとの監視が読んだ「再生しているか」の最新値。IO・配達のキューは待たない。
  /// 読めない間は nil（呼び出し側は無音の確証に使わない）。
  var playingOutput: Bool? { playbackLock.withLock { playback } }

  init(
    scope: CoreAudioTapScope, hal: any CoreAudioTapHAL = NativeCoreAudioTapHAL(),
    processFamily: CaptureProcessFamily? = nil,
    mayContinue: @escaping @Sendable () -> Bool = { true },
    requireIdentity: @escaping @Sendable (CaptureApplicationIdentity) throws -> Void =
      CaptureApplications.current
  ) {
    self.scope = scope
    self.processFamily = processFamily
    self.hal = hal
    self.mayContinue = mayContinue
    self.requireIdentity = requireIdentity
  }

  func afterAcceptedPCM(_ observation: @escaping @Sendable () -> Void) {
    ioQueue.async(execute: observation)
  }

  func start(
    sample: @escaping @Sendable (CMSampleBuffer) -> Void,
    failure: @escaping @Sendable (Error) -> Void
  ) throws {
    guard !acquired, !detached else { throw ProbeError.capture("tap acquisition already owned") }
    acquired = true
    guard mayContinue() else {
      throw ProbeError.capture("tap acquisition cancelled before preparation")
    }
    if case .application(let identity) = scope { try requireIdentity(identity) }
    let objects = try hal.processes()
    let family = try processFamily?.snapshot()
    let description = try scope.description(objects: objects, ownPID: getpid(), family: family)
    let selectedProcesses = Dictionary(
      uniqueKeysWithValues: objects.filter {
        description.processes.contains($0.objectID)
      }.map { ($0.objectID, $0.pid) })
    tap = try hal.createTap(description)
    let uid = try hal.tapUID(tap)
    aggregate = try hal.createAggregate(tapUID: uid)
    let asbd = try hal.format(tap)
    let format = try CoreAudioTapSample.format(asbd)
    let formatBox = SendableFormat(value: format)
    io = try hal.createIO(aggregate, queue: ioQueue) {
      _, input, timestamp, _, _ in
      // Zero-length callbacks are not evidence of denied permission or PCM.
      let buffers = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: input))
      guard buffers.count <= 32 else {
        failure(ProbeError.capture("tap input exceeds bounded plane capacity"))
        return
      }
      if buffers.count == 0 || buffers.allSatisfy({ $0.mDataByteSize == 0 }) { return }
      do {
        sample(
          try CoreAudioTapSample.copy(
            input, time: timestamp.pointee,
            format: formatBox.value))
      } catch { failure(error) }
    }
    if case .application(let identity) = scope {
      try requireIdentity(identity)
      try requireObjects(description.processes, pid: identity.pid, family: family)
    }
    // 過負荷の通知は診断だけに使う。登録に失敗しても録音は妨げない。
    overloadObservation = try? hal.observeProcessorOverload(
      aggregate, queue: overloadQueue,
      block: { [overloadCount] in _ = overloadCount.value.add(1, ordering: .relaxed) })
    guard mayContinue() else {
      throw ProbeError.capture("tap acquisition cancelled before native IO start")
    }
    // Permission may be requested only here, at an explicitly requested start.
    // Even a failed start retains the IO ID until stop/detach prove closure.
    startAttempted = true
    guard let io else { throw ProbeError.capture("tap IO callback is missing") }
    try checked(hal.start(aggregate, io: io), "start tap IO")
    running = true
    let selected = description.processes
    let tapID = tap
    let aggregateID = aggregate
    let tick: @Sendable () -> Void = { [weak self] in
      guard let self, self.playbackLock.withLock({ self.monitorActive }) else { return }
      do {
        if case .application(let identity) = self.scope {
          try self.requireIdentity(identity)
          let currentFamily = try self.processFamily?.snapshot()
          let currentObjects = try self.hal.processes()
          let current = try self.scope.description(
            objects: currentObjects, ownPID: getpid(), family: currentFamily)
          let currentProcesses = Dictionary(
            uniqueKeysWithValues: currentObjects.filter {
              current.processes.contains($0.objectID)
            }.map { ($0.objectID, $0.pid) })
          guard Set(current.processes) == Set(selected), currentProcesses == selectedProcesses,
            family == nil
              || selectedProcesses.values.allSatisfy({ currentFamily?[$0] == family?[$0] })
          else { throw ProbeError.capture("selected application audio processes changed") }
          try self.requireObjects(selected, pid: identity.pid, family: currentFamily)
        }
        let alive = try self.hal.alive(aggregateID)
        let current = try self.hal.format(tapID)
        guard alive == 1, Self.sameFormat(asbd, current) else {
          throw ProbeError.capture("tap device disconnected or audio format changed")
        }
      } catch { failure(error) }
      self.refreshPlayback(selected: selected)
      self.reportOverloads()
    }
    playbackLock.withLock { monitorActive = true }
    // プロセス一覧・出力 IO・集約機器・タップの形式の変化は HAL の通知で受ける。通知が来たら
    // 50 ms まとめて 1 回だけ確認する。通知を使えないときは従来どおり 250 ms ごとに読む。
    changeObservation = hal.observeChanges(
      aggregate: aggregateID, tap: tapID, queue: monitorQueue,
      block: { [weak self] in
        guard let self else { return }
        let first = self.playbackLock.withLock { () -> Bool in
          guard self.monitorActive, !self.tickScheduled else { return false }
          self.tickScheduled = true
          return true
        }
        guard first else { return }
        self.monitorQueue.asyncAfter(deadline: .now() + .milliseconds(50)) { [weak self] in
          self?.playbackLock.withLock { self?.tickScheduled = false }
          tick()
        }
      })
    let interval =
      changeObservation == nil ? Self.pollingInterval : Self.heartbeatWithNotifications
    let timer = DispatchSource.makeTimerSource(queue: monitorQueue)
    timer.schedule(deadline: .now() + .milliseconds(250), repeating: interval)
    timer.setEventHandler(handler: tick)
    monitor = timer
    timer.resume()
  }

  /// kAudioProcessPropertyIsRunningOutput は、そのプロセスが出力ストリームの IO を動かしている
  /// （0=動かしていない、1=動かしている）ことだけを示す。実際に無音かは示さないため、
  /// 録音側は「再生している」を無音の確証にせず、待つ根拠にだけ使う。
  /// アプリ指定では選んだ対象、PC 全体では自プロセス以外の全プロセスを見る。
  /// どれも読めない場合は既定の出力機器の kAudioDevicePropertyDeviceIsRunningSomewhere で代える。
  private func refreshPlayback(selected: [AudioObjectID]) {
    var value: Bool?
    switch scope {
    case .application:
      value = hal.processesRunningOutput(selected)
    case .system:
      if let objects = try? hal.processes() {
        let others = objects.filter { $0.pid != getpid() }.map(\.objectID)
        value = hal.processesRunningOutput(others)
      }
      if value == nil { value = hal.defaultOutputRunningSomewhere() }
    }
    playbackLock.withLock { playback = value }
  }

  /// 回数が増えていたら、累計を標準エラーへ 1 行出す（監視の周期ごとに多くても 1 行）。
  private func reportOverloads() {
    let count = processorOverloads
    guard count > reportedOverloads else { return }
    reportedOverloads = count
    FileHandle.standardError.write(Data("mon_capture_tap_overload: count=\(count)\n".utf8))
  }

  func stop() throws {
    playbackLock.withLock { monitorActive = false }
    changeObservation?.cancel()
    changeObservation = nil
    monitor?.cancel()
    monitor = nil
    monitorQueue.sync {}
    if let observation = overloadObservation {
      hal.removeProcessorOverloadObservation(observation)
      overloadObservation = nil
      overloadQueue.sync {}
    }
    reportOverloads()
    playbackLock.withLock { playback = nil }
    if let io {
      if running || startAttempted {
        let status = hal.stop(aggregate, io: io)
        // A failed start can already have no running IO; a running source must
        // obtain an actual successful stop, not interpret an error as closure.
        guard status == noErr || (!running && status == kAudioHardwareNotRunningError) else {
          throw CaptureFailureGuide.coreAudioFailure(status, operation: "stop tap IO")
        }
        running = false
        startAttempted = false
      }
      try hal.destroyIO(aggregate, io: io)
      self.io = nil
    }
    ioQueue.sync {}
  }

  func detach() throws {
    guard !running, !startAttempted, io == nil else {
      throw ProbeError.capture("tap native IO closure has not been proven")
    }
    if detached { return }
    if aggregate != kAudioObjectUnknown {
      try hal.destroyAggregate(aggregate)
      aggregate = AudioObjectID(kAudioObjectUnknown)
    }
    if tap != kAudioObjectUnknown {
      try hal.destroyTap(tap)
      tap = AudioObjectID(kAudioObjectUnknown)
    }
    detached = true
  }

  private struct SendableFormat: @unchecked Sendable { let value: AVAudioFormat }

  static func sameFormat(_ a: AudioStreamBasicDescription, _ b: AudioStreamBasicDescription) -> Bool
  {
    a.mSampleRate == b.mSampleRate && a.mFormatID == b.mFormatID
      && a.mFormatFlags == b.mFormatFlags && a.mBytesPerPacket == b.mBytesPerPacket
      && a.mFramesPerPacket == b.mFramesPerPacket && a.mBytesPerFrame == b.mBytesPerFrame
      && a.mChannelsPerFrame == b.mChannelsPerFrame && a.mBitsPerChannel == b.mBitsPerChannel
  }

  private func requireObjects(
    _ selected: [AudioObjectID], pid: pid_t, family: CaptureProcessFamily.Members?
  ) throws {
    guard !selected.isEmpty else { throw ProbeError.capture("selected tap objects are empty") }
    if let family { try processFamily?.verify(family) }
    for object in selected {
      let current = try hal.processPID(object)
      guard family.map({ $0[current] != nil }) ?? (current == pid) else {
        throw ProbeError.capture("tap process object identity changed")
      }
    }
  }

  private func checked(_ status: OSStatus, _ operation: String) throws {
    guard status == noErr else {
      throw CaptureFailureGuide.coreAudioFailure(status, operation: operation)
    }
  }
}

struct NativeCoreAudioTapHAL: CoreAudioTapHAL {
  func processes() throws -> [(pid: pid_t, objectID: AudioObjectID)] {
    try TapAudioProcesses.list()
  }
  func createTap(_ description: CATapDescription) throws -> AudioObjectID {
    var tap = AudioObjectID(kAudioObjectUnknown)
    try checked(AudioHardwareCreateProcessTap(description, &tap), "create process tap")
    guard tap != kAudioObjectUnknown else { throw ProbeError.capture("created tap is missing") }
    return tap
  }
  func tapUID(_ tap: AudioObjectID) throws -> String {
    try string(tap, kAudioTapPropertyUID)
  }
  func createAggregate(tapUID: String) throws -> AudioObjectID {
    let specification: [String: Any] = [
      kAudioAggregateDeviceNameKey: "MON Audio-only Tap",
      kAudioAggregateDeviceUIDKey: "app.mon.capture.audio-only.\(UUID().uuidString)",
      kAudioAggregateDeviceIsPrivateKey: true,
      kAudioAggregateDeviceTapAutoStartKey: true,
      kAudioAggregateDeviceTapListKey: [[kAudioSubTapUIDKey: tapUID]],
    ]
    var device = AudioObjectID(kAudioObjectUnknown)
    try checked(
      AudioHardwareCreateAggregateDevice(specification as CFDictionary, &device),
      "create tap aggregate")
    guard device != kAudioObjectUnknown else {
      throw ProbeError.capture("created aggregate is missing")
    }
    return device
  }
  func format(_ tap: AudioObjectID) throws -> AudioStreamBasicDescription {
    try value(tap, kAudioTapPropertyFormat)
  }
  func processPID(_ object: AudioObjectID) throws -> pid_t {
    try value(object, kAudioProcessPropertyPID)
  }
  func alive(_ device: AudioObjectID) throws -> UInt32 {
    try value(device, kAudioDevicePropertyDeviceIsAlive)
  }
  func observeProcessorOverload(
    _ device: AudioObjectID, queue: DispatchQueue, block: @escaping @Sendable () -> Void
  ) throws -> ProcessorOverloadObservation? {
    var address = AudioObjectPropertyAddress(
      mSelector: kAudioDeviceProcessorOverload,
      mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    let listener: AudioObjectPropertyListenerBlock = { _, _ in block() }
    try checked(
      AudioObjectAddPropertyListenerBlock(device, &address, queue, listener),
      "observe tap processor overload")
    return ProcessorOverloadObservation(device: device, queue: queue, listener: listener)
  }
  func removeProcessorOverloadObservation(_ observation: ProcessorOverloadObservation) {
    var address = AudioObjectPropertyAddress(
      mSelector: kAudioDeviceProcessorOverload,
      mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    _ = AudioObjectRemovePropertyListenerBlock(
      observation.device, &address, observation.queue, observation.listener)
  }
  func observeChanges(
    aggregate: AudioObjectID, tap: AudioObjectID, queue: DispatchQueue,
    block: @escaping @Sendable () -> Void
  ) -> HALChangeObservation? {
    let observer = TapChangeObserver(queue: queue, block: block)
    guard observer.start(aggregate: aggregate, tap: tap) else { return nil }
    return HALChangeObservation { observer.cancel() }
  }
  func createIO(
    _ device: AudioObjectID, queue: DispatchQueue,
    block: @escaping AudioDeviceIOBlock
  ) throws -> AudioDeviceIOProcID {
    var io: AudioDeviceIOProcID?
    try checked(
      AudioDeviceCreateIOProcIDWithBlock(&io, device, queue, block), "create tap IO callback")
    guard let io else { throw ProbeError.capture("created tap IO callback is missing") }
    return io
  }
  func processesRunningOutput(_ processes: [AudioObjectID]) -> Bool? {
    var read = false
    for object in processes {
      guard let running: UInt32 = try? value(object, kAudioProcessPropertyIsRunningOutput) else {
        continue
      }
      read = true
      if running != 0 { return true }
    }
    return read || processes.isEmpty ? false : nil
  }
  func defaultOutputRunningSomewhere() -> Bool? {
    guard
      let device: AudioObjectID = try? value(
        AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyDefaultOutputDevice),
      device != kAudioObjectUnknown,
      let running: UInt32 = try? value(device, kAudioDevicePropertyDeviceIsRunningSomewhere)
    else { return nil }
    return running != 0
  }
  func start(_ device: AudioObjectID, io: AudioDeviceIOProcID) -> OSStatus {
    AudioDeviceStart(device, io)
  }
  func stop(_ device: AudioObjectID, io: AudioDeviceIOProcID) -> OSStatus {
    AudioDeviceStop(device, io)
  }
  func destroyIO(_ device: AudioObjectID, io: AudioDeviceIOProcID) throws {
    try checked(AudioDeviceDestroyIOProcID(device, io), "destroy tap IO callback")
  }
  func destroyAggregate(_ device: AudioObjectID) throws {
    try checked(AudioHardwareDestroyAggregateDevice(device), "destroy tap aggregate")
  }
  func destroyTap(_ tap: AudioObjectID) throws {
    try checked(AudioHardwareDestroyProcessTap(tap), "destroy process tap")
  }

  private func checked(_ status: OSStatus, _ operation: String) throws {
    guard status == noErr else {
      throw CaptureFailureGuide.coreAudioFailure(status, operation: operation)
    }
  }

  private func value<T>(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) throws
    -> T
  {
    var address = AudioObjectPropertyAddress(
      mSelector: selector,
      mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    let pointer = UnsafeMutablePointer<T>.allocate(capacity: 1)
    defer { pointer.deallocate() }
    var size = UInt32(MemoryLayout<T>.stride)
    try checked(
      AudioObjectGetPropertyData(object, &address, 0, nil, &size, pointer), "read tap property")
    guard size == MemoryLayout<T>.stride else {
      throw ProbeError.capture("tap property size changed")
    }
    return pointer.move()
  }

  private func string(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) throws
    -> String
  {
    let result: CFString = try value(object, selector)
    guard CFStringGetLength(result) > 0, CFStringGetLength(result) <= 1024 else {
      throw ProbeError.capture("tap UID is missing or exceeds capacity")
    }
    return result as String
  }
}

/// タップの状態を読み取る側の変更通知（HAL のプロパティリスナー）。
///
/// - システム: プロセス一覧（`kAudioHardwarePropertyProcessObjectList`）。変わったら、各プロセスの
///   `IsRunningOutput` のリスナーを付け直す。
/// - 集約機器: `kAudioDevicePropertyDeviceIsAlive`。タップ: `kAudioTapPropertyFormat`。
/// - 各プロセス: `kAudioProcessPropertyIsRunningOutput`。
/// 通知は `queue`（直列）で届く。必須のリスナー（一覧・生存・形式）を付けられなければ失敗とし、
/// 呼び出し側は従来の 250 ms ごとの読み取りを続ける。個々のプロセスのリスナーは付けられなくても
/// 失敗にしない（heartbeat が補う）。
final class TapChangeObserver: @unchecked Sendable {
  private struct Registration {
    let object: AudioObjectID
    let selector: AudioObjectPropertySelector
    let listener: AudioObjectPropertyListenerBlock
  }
  private let queue: DispatchQueue
  private let block: @Sendable () -> Void
  private let lock = NSLock()
  private var fixed: [Registration] = []
  private var processes: [AudioObjectID: Registration] = [:]
  private var cancelled = false

  init(queue: DispatchQueue, block: @escaping @Sendable () -> Void) {
    self.queue = queue
    self.block = block
  }

  private func add(
    _ object: AudioObjectID, _ selector: AudioObjectPropertySelector,
    _ handler: @escaping AudioObjectPropertyListenerBlock
  ) -> Registration? {
    var address = AudioObjectPropertyAddress(
      mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal,
      mElement: kAudioObjectPropertyElementMain)
    guard AudioObjectAddPropertyListenerBlock(object, &address, queue, handler) == noErr else {
      return nil
    }
    return Registration(object: object, selector: selector, listener: handler)
  }

  private func remove(_ registration: Registration) {
    var address = AudioObjectPropertyAddress(
      mSelector: registration.selector, mScope: kAudioObjectPropertyScopeGlobal,
      mElement: kAudioObjectPropertyElementMain)
    _ = AudioObjectRemovePropertyListenerBlock(
      registration.object, &address, queue, registration.listener)
  }

  func start(aggregate: AudioObjectID, tap: AudioObjectID) -> Bool {
    let notify: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
      guard let self, !self.lock.withLock({ self.cancelled }) else { return }
      self.block()
    }
    let listChanged: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
      guard let self, !self.lock.withLock({ self.cancelled }) else { return }
      self.syncProcesses(notify)
      self.block()
    }
    let required = [
      add(
        AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyProcessObjectList,
        listChanged),
      add(aggregate, kAudioDevicePropertyDeviceIsAlive, notify),
      add(tap, kAudioTapPropertyFormat, notify),
    ]
    guard required.allSatisfy({ $0 != nil }) else {
      required.compactMap { $0 }.forEach(remove)
      return false
    }
    lock.withLock { fixed = required.compactMap { $0 } }
    syncProcesses(notify)
    return true
  }

  private func syncProcesses(_ notify: @escaping AudioObjectPropertyListenerBlock) {
    guard let current = try? TapAudioProcesses.list() else { return }
    let wanted = Set(current.map(\.objectID))
    let stale = lock.withLock { () -> [Registration] in
      guard !cancelled else { return [] }
      let gone = processes.keys.filter { !wanted.contains($0) }
      return gone.compactMap { processes.removeValue(forKey: $0) }
    }
    stale.forEach(remove)
    for object in wanted {
      let known = lock.withLock { cancelled || processes[object] != nil }
      if known { continue }
      guard let registration = add(object, kAudioProcessPropertyIsRunningOutput, notify) else {
        continue
      }
      let keep = lock.withLock { () -> Bool in
        guard !cancelled else { return false }
        processes[object] = registration
        return true
      }
      if !keep { remove(registration) }
    }
  }

  func cancel() {
    let all = lock.withLock { () -> [Registration] in
      cancelled = true
      defer {
        fixed = []
        processes = [:]
      }
      return fixed + Array(processes.values)
    }
    all.forEach(remove)
  }
}
