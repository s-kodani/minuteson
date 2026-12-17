import AVFoundation
import Darwin
import Foundation
import XCTest

@testable import MONMacOSCapture

private final class Calls: @unchecked Sendable {
  private let lock = NSLock()
  private(set) var full = 0
  private(set) var plain = 0
  func countFull() { lock.withLock { full += 1 } }
  func countPlain() { lock.withLock { plain += 1 } }
}

final class DurableSyncTests: XCTestCase {
  private func temporaryFile() throws -> (URL, Int32) {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    let descriptor = open(url.path, O_RDWR | O_CREAT | O_EXCL, 0o600)
    guard descriptor >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
    return (url, descriptor)
  }

  func testTheDriveFlushIsRequestedFirstAndPlainFsyncIsNotNeeded() throws {
    DurableSync.resetForTesting()
    let calls = Calls()
    let operations = DurableSync.Operations(
      full: {
        _ in
        calls.countFull()
        return 0
      },
      plain: {
        _ in
        calls.countPlain()
        return 0
      })
    try DurableSync.withOperations(operations) { try DurableSync.sync(3) }
    XCTAssertEqual(calls.full, 1)
    XCTAssertEqual(calls.plain, 0)
    XCTAssertEqual(DurableSync.snapshot, DurableSync.Counters(full: 1, fellBack: 0))
  }

  func testAFailedFullSyncReturnsToFsyncAndOnlFsyncFailureIsAnError() throws {
    DurableSync.resetForTesting()
    let calls = Calls()
    let unsupported = DurableSync.Operations(
      full: { _ in
        calls.countFull()
        errno = ENOTSUP
        return -1
      },
      plain: { _ in
        calls.countPlain()
        return 0
      })
    try DurableSync.withOperations(unsupported) {
      try DurableSync.sync(3)
      try DurableSync.sync(4)
    }
    XCTAssertEqual(calls.full, 2)
    XCTAssertEqual(calls.plain, 2)
    XCTAssertEqual(DurableSync.snapshot, DurableSync.Counters(full: 0, fellBack: 2))

    let broken = DurableSync.Operations(
      full: { _ in
        errno = EIO
        return -1
      },
      plain: { _ in
        errno = ENOSPC
        return -1
      })
    XCTAssertThrowsError(try DurableSync.withOperations(broken) { try DurableSync.sync(3) }) {
      XCTAssertEqual(($0 as? POSIXError)?.code, .ENOSPC)
    }
  }

  func testTheRealCallSucceedsOnAFileAndADirectory() throws {
    DurableSync.resetForTesting()
    let (url, descriptor) = try temporaryFile()
    defer {
      close(descriptor)
      try? FileManager.default.removeItem(at: url)
    }
    XCTAssertEqual(write(descriptor, "x", 1), 1)
    try DurableSync.sync(descriptor)
    let directory = open(FileManager.default.temporaryDirectory.path, O_RDONLY)
    defer { close(directory) }
    try DurableSync.sync(directory)
    let counters = DurableSync.snapshot
    XCTAssertEqual(counters.full + counters.fellBack, 2)
    XCTAssertThrowsError(try DurableSync.sync(-1))
  }

  /// 保存の経路（確定する単位・受領・ポインタ・ディレクトリ）がすべて F_FULLFSYNC を要求する。
  func testTheWavSaveAndRawSegmentPathsUseTheFullSync() throws {
    for failing in [false, true] {
      DurableSync.resetForTesting()
      let calls = Calls()
      let operations = DurableSync.Operations(
        full: { descriptor in
          calls.countFull()
          if failing {
            errno = ENOTSUP
            return -1
          }
          return fcntl(descriptor, F_FULLFSYNC)
        },
        plain: { descriptor in
          calls.countPlain()
          return fsync(descriptor)
        })
      let root = try canonicalTemporaryDirectory()
      defer { try? FileManager.default.removeItem(at: root) }
      let owner = UUID().uuidString.lowercased()
      try DurableSync.withOperations(operations) {
        let commits = RawSegmentCommitWorker()
        let writer = try LiveWavSession(output: root, owner: owner, commits: commits)
        let step: Int64 = 62_500
        for first in stride(from: 0, to: 128_000, by: 4000) {
          for lane in ["microphone", "system"] {
            try writer.append(
              lane: lane, epoch: 0, pcm: [Int16](repeating: 100, count: 4000),
              start: 1_000_000_000 + Int64(first) * step,
              end: 1_000_000_000 + Int64(first + 4000) * step, acquiredNanoseconds: 0)
          }
        }
        try writer.closeLane("microphone")
        try writer.closeLane("system")
        try writer.finish()
        commits.drain(lane: "system")
        XCTAssertGreaterThan(writer.snapshot().checkpoints, 1)
        XCTAssertTrue(writer.snapshot().producerClosed)
      }
      // 最初の書出し（データ・ディレクトリ）、各確定（データ・受領・ディレクトリ）、ポインタの置換、終了。
      let checkpoints = 2
      XCTAssertGreaterThanOrEqual(calls.full, 2 + 3 * checkpoints)
      if failing {
        XCTAssertEqual(calls.plain, calls.full, "every failed full sync returns to fsync")
        XCTAssertEqual(DurableSync.snapshot.full, 0)
      } else {
        XCTAssertEqual(calls.plain, 0)
        XCTAssertEqual(DurableSync.snapshot.fellBack, 0)
      }
    }
  }

  /// 旧形式の raw 確定記録（CAF・受領・ポインタ）も、既定の同期は F_FULLFSYNC。
  func testRawSegmentCommitsUseTheFullSyncByDefault() throws {
    DurableSync.resetForTesting()
    let calls = Calls()
    let operations = DurableSync.Operations(
      full: { descriptor in
        calls.countFull()
        return fcntl(descriptor, F_FULLFSYNC)
      },
      plain: { descriptor in
        calls.countPlain()
        return fsync(descriptor)
      })
    let root = try canonicalTemporaryDirectory()
    defer { try? FileManager.default.removeItem(at: root) }
    let format = try XCTUnwrap(
      AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 16_000, channels: 1, interleaved: false))
    let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 8000))
    buffer.frameLength = 8000
    for index in 0..<8000 { buffer.floatChannelData![0][index] = 0.25 }
    try DurableSync.withOperations(operations) {
      let raw = try RawRecordingSegments(
        output: root, owner: UUID().uuidString.lowercased(), lane: "microphone")
      try raw.enqueue(
        buffer, observation: .timestamp(1_000_000_000), sourceFrame: 0, sourceEpoch: 1)
      try raw.finish()
      XCTAssertEqual(raw.snapshot().sealedSegments, 1)
    }
    // 音声ファイル・受領・ディレクトリ・ポインタ（初期化・確定・終了）。
    XCTAssertGreaterThanOrEqual(calls.full, 6)
    XCTAssertEqual(calls.plain, 0)
  }
}
