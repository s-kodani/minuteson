import Darwin
import Foundation
import XCTest

@testable import MONMacOSCapture

private final class Lines: @unchecked Sendable {
  private let lock = NSLock()
  private var values: [String] = []
  func add(_ value: String) { lock.withLock { values.append(value) } }
  var all: [String] { lock.withLock { values } }
}

final class LevelLineWriterTests: XCTestCase {
  private let owner = "735027d4-a03e-43d3-830a-21e767dfaf88"

  private func report(revision: Int64) -> InputLevelReport {
    InputLevelReport(
      ownerId: owner, revision: revision,
      microphone: .unknown("waiting"), system: .unknown("waiting"), waveform: nil)
  }

  private func pipe() throws -> (read: Int32, write: Int32) {
    var fds: [Int32] = [0, 0]
    guard Darwin.pipe(&fds) == 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
    return (fds[0], fds[1])
  }

  /// 読み側の記述子から、いま読める分をすべて読む。
  private func drain(_ descriptor: Int32) -> Data {
    let flags = fcntl(descriptor, F_GETFL)
    _ = fcntl(descriptor, F_SETFL, flags | O_NONBLOCK)
    var result = Data()
    var block = [UInt8](repeating: 0, count: 8192)
    while true {
      let count = read(descriptor, &block, block.count)
      if count <= 0 { break }
      result.append(contentsOf: block.prefix(count))
    }
    return result
  }

  func testOneLineIsTheBodyPlusANewlineAndStaysUnderTheLimit() throws {
    let capture = try LevelLineCapture()
    capture.writer.publish(report(revision: 1))
    let line = try XCTUnwrap(capture.lines().first)
    XCTAssertEqual(line.last, 0x0A)
    XCTAssertEqual(line.filter { $0 == 0x0A }.count, 1)
    XCTAssertEqual(line.first, UInt8(ascii: "{"))
    XCTAssertLessThan(line.count, 16384)
    let body = try XCTUnwrap(
      JSONSerialization.jsonObject(with: line.dropLast()) as? [String: Any])
    XCTAssertEqual(body["schemaVersion"] as? Int, 2)
    XCTAssertEqual(body["revision"] as? Int, 1)
  }

  func testStopsAfterEPIPEAndTheRecordingKeepsRunning() throws {
    let lines = Lines()
    let (reader, writer) = try pipe()
    defer { close(writer) }
    let output = LevelLineWriter(descriptor: writer, diagnostic: { lines.add($0) })
    output.publish(report(revision: 1))
    XCTAssertFalse(output.stopped)
    close(reader)
    // SIGPIPE は無視され、プロセスは続く。失敗した後の出力はやめて、診断は 1 回だけ。
    for revision in 2...5 { output.publish(report(revision: Int64(revision))) }
    XCTAssertTrue(output.stopped)
    XCTAssertEqual(lines.all.count, 1)
    XCTAssertTrue(lines.all[0].hasPrefix("mon_capture_telemetry: "), lines.all[0])
  }

  func testOversizedLineIsNeverWrittenAndReportedOnce() throws {
    let lines = Lines()
    let sample = try report(revision: 1).line()
    // 上限は改行を含めて「未満」。ちょうど同じ長さの行は書かず、1 バイト余裕があれば書く。
    let capture = try LevelLineCapture(lineLimit: sample.count, diagnostic: { lines.add($0) })
    capture.writer.publish(report(revision: 1))
    capture.writer.publish(report(revision: 2))
    XCTAssertEqual(try capture.lines().count, 0)
    XCTAssertEqual(lines.all, ["mon_capture_levels: oversized"])
    XCTAssertThrowsError(try report(revision: 1).line(limit: sample.count))
    XCTAssertNoThrow(try report(revision: 1).line(limit: sample.count + 1))
    let roomy = try LevelLineCapture(lineLimit: sample.count + 1)
    roomy.writer.publish(report(revision: 1))
    XCTAssertEqual(try roomy.lines().count, 1)
    // 実際の上限は 16384 バイト未満。
    XCTAssertEqual(LevelLineWriter.lineLimit, 16384)
  }

