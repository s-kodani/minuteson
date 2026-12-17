import CoreAudio
import Darwin
import Foundation
import XCTest

@testable import MONMacOSCapture

final class CaptureQueueTests: XCTestCase {
  func testTheQueueRunsAtTheRequestedClassEvenWhenSubmittedFromALowerOne() {
    for (qos, expected) in [
      (DispatchQoS.userInteractive, QOS_CLASS_USER_INTERACTIVE),
      (DispatchQoS.userInitiated, QOS_CLASS_USER_INITIATED),
    ] {
      let queue = CaptureQueue.make(label: "app.mon.capture.test-\(qos.qosClass)", qos: qos)
      let done = expectation(description: "ran")
      let observed = Observed()
      DispatchQueue.global(qos: .utility).async {
        queue.async {
          observed.set(qos_class_self())
          done.fulfill()
        }
      }
      wait(for: [done], timeout: 5)
      XCTAssertEqual(observed.value, expected)
    }
  }

  /// 取得（IOProc）の後ろの配送・変換・合成は user-interactive、保存は user-initiated 以上。
  func testTheTapChainQueuesCarryTheIntendedClasses() throws {
    XCTAssertEqual(CaptureQueue.delivery.qosClass, .userInteractive)
    XCTAssertEqual(CaptureQueue.conversion.qosClass, .userInteractive)
    XCTAssertEqual(CaptureQueue.storage.qosClass, .userInitiated)

    let root = try canonicalTemporaryDirectory()
    defer { try? FileManager.default.removeItem(at: root) }
    let owner = UUID().uuidString.lowercased()
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(output: root, owner: owner, commits: commits)
    _ = try RawRecordingSegments(
      output: root, owner: owner, lane: "system", commits: commits, wavSession: writer)
    let driver = NativeCoreAudioCaptureDriver(scope: .system, hal: NoOverloadHAL())
    _ = CoreAudioCaptureStream(driver: driver, deliver: { _, _ in }, ended: { _, _ in })

    let expected: [String: DispatchQoS.QoSClass] = [
      "app.mon.capture.tap-io": .userInteractive,
      "app.mon.capture.tap-overload": .userInteractive,
      "app.mon.capture.tap-delivery": .userInteractive,
      "app.mon.capture.raw-segments": .userInteractive,
      "app.mon.capture.wav-dsp": .userInteractive,
      "app.mon.capture.segment-commits": .userInitiated,
      "app.mon.capture.telemetry": .userInteractive,
    ]
    // テレメトリは公開側が作るため、ここでは作らずに登録の有無だけを除く。
    for (label, qos) in expected where label != "app.mon.capture.telemetry" {
      XCTAssertEqual(CaptureQueue.registeredQoS(label), qos, label)
    }
  }
}

private final class Observed: @unchecked Sendable {
  private let lock = NSLock()
  private var stored: qos_class_t?
  func set(_ value: qos_class_t) { lock.withLock { stored = value } }
  var value: qos_class_t? { lock.withLock { stored } }
}

private final class NoOverloadHAL: CoreAudioTapHAL, @unchecked Sendable {
  func processes() throws -> [(pid: pid_t, objectID: AudioObjectID)] { [] }
  func createTap(_ description: CATapDescription) throws -> AudioObjectID { 1 }
  func tapUID(_ tap: AudioObjectID) throws -> String { "" }
  func createAggregate(tapUID: String) throws -> AudioObjectID { 1 }
  func format(_ tap: AudioObjectID) throws -> AudioStreamBasicDescription {
    AudioStreamBasicDescription()
  }
  func processPID(_ object: AudioObjectID) throws -> pid_t { 0 }
  func alive(_ device: AudioObjectID) throws -> UInt32 { 1 }
  func createIO(_ device: AudioObjectID, queue: DispatchQueue, block: @escaping AudioDeviceIOBlock)
    throws -> AudioDeviceIOProcID
  { { _, _, _, _, _, _, _ in noErr } }
  func start(_ device: AudioObjectID, io: AudioDeviceIOProcID) -> OSStatus { noErr }
  func stop(_ device: AudioObjectID, io: AudioDeviceIOProcID) -> OSStatus { noErr }
  func destroyIO(_ device: AudioObjectID, io: AudioDeviceIOProcID) throws {}
  func destroyAggregate(_ device: AudioObjectID) throws {}
  func destroyTap(_ tap: AudioObjectID) throws {}
}
