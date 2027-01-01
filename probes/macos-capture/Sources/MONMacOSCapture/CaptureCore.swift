import Darwin
import Foundation
import MONCaptureCore

/// Native wrappers never reproduce policy decisions made by the Rust core.
enum CaptureCore {
  static let maximumEntryBytes = Int(mon_capture_limit(2))
  static let maximumPendingBytes = Int(mon_capture_limit(6))
  static let maximumPendingNanoseconds = Int64(mon_capture_limit(7))
  static let maximumPendingPackets = Int(mon_capture_limit(8))
  static let acquisitionTimeoutNanoseconds = Int64(mon_capture_limit(9))
  static let retryNanoseconds = Int64(mon_capture_limit(10))
  static let maximumStoragePendingBytes = Int(mon_capture_limit(11))
  static let maximumStoragePendingNanoseconds = Int64(mon_capture_limit(12))
  static let maximumStoragePendingJobs = Int(mon_capture_limit(13))
  static let maximumSilenceNanoseconds = Int64(mon_capture_limit(14))
  static let inputStallNanoseconds = Int64(mon_capture_limit(15))
  static let mixLatencyNanoseconds = Int64(mon_capture_limit(16))
  static let playingOverrideNanoseconds = Int64(mon_capture_limit(17))
  static let pcmTimeoutNanoseconds = Int64(mon_capture_limit(18))
  static let checkpointFrames = Int(mon_capture_limit(19))
  static let maximumLevelLineBytes = Int(mon_capture_limit(20))
  static let quietRangeNanoseconds: Int64 = Int64(mon_capture_limit(21))
  static let quietMeasurementMilliseconds: Int64 = Int64(mon_capture_limit(22) / 1_000_000)
  static let waveformBinMilliseconds: Int = Int(mon_capture_limit(23))
  static let waveformBins: Int = Int(mon_capture_limit(24))

  static func validOwner(_ value: String) -> Bool {
    Array(value.utf8).withUnsafeBufferPointer { bytes in
      mon_capture_abi_version() == 1 && mon_capture_valid_owner(bytes.baseAddress, bytes.count)
    }
  }
  static func validUID(_ value: String) -> Bool {
    Array(value.utf8).withUnsafeBufferPointer { mon_capture_valid_uid($0.baseAddress, $0.count) }
  }
  static func validSelection(_ bytes: Data, owner: String) -> Bool {
    bytes.withUnsafeBytes { input in
      Array(owner.utf8).withUnsafeBufferPointer { ownerBytes in
        mon_capture_valid_selection(
          input.bindMemory(to: UInt8.self).baseAddress, input.count,
          ownerBytes.baseAddress, ownerBytes.count)
      }
    }
  }
  static func permitsPending(
    bytes: Int, nanoseconds: Int64, packets: Int,
    nextBytes: Int, nextNanoseconds: Int64
  ) -> Bool {
    guard bytes >= 0, nanoseconds >= 0, packets >= 0, packets <= Int(UInt32.max),
      nextBytes >= 0, nextNanoseconds >= 0
    else { return false }
    return mon_capture_permits_pending(
      UInt64(bytes), UInt64(nanoseconds), UInt32(packets),
      UInt64(nextBytes), UInt64(nextNanoseconds))
  }
  static func permitsCommit(
    segments: Int, metadata: Int, maps: Int,
    nextBytes: Int, nextMaps: Int
  ) -> Bool {
    guard segments >= 0, segments <= Int(UInt32.max), metadata >= 0, maps >= 0,
      nextBytes >= 0, nextMaps >= 0
    else { return false }
    return mon_capture_permits_commit(
      UInt32(segments), UInt64(metadata), UInt64(maps),
      UInt64(nextBytes), UInt64(nextMaps))
  }
  static func permitsStoragePending(
    bytes: Int, nanoseconds: Int64, jobs: Int,
    nextBytes: Int, nextNanoseconds: Int64
  ) -> Bool {
    guard bytes >= 0, nanoseconds >= 0, jobs >= 0, jobs <= Int(UInt32.max),
      nextBytes >= 0, nextNanoseconds >= 0
    else { return false }
    return mon_capture_permits_storage_pending(
      UInt64(bytes), UInt64(nanoseconds), UInt32(jobs),
      UInt64(nextBytes), UInt64(nextNanoseconds))
  }
  static func catalogOrder<T: Encodable>(_ rows: [T]) throws -> [Int] {
    let data = try JSONEncoder().encode(rows)
    var indices = [UInt32](repeating: 0, count: 128)
    let count = data.withUnsafeBytes { input in
      indices.withUnsafeMutableBufferPointer { output in
        mon_capture_catalog_order(
          input.bindMemory(to: UInt8.self).baseAddress, input.count,
          output.baseAddress, output.count)
      }
    }
    guard count >= 0 else {
      throw ProbeError.capture("capture catalog exceeds capacity or has invalid identities")
    }
    return indices.prefix(count).map(Int.init)
  }
  static func validateM4A(_ handle: FileHandle) throws {
    let length = try handle.seekToEnd()
    let valid = mon_media_validate_m4a(length, Unmanaged.passUnretained(handle).toOpaque()) {
      context, offset, output, count in
      guard let context, let output else { return -1 }
      let handle = Unmanaged<FileHandle>.fromOpaque(context).takeUnretainedValue()
      do {
        try handle.seek(toOffset: offset)
        guard let data = try handle.read(upToCount: count), data.count == count else { return -1 }
        data.copyBytes(to: output, count: count)
        return count
      } catch { return -1 }
    }
    guard valid else { throw ProbeError.usage("invalid M4A audio/chapter track structure") }
  }
}

struct CaptureLifecycle {
  private var value = MonCaptureLifecycle(epoch: 0, interruptions: 0, phase: 0, interrupted: 0)
  var epoch: UInt64 { value.epoch }
  var interruptions: UInt64 { value.interruptions }
  var stopped: Bool { value.phase == 4 }
  var state: String {
    switch value.phase {
    case 0: "reconnecting"
    case 1: "connected"
    case 2: "disconnected"
    case 3: "unavailable"
    default: "stopped"
    }
  }
  mutating func begin() -> Bool { mon_capture_lifecycle(&value, 1) == 1 }
  mutating func connect() -> Bool { mon_capture_lifecycle(&value, 2) == 1 }
  mutating func interrupt(unavailable: Bool) -> Bool? {
    let result = mon_capture_lifecycle(&value, unavailable ? 4 : 3)
    return result < 0 ? nil : result == 1
  }
  mutating func stop() { _ = mon_capture_lifecycle(&value, 5) }
}
