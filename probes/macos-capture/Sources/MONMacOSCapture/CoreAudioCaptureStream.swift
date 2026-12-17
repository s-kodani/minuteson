import CoreMedia
import Foundation
import MONCaptureCore
import ScreenCaptureKit

/// Driver calls are serialized away from the helper's main actor. Native stop
/// must close and drain the actual IO callback before its receipt is delivered.
protocol CoreAudioCaptureDriver: AnyObject, Sendable {
  func start(
    sample: @escaping @Sendable (CMSampleBuffer) -> Void,
    failure: @escaping @Sendable (Error) -> Void
  ) throws
  func stop() throws
  func detach() throws
  func afterAcceptedPCM(_ observation: @escaping @Sendable () -> Void)
  /// OS が示す再生の有無（監視が最後に読んだ値）。nil は不明。
  var playingOutput: Bool? { get }
}
extension CoreAudioCaptureDriver {
  var playingOutput: Bool? { nil }
  // Test drivers invoke sample synchronously and own no upstream queue.
  func afterAcceptedPCM(_ observation: @escaping @Sendable () -> Void) { observation() }
}

final class CoreAudioCaptureStream: SystemCaptureStream, @unchecked Sendable {
  let native: SCStream? = nil
  var synchronizationClock: CMClock? { CMClockGetHostTimeClock() }
  let applicationName: String?
  let bundleIdentifier: String?
  private let driver: any CoreAudioCaptureDriver
  private let operationQueue = DispatchQueue(label: "app.mon.capture.tap-control")
  private let deliveryQueue = DispatchQueue(label: "app.mon.capture.tap-delivery")
  private var pendingPackets = 0
  private var pendingBytes = 0
  private var pendingNanoseconds: Int64 = 0
  private let lock = NSLock()
  private var stopRequested = false
  private var started = false
  private var startAttempted = false
  private var detached = false
  private var acceptsSamples = false
  private var failureReported = false
  private var drainsOnFailure = false
  private let mayContinue: @Sendable () -> Bool
  private let deliver: @Sendable (CoreAudioCaptureStream, CMSampleBuffer) -> Void
  private let ended: @Sendable (CoreAudioCaptureStream, Error) -> Void

  init(
    driver: any CoreAudioCaptureDriver, applicationName: String? = nil,
    bundleIdentifier: String? = nil,
    mayContinue: @escaping @Sendable () -> Bool = { true },
    deliver: @escaping @Sendable (CoreAudioCaptureStream, CMSampleBuffer) -> Void,
    ended: @escaping @Sendable (CoreAudioCaptureStream, Error) -> Void
  ) {
    self.driver = driver
    self.applicationName = applicationName
    self.bundleIdentifier = bundleIdentifier
    self.mayContinue = mayContinue
    self.deliver = deliver
    self.ended = ended
  }

  func start() async throws {
    try await operation { source in
      guard source.mayContinue(),
        source.lock.withLock({
          guard !source.stopRequested && !source.startAttempted && !source.detached else {
            return false
          }
          source.startAttempted = true
          return true
        })
      else { throw ProbeError.capture("tap start is obsolete or stopped") }
      source.lock.withLock { source.acceptsSamples = true }
      do {
        try source.driver.start(
          sample: { [weak source] in source?.receive($0) },
          failure: { [weak source] in source?.fail($0) })
        source.lock.withLock { source.started = true }
        guard source.mayContinue(), source.lock.withLock({ !source.stopRequested }) else {
          throw ProbeError.capture("tap start completed after a stop request")
        }
      } catch {
        source.lock.withLock { source.acceptsSamples = false }
        throw error
      }
    }
  }

