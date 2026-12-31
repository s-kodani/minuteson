import AVFoundation
import Darwin
import Foundation
import XCTest

@testable import MONMacOSCapture

/// 製品の保存の経路（入力ごとの正規化と共通 WAV）。録音側の再取得のテストが使う。
struct SharedWavInput {
  let directory: URL
  let owner = "735027d4-a03e-43d3-830a-21e767dfaf88"
  let lane: String
  let commits = RawSegmentCommitWorker()
  let writer: LiveWavSession
  let raw: RawRecordingSegments

  /// `testWindow` は5秒テストと同じ入力別の WAV、それ以外は録音と同じ共通 WAV。
  init(
    _ directory: URL, lane: String, testWindow: Bool = false,
    beforeAppend: @escaping @Sendable () -> Void = {}
  ) throws {
    let path = try XCTUnwrap(realpath(directory.path, nil))
    defer { free(path) }
    let canonical = URL(fileURLWithPath: String(cString: path), isDirectory: true)
    self.directory = canonical
    self.lane = lane
    writer = try LiveWavSession(
      output: canonical, owner: owner, commits: commits,
      fileName: testWindow ? "\(lane).wav" : "recording.wav",
      onlyLane: testWindow ? (lane == "microphone" ? 0 : 1) : nil)
    raw = try RawRecordingSegments(
      output: canonical, owner: owner, lane: lane, beforeAppend: beforeAppend,
      allowsClockRebasing: !testWindow,
      commits: commits, wavSession: writer)
  }

  /// 録音側を止めた後に呼ぶ。WAV を確定し、保存した標本を返す。
  func savedSamples() throws -> [Int16] {
    var name = "\(lane).wav"
    if writer.recoversCapacity {
      try writer.closeLane(lane == "microphone" ? "system" : "microphone")
      name = "recording.wav"
    }
    try writer.finish()
    let url = directory.appendingPathComponent(name)
    let length = try AVAudioFile(forReading: url).length
    // AVAudioFile の1回の読み取りは途中で終わることがあるため、80 バイトのヘッダーの後を読む。
    let data = try Data(contentsOf: url).dropFirst(80).prefix(Int(length) * 2)
    XCTAssertEqual(data.count, Int(length) * 2)
    return data.withUnsafeBytes { bytes in
      bytes.bindMemory(to: Int16.self).map { Int16(littleEndian: $0) }
    }
  }
}