  func testAFullPipeDropsStaleLinesAndTheNextLineIsTheNewest() throws {
    let (reader, writer) = try pipe()
    defer {
      close(reader)
      close(writer)
    }
    let output = LevelLineWriter(descriptor: writer)
    // 書き側が非同期になっていること。パイプを満杯にする。
    XCTAssertNotEqual(fcntl(writer, F_GETFL) & O_NONBLOCK, 0)
    var filler = [UInt8](repeating: 0x0A, count: 1)
    var filled = 0
    while write(writer, &filler, 1) == 1 { filled += 1 }
    XCTAssertGreaterThan(filled, 0)
    for revision in 1...5 { output.publish(report(revision: Int64(revision))) }
    XCTAssertFalse(output.stopped)
    // 受信側が追いつく。溜めた行はない（空行だけ）。
    let stale = drain(reader)
    XCTAssertEqual(stale.count, filled)
    XCTAssertTrue(stale.allSatisfy { $0 == 0x0A })
    output.publish(report(revision: 6))
    let rest = drain(reader)
    let text = String(decoding: rest, as: UTF8.self)
    let objects = try text.split(separator: "\n").map {
      try XCTUnwrap(JSONSerialization.jsonObject(with: Data($0.utf8)) as? [String: Any])
    }
    XCTAssertEqual(objects.map { $0["revision"] as? Int }, [6])
  }

  func testAPartiallyWrittenLineIsCompletedBeforeTheNextOne() throws {
    // ストリームソケットは行の途中までの書き込みを許す。パイプは許さない場合がある。
    var fds: [Int32] = [0, 0]
    XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds), 0)
    let (reader, writer) = (fds[0], fds[1])
    defer {
      close(reader)
      close(writer)
    }
    let output = LevelLineWriter(descriptor: writer)
    XCTAssertNotEqual(fcntl(writer, F_GETFL) & O_NONBLOCK, 0)
    var filler: UInt8 = 0x0A
    var filled = 0
    while write(writer, &filler, 1) == 1 { filled += 1 }
    // 空きを 100 バイトだけ作り、1 行（それより長い）を途中まで書かせる。
    var scratch = [UInt8](repeating: 0, count: 100)
    XCTAssertEqual(read(reader, &scratch, 100), 100)
    XCTAssertGreaterThan(try report(revision: 1).line().count, 100)
    output.publish(report(revision: 1))
    output.publish(report(revision: 2))
    XCTAssertFalse(output.stopped)
    var everything = Data()
    for revision in 3...6 {
      everything.append(drain(reader))
      output.publish(report(revision: Int64(revision)))
    }
    everything.append(drain(reader))
    // 行の途中の続きがある場合も、書いた行は壊れず、順序どおり。
    let tail = String(decoding: everything, as: UTF8.self)
    let objects = try tail.split(separator: "\n").compactMap { part -> [String: Any]? in
      guard let brace = part.firstIndex(of: "{") else { return nil }
      return try XCTUnwrap(
        JSONSerialization.jsonObject(with: Data(part[brace...].utf8)) as? [String: Any])
    }
    let revisions = objects.compactMap { $0["revision"] as? Int }
    XCTAssertEqual(revisions, revisions.sorted())
    XCTAssertEqual(revisions.last, 6)
    XCTAssertFalse(revisions.contains(2), "a line that could not start is not queued")
  }

  func testPublisherWritesIncreasingRevisionsAsOneLineEach() throws {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent(
      "mon-level-lines-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: directory) }
    let capture = try LevelLineCapture()
    let publisher = CaptureTelemetryPublisher(
      output: directory, levels: capture.writer, owner: owner, publishesStatus: false,
      snapshots: { (TrackStats(), TrackStats()) })
    publisher.start()
    Thread.sleep(forTimeInterval: 0.45)
    publisher.stop()
    let revisions = try capture.objects().compactMap { $0["revision"] as? Int }
    XCTAssertGreaterThanOrEqual(revisions.count, 3)
    XCTAssertEqual(revisions, revisions.sorted())
    XCTAssertEqual(Set(revisions).count, revisions.count)
    // 100 ms 周期。ファイルは作らない。
    XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path), [])
  }
}