  func stop() async throws {
    try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
      requestStop { error in
        if let error { continuation.resume(throwing: error) } else { continuation.resume() }
      }
    }
  }

  func requestStop(_ completion: @escaping @Sendable (Error?) -> Void) {
    lock.withLock { stopRequested = true }
    operationQueue.async { [self] in
      do {
        try driver.stop()
        lock.withLock {
          acceptsSamples = false
          started = false
        }
        deliveryQueue.sync {}
        completion(nil)
      } catch {
        lock.withLock { acceptsSamples = false }
        deliveryQueue.sync {}
        completion(error)
      }
    }
  }

  func detach() throws {
    // This synchronous call is made only from the recorder's control task,
    // never the tap's callback/delivery queues.
    try operationQueue.sync {
      if lock.withLock({ detached }) { return }
      // The recorder can retire a source after a native failure notification,
      // without an explicit UI stop. A failure is not proof that IO stopped.
      try driver.stop()
      lock.withLock {
        acceptsSamples = false
        started = false
      }
      deliveryQueue.sync {}
      try driver.detach()
      lock.withLock {
        detached = true
        acceptsSamples = false
      }
      deliveryQueue.sync {}
    }
  }

  private struct OwnedSample: @unchecked Sendable { let value: CMSampleBuffer }

  var playingOutput: Bool? { driver.playingOutput }

  func afterAcceptedPCM(_ observation: @escaping @Sendable () -> Void) {
    driver.afterAcceptedPCM { [self] in
      // Share admission ordering with receive: an accepted sample cannot sit
      // between its state check and dispatch while this fence passes it.
      lock.withLock { deliveryQueue.async(execute: observation) }
    }
  }

  // 型推論の時間を抑えるため、サンプルの量と時刻の計算を分けて書く。
  private static func byteCount(_ sample: CMSampleBuffer) -> Int {
    if let block = sample.dataBuffer {
      return CMBlockBufferGetDataLength(block)
    }
    return CMSampleBufferGetTotalSampleSize(sample)
  }

  private static func durationNanoseconds(_ sample: CMSampleBuffer, frames: Int) -> Int64 {
    guard let format = sample.formatDescription,
      let description = CMAudioFormatDescriptionGetStreamBasicDescription(format)
    else { return 0 }
    let rate: Double = description.pointee.mSampleRate
    guard rate > 0 else { return 0 }
    let nanoseconds: Double = (Double(frames) * 1_000_000_000 / rate).rounded(.up)
    return Int64(exactly: nanoseconds) ?? 0
  }

  private static func presentationNanoseconds(_ sample: CMSampleBuffer) -> Int64 {
    let seconds: Double = CMTimeGetSeconds(sample.presentationTimeStamp)
    let nanoseconds: Double = (seconds * 1_000_000_000).rounded()
    return Int64(exactly: nanoseconds) ?? -1
  }

  private func receive(_ sample: CMSampleBuffer) {
    let frames = sample.numSamples
    let bytes = Self.byteCount(sample)
    let duration = Self.durationNanoseconds(sample, frames: frames)
    let overflow = lock.withLock {
      guard acceptsSamples && !detached && !failureReported else { return false }
      guard pendingPackets < 64,
        CaptureCore.permitsPending(
          bytes: pendingBytes, nanoseconds: pendingNanoseconds, packets: pendingPackets,
          nextBytes: bytes, nextNanoseconds: duration)
      else { return true }
      pendingPackets += 1
      pendingBytes += bytes
      pendingNanoseconds += duration
      let owned = OwnedSample(value: sample)
      deliveryQueue.async { [self] in
        defer {
          lock.withLock {
            pendingPackets -= 1
            pendingBytes -= bytes
            pendingNanoseconds -= duration
          }
        }
        // Samples admitted before the actual OS stop are drained, not replaced
        // with invented silence. Recorder ownership still rejects retired epochs.
        if lock.withLock({ !detached && (!failureReported || drainsOnFailure) }) {
          deliver(self, owned.value)
        }
      }
      return false
    }
    if overflow {
      let start = Self.presentationNanoseconds(sample)
      let (end, overflow) = start.addingReportingOverflow(duration)
      mon_capture_pressure(0, 1, start, overflow ? -1 : end, UInt64(max(0, frames)))
      fail(CaptureInputFault.acquisitionOverload, drain: true)
    }
  }

  private func fail(_ error: Error, drain: Bool = false) {
    let notify = lock.withLock {
      guard !detached, !failureReported else { return false }
      failureReported = true
      acceptsSamples = false
      drainsOnFailure = drain
      return true
    }
    if notify {
      operationQueue.async { [self] in
        // Leave failed-stop resources owned. Detach/replacement must retry and
        // prove stop rather than interpreting the error as an OS stop receipt.
        do {
          try driver.stop()
          lock.withLock { started = false }
        } catch {}
        deliveryQueue.async { [self] in ended(self, error) }
      }
    }
  }

  private func operation(_ body: @escaping @Sendable (CoreAudioCaptureStream) throws -> Void)
    async throws
  {
    try await withCheckedThrowingContinuation { continuation in
      operationQueue.async { [self] in
        do {
          try body(self)
          continuation.resume()
        } catch { continuation.resume(throwing: error) }
      }
    }
  }
}
