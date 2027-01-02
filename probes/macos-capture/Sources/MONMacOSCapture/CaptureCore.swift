import Darwin
import Foundation
import MONCaptureCore

/// Native wrappers never reproduce policy decisions made by the Rust core.
enum CaptureCore {
  static let maximumEntryBytes = Int(mon_capture_limit(MonLimitMaxEntryBytes))
  static let maximumPendingBytes = Int(mon_capture_limit(MonLimitMaxPendingBytes))
  static let maximumPendingNanoseconds = Int64(mon_capture_limit(MonLimitMaxPendingNanoseconds))
  static let maximumPendingPackets = Int(mon_capture_limit(MonLimitMaxPendingPackets))
  static let acquisitionTimeoutNanoseconds = Int64(
    mon_capture_limit(MonLimitAcquisitionTimeoutNanoseconds))
  static let retryNanoseconds = Int64(mon_capture_limit(MonLimitRetryNanoseconds))
  static let maximumStoragePendingBytes = Int(mon_capture_limit(MonLimitMaxStoragePendingBytes))
  static let maximumStoragePendingNanoseconds = Int64(
    mon_capture_limit(MonLimitMaxStoragePendingNanoseconds))
  static let maximumStoragePendingJobs = Int(mon_capture_limit(MonLimitMaxStoragePendingJobs))
  static let maximumSilenceNanoseconds = Int64(mon_capture_limit(MonLimitMaxSilenceNanoseconds))
  static let inputStallNanoseconds = Int64(mon_capture_limit(MonLimitInputStallNanoseconds))
  static let mixLatencyNanoseconds = Int64(mon_capture_limit(MonLimitMixLatencyNanoseconds))
  static let playingOverrideNanoseconds = Int64(
    mon_capture_limit(MonLimitPlayingOverrideNanoseconds))
  static let pcmTimeoutNanoseconds = Int64(mon_capture_limit(MonLimitPcmTimeoutNanoseconds))
  static let checkpointFrames = Int(mon_capture_limit(MonLimitCheckpointFrames))
  static let maximumLevelLineBytes = Int(mon_capture_limit(MonLimitMaxLevelLineBytes))
  static let quietRangeNanoseconds: Int64 = Int64(mon_capture_limit(MonLimitQuietRangeNanoseconds))
  static let quietMeasurementMilliseconds: Int64 = Int64(
    mon_capture_limit(MonLimitQuietMeasurementNanoseconds) / 1_000_000)
  static let waveformBinMilliseconds: Int = Int(mon_capture_limit(MonLimitWaveformBinMilliseconds))
  static let waveformBins: Int = Int(mon_capture_limit(MonLimitWaveformBins))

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
