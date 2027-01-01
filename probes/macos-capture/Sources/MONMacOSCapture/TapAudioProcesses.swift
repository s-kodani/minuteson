import CoreAudio
import Foundation

enum TapAudioProcesses {
  static let maximumObjects = 4096
  static func list() throws -> [(pid: pid_t, objectID: AudioObjectID)] {
    var address = AudioObjectPropertyAddress(
      mSelector: kAudioHardwarePropertyProcessObjectList,
      mScope: kAudioObjectPropertyScopeGlobal,
      mElement: kAudioObjectPropertyElementMain)
    var size: UInt32 = 0
    try check(
      AudioObjectGetPropertyDataSize(
        AudioObjectID(kAudioObjectSystemObject), &address, 0, nil, &size),
      "get audio process list size")
    guard size % UInt32(MemoryLayout<AudioObjectID>.stride) == 0,
      size <= maximumObjects * MemoryLayout<AudioObjectID>.stride
    else {
      throw ProbeError.capture("audio process list has an invalid byte length")
    }
    let count = Int(size) / MemoryLayout<AudioObjectID>.stride
    guard count > 0 else { return [] }
    var ids = [AudioObjectID](repeating: 0, count: count)
    try ids.withUnsafeMutableBufferPointer { buffer in
      try check(
        AudioObjectGetPropertyData(
          AudioObjectID(kAudioObjectSystemObject), &address, 0, nil, &size,
          buffer.baseAddress!), "get audio process list")
    }
    guard size <= count * MemoryLayout<AudioObjectID>.stride,
      size % UInt32(MemoryLayout<AudioObjectID>.stride) == 0
    else {
      throw ProbeError.capture("audio process list changed beyond its allocated capacity")
    }
    ids = Array(ids.prefix(Int(size) / MemoryLayout<AudioObjectID>.stride))
    guard !ids.contains(AudioObjectID(kAudioObjectUnknown)), Set(ids).count == ids.count else {
      throw ProbeError.capture("audio process list has invalid or duplicate objects")
    }
    var result: [(pid: pid_t, objectID: AudioObjectID)] = []
    for id in ids {
      var pidAddress = AudioObjectPropertyAddress(
        mSelector: kAudioProcessPropertyPID,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain)
      var pid: pid_t = 0
      var pidSize = UInt32(MemoryLayout<pid_t>.stride)
      if AudioObjectGetPropertyData(id, &pidAddress, 0, nil, &pidSize, &pid) == noErr,
        pidSize == MemoryLayout<pid_t>.stride, pid > 0
      {
        result.append((pid, id))
      }
    }
    return result.sorted { $0.pid < $1.pid }
  }
}

private func check(_ status: OSStatus, _ operation: String) throws {
  guard status == noErr else {
    throw ProbeError.capture("\(operation) failed with Core Audio status \(status)")
  }
}
