import AVFoundation
import CryptoKit
import Darwin
import Foundation
import MONCaptureCore
import XCTest

@testable import MONMacOSCapture

private final class WavClockReading: @unchecked Sendable {
  private let lock = NSLock()
  private var time: Int64 = 1_000_000_000
  func advance() { lock.withLock { time = 3_000_000_000 } }
  func read() -> CaptureClockReading {
    lock.withLock {
      CaptureClockReading(
        hostBeforeNs: time, continuousNs: time, utcMs: 1_800_000_000_000,
        hostAfterNs: time)
    }
  }
}

final class LiveWavSessionTests: XCTestCase {
  private func directory() throws -> URL {
    let root = FileManager.default.temporaryDirectory
      .appendingPathComponent(UUID().uuidString.lowercased())
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
    let path = try XCTUnwrap(realpath(root.path, nil))
    defer { free(path) }
    return URL(fileURLWithPath: String(cString: path), isDirectory: true)
  }
  private func append(
    _ writer: LiveWavSession, lane: String, value: Int16, frames: Int, start: Int64
  ) throws {
    for first in stride(from: 0, to: frames, by: 4000) {
      let count = min(4000, frames - first)
      try writer.append(
        lane: lane, epoch: 0, pcm: [Int16](repeating: value, count: count),
        start: start + Int64(first) * 1_000_000_000 / 16000,
        end: start + Int64(first + count) * 1_000_000_000 / 16000, acquiredNanoseconds: 0)
    }
  }

  private func verifiedLastCheckpoint(_ root: URL, writer: LiveWavSession, frames: Int) throws
    -> [String: Any]
  {
    let saved = writer.snapshot()
    XCTAssertEqual(saved.frames, UInt64(frames))
    XCTAssertTrue(saved.producerClosed)
    let wav = try Data(contentsOf: root.appendingPathComponent("recording.wav"))
    XCTAssertEqual(wav.count, 80 + frames * 2)
    XCTAssertEqual(wav.prefix(80), try VoicePCM.wavHeader(frames: Int64(frames)))
    var previous: String?
    var end = 0
    var last: [String: Any] = [:]
    XCTAssertGreaterThan(saved.checkpoints, 0)
    for sequence in 0..<saved.checkpoints {
      let file = root.appendingPathComponent(String(format: "wav-%08u.json", sequence + 1))
      let receipt = try Data(contentsOf: file)
      last = try XCTUnwrap(JSONSerialization.jsonObject(with: receipt) as? [String: Any])
      let start = try XCTUnwrap(last["frameStart"] as? Int)
      let count = try XCTUnwrap(last["frames"] as? Int)
      XCTAssertEqual(start, end)
      XCTAssertEqual(last["previousEntrySHA256"] as? String, previous)
      end += count
      XCTAssertEqual(
        last["pcmSHA256"] as? String,
        SHA256.hash(data: wav[(80 + start * 2)..<(80 + end * 2)])
          .map { String(format: "%02x", $0) }.joined())
      previous = SHA256.hash(data: receipt).map { String(format: "%02x", $0) }.joined()
    }
    XCTAssertEqual(end, frames)
    XCTAssertEqual(saved.lastEntrySHA256, previous)
    return last
  }

  /// 録音中の強制終了の後も、公開済みの確定記録が示す範囲は読める。子プロセスは2つ目の区間の
  /// 書き込みを途中で失敗させ、確定していない末尾を WAV に残してから、SIGKILL で止められる。
  func testSIGKILLKeepsThePublishedPrefixWithoutClaimingTheTailOrClosure() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let child = Process()
    child.executableURL = URL(fileURLWithPath: "/usr/bin/xcrun")
    child.arguments = [
      "xctest", "-XCTest", "MONMacOSCaptureTests.LiveWavSessionTests/testKilledRecordingChild",
      Bundle(for: LiveWavSessionTests.self).bundleURL.path,
    ]
    child.environment = ProcessInfo.processInfo.environment.merging([
      "MON_KILLED_WAV_CHILD": root.path
    ]) { _, child in child }
    let output = Pipe()
    child.standardOutput = output
    child.standardError = FileHandle.nullDevice
    try child.run()
    defer {
      if child.isRunning { _ = kill(child.processIdentifier, SIGKILL) }
      child.waitUntilExit()
    }
    // 子は保存を終えてから合図を出す。合図の前に終了した場合は、出力の終わりで抜ける。
    try output.fileHandleForWriting.close()
    var received = Data()
    while received.range(of: Data("published\n".utf8)) == nil {
      let chunk = output.fileHandleForReading.availableData
      guard !chunk.isEmpty else { return XCTFail("子プロセスが確定記録の公開まで進まなかった") }
      received.append(chunk)
    }
    XCTAssertEqual(kill(child.processIdentifier, SIGKILL), 0)
    child.waitUntilExit()
    XCTAssertEqual(child.terminationReason, .uncaughtSignal)
    XCTAssertEqual(child.terminationStatus, SIGKILL)

    let tip = try Data(contentsOf: root.appendingPathComponent("single-wav.json"))
    let status = try JSONDecoder().decode(SingleWavStatus.self, from: tip)
    XCTAssertEqual(status.checkpoints, 1)
    XCTAssertEqual(status.frames, UInt64(CaptureCore.checkpointFrames))
    XCTAssertFalse(status.producerClosed)

    // 末尾は半分まで書けているが、確定記録にも WAV のヘッダーにも含まれない。
    let wav = try Data(contentsOf: root.appendingPathComponent("recording.wav"))
    XCTAssertEqual(wav.count, 80 + CaptureCore.checkpointFrames * 3)
    XCTAssertEqual(wav.prefix(80), try VoicePCM.wavHeader(frames: 0))
    XCTAssertFalse(
      FileManager.default.fileExists(atPath: root.appendingPathComponent("wav-00000002.json").path))

    // 記録の連なりは製品と同じ Rust の検査で読み直し、公開中の記録と一致させる。
    var prefix = mon_wav_prefix_empty()
    var expectedTip = Data()
    for sequence in 1...max(status.checkpoints, 1) {
      let entry = try Data(
        contentsOf: root.appendingPathComponent(String(format: "wav-%08u.json", sequence)))
      var next = prefix
      var bytes = [UInt8](repeating: 0, count: 4096)
      let count = entry.withUnsafeBytes { input in
        mon_wav_prepare_commit(
          &prefix, input.bindMemory(to: UInt8.self).baseAddress, entry.count, &next, &bytes,
          bytes.count)
      }
      guard count > 0 else { return XCTFail("確定記録 \(sequence) を Rust の検査が受け付けない") }
      let start = 80 + Int(prefix.frames) * 2
      let end = 80 + Int(next.frames) * 2
      guard end <= wav.count else { return XCTFail("確定記録 \(sequence) の範囲が WAV にない") }
      let receipt = try XCTUnwrap(JSONSerialization.jsonObject(with: entry) as? [String: Any])
      XCTAssertEqual(
        receipt["pcmSHA256"] as? String,
        SHA256.hash(data: wav[start..<end]).map { String(format: "%02x", $0) }.joined())
      prefix = next
      expectedTip = Data(bytes.prefix(count))
    }
    XCTAssertEqual(tip, expectedTip)
  }

  func testKilledRecordingChild() throws {
    guard let path = ProcessInfo.processInfo.environment["MON_KILLED_WAV_CHILD"] else {
      throw XCTSkip("強制終了の試験の子プロセスだけが実行する")
    }
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(
      output: URL(fileURLWithPath: path, isDirectory: true),
      owner: UUID().uuidString.lowercased(), commits: commits)
    let frames = CaptureCore.checkpointFrames
    func record(start: Int64) throws {
      for lane in ["microphone", "system"] {
        try append(writer, lane: lane, value: 3000, frames: frames, start: start)
      }
      commits.drain(lane: "system")
    }
    try record(start: 1_000_000_000)
    // 2つ目の区間は、PCM の半分でファイルサイズの上限に達する。
    var limit = rlimit()
    XCTAssertEqual(getrlimit(RLIMIT_FSIZE, &limit), 0)
    limit.rlim_cur = rlim_t(80 + frames * 3)
    signal(SIGXFSZ, SIG_IGN)
    XCTAssertEqual(setrlimit(RLIMIT_FSIZE, &limit), 0)
    try record(start: 5_000_000_000)
    try FileHandle.standardOutput.write(contentsOf: Data("published\n".utf8))
    while true { pause() }
  }

  func testMixerCapacityKeepsTheOtherLaneAndBothInputsResume() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker())
    for lane in ["microphone", "system"] {
      try append(writer, lane: lane, value: 3000, frames: 64_000, start: 1_000_000_000)
    }
    let base: Int64 = 5_000_000_000
    for index in 0..<4200 {
      try append(
        writer, lane: "system", value: 6000, frames: 1, start: base + Int64(index) * 62_500)
    }
    let resumed = base + 4200 * 62_500
    for lane in ["microphone", "system"] {
      try append(writer, lane: lane, value: 3000, frames: 160, start: resumed)
      try writer.closeLane(lane)
    }
    try writer.finish()
    let last = try verifiedLastCheckpoint(root, writer: writer, frames: 64_000 + 4200 + 160)
    XCTAssertEqual(last["coverageFrames"] as? [Int], [160, try XCTUnwrap(last["frames"] as? Int)])
    XCTAssertEqual(last["missingRanges"] as? [[Int]], [])
  }

  func testQuietIsRecordedOnlyForQuietSystemObservations() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker())
    XCTAssertNil(writer.waveformSnapshot())
    let start: Int64 = 1_000_000_000
    let second: Int64 = 1_000_000_000
    try writer.observeUnreceived(lane: "system", through: start + second, quiet: false)
    try writer.observeUnreceived(lane: "system", through: start + 2 * second, quiet: true)
    try writer.observeUnreceived(lane: "system", through: start + 3 * second)
    try append(writer, lane: "microphone", value: 3200, frames: 32_000, start: start)
    // マイクには無音を指定できないので、合成処理へは渡さない。
    try writer.observeUnreceived(lane: "microphone", through: start + 3 * second, quiet: true)

    let snapshot = try XCTUnwrap(writer.waveformSnapshot())
    XCTAssertTrue(snapshot.available)
    XCTAssertEqual(snapshot.origin_ns, start)
    XCTAssertEqual(snapshot.first_bin, 0)
    XCTAssertEqual(
      snapshot.systemBins,
      [-2, -2, -2, -2, -1, -1, -1, -1, -2, -2, -2, -2])
    XCTAssertEqual(
      snapshot.microphoneBins,
      [98, 98, 98, 98, 98, 98, 98, 98, -2, -2, -2, -2])
    XCTAssertTrue(snapshot.has_quiet)
    XCTAssertEqual(snapshot.quiet_through_ns, start + 2 * second)
    try writer.closeLane("microphone")
    try writer.closeLane("system")
    try writer.finish()
  }

  private let millisecond: Int64 = 1_000_000

  private func pc(
    _ writer: LiveWavSession, start: Int64, frames: Int = 4000, continuesQuiet: Bool = true
  ) throws {
    try writer.append(
      lane: "system", epoch: 0, pcm: [Int16](repeating: 3200, count: frames), start: start,
      end: start + Int64(frames) * 62_500, acquiredNanoseconds: 0, continuesQuiet: continuesQuiet)
  }

  /// 無音で F まで進めた後、`gap` 後に始まる PC 音声を渡し、確定した区間を返す。
  private func resumption(phase: Int64, gap: Int64, continuesQuiet: Bool) throws
    -> MonWaveformSnapshot
  {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker())
    let base: Int64 = 1_000_000_000
    let frontier = base + 1000 * millisecond + phase * millisecond
    try append(writer, lane: "microphone", value: 3200, frames: 48_000, start: base)
    try writer.observeUnreceived(lane: "system", through: frontier, quiet: true)
    try pc(writer, start: frontier + gap * millisecond, continuesQuiet: continuesQuiet)
    try writer.observeUnreceived(lane: "system", through: base + 3000 * millisecond)
    return try XCTUnwrap(writer.waveformSnapshot())
  }

  func testResumedPCMKeepsTheQuietRangeUpToItsStart() throws {
    for gap: Int64 in [300, 350] {
      for phase: Int64 in [0, 1, 100, 150, 200, 249] {
        let frontier = 1000 + phase
        let start = frontier + gap
        for continuesQuiet in [true, false] {
          let bins = try resumption(phase: phase, gap: gap, continuesQuiet: continuesQuiet)
            .systemBins
          XCTAssertEqual(bins.count, 12)
          for (index, value) in bins.enumerated() {
            let from = Int64(index) * 250
            let label = "gap=\(gap) phase=\(phase) quiet=\(continuesQuiet) bin=\(index) \(bins)"
            if from + 250 <= start {
              // 区間全体が [F, S) にあると、先に S まで進めない場合は空白になる。
              let unmarked = !continuesQuiet && from >= frontier
              XCTAssertEqual(value, unmarked ? -2 : -1, label)
            } else if from < start + 250 {
              XCTAssertGreaterThan(value, 0, label)
            } else {
              XCTAssertEqual(value, -2, label)
            }
          }
        }
      }
    }
  }

  func testQuietIsNotExtendedUnlessTheLastFrontierWasQuiet() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker())
    let base: Int64 = 1_000_000_000
    func at(_ value: Int64) -> Int64 { base + value * millisecond }
    try append(writer, lane: "microphone", value: 3200, frames: 64_000, start: base)
    // 無音の後に、無音でない時刻の更新がある。
    try writer.observeUnreceived(lane: "system", through: at(250), quiet: true)
    try writer.observeUnreceived(lane: "system", through: at(500))
    try pc(writer, start: at(1000))
    // PCM の後に、無音の時刻の更新がない。
    try pc(writer, start: at(2000))
    // 受け渡しを挟むと、その前の無音の更新は使わない。
    try writer.observeUnreceived(lane: "system", through: at(2500), quiet: true)
    try pc(writer, start: at(2500), continuesQuiet: false)
    try pc(writer, start: at(3250))
    try writer.observeUnreceived(lane: "system", through: at(4000))
    let bins = try XCTUnwrap(writer.waveformSnapshot()).systemBins
    XCTAssertEqual(bins.count, 16)
    XCTAssertEqual([0, 1, 9].map { bins[$0] }, [-1, -2, -1], "\(bins)")
    XCTAssertEqual(
      [2, 3, 5, 6, 7, 11, 12, 14, 15].map { bins[$0] }, Array(repeating: -2, count: 9), "\(bins)")
    XCTAssertTrue([4, 8, 10, 13].allSatisfy { bins[$0] > 0 }, "\(bins)")
  }

  func testMicrophonePCMNeverExtendsQuiet() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker())
    let base: Int64 = 1_000_000_000
    try append(writer, lane: "system", value: 3200, frames: 32_000, start: base)
    try writer.observeUnreceived(lane: "microphone", through: base + 500 * millisecond, quiet: true)
    try writer.append(
      lane: "microphone", epoch: 0, pcm: [Int16](repeating: 3200, count: 4000),
      start: base + 1000 * millisecond, end: base + 1250 * millisecond, acquiredNanoseconds: 0,
      continuesQuiet: true)
    try writer.observeUnreceived(lane: "microphone", through: base + 2000 * millisecond)
    let snapshot = try XCTUnwrap(writer.waveformSnapshot())
    XCTAssertEqual(Array(snapshot.microphoneBins.prefix(4)), [-2, -2, -2, -2])
    XCTAssertFalse(snapshot.has_quiet)
  }

  /// 再生の前後で無音を延ばしても延ばさなくても、保存する WAV と証跡は同じになる。
  /// 時刻の検査で除かれる PCM の開始までは、合成処理の位置を進めない。
  func testExtendingQuietDoesNotChangeTheSavedWav() throws {
    let base = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    func record(continuesQuiet: Bool) throws -> (wav: Data, receipts: [NSDictionary], quiet: Int64)
    {
      let root = try directory()
      defer { try? FileManager.default.removeItem(at: root) }
      let writer = try LiveWavSession(
        output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker())
      func at(_ value: Int64) -> Int64 { base + value * millisecond }
      try append(writer, lane: "microphone", value: 1200, frames: 96_000, start: base)
      try writer.observeUnreceived(lane: "system", through: at(1000), quiet: true)
      try pc(writer, start: at(1300), continuesQuiet: continuesQuiet)
      try writer.observeUnreceived(lane: "system", through: at(2500), quiet: true)
      try pc(writer, start: at(120_000), continuesQuiet: continuesQuiet)
      try pc(writer, start: at(2800), continuesQuiet: continuesQuiet)
      try writer.observeUnreceived(lane: "system", through: at(4000), quiet: true)
      try pc(writer, start: at(4350), continuesQuiet: continuesQuiet)
      let quiet = try XCTUnwrap(writer.waveformSnapshot()).quiet_through_ns - base
      try writer.closeLane("microphone")
      try writer.closeLane("system")
      try writer.finish(endNanoseconds: at(6000))
      let receipts = try (0..<writer.snapshot().checkpoints).map { sequence -> NSDictionary in
        let file = root.appendingPathComponent(String(format: "wav-%08u.json", sequence + 1))
        var value = try XCTUnwrap(
          JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
        value["ownerId"] = nil
        value["previousEntrySHA256"] = nil
        return value as NSDictionary
      }
      return (try Data(contentsOf: root.appendingPathComponent("recording.wav")), receipts, quiet)
    }
    let extended = try record(continuesQuiet: true)
    let original = try record(continuesQuiet: false)
    XCTAssertEqual(extended.quiet, 4350 * millisecond)
    XCTAssertEqual(original.quiet, 4000 * millisecond)
    XCTAssertEqual(extended.wav, original.wav)
    XCTAssertEqual(extended.wav.count, 80 + 96_000 * 2)
    XCTAssertEqual(extended.receipts, original.receipts)
  }

  /// 実経過時間の上限で保存を省略する範囲も、追加の更新の有無で変わらない。経過時間を
  /// 固定するため、録音側と同じ順序で合成処理を直接呼ぶ。
  func testExtendingQuietDoesNotChangeOmissionsAtTheElapsedBudget() throws {
    final class Sink {
      var writes: [String] = []
      var omissions: [String] = []
    }
    func record(extends: Bool) throws -> Sink {
      let mixer = try XCTUnwrap(mon_wav_mixer_new())
      defer { mon_wav_mixer_free(mixer) }
      let sink = Sink()
      let context = Unmanaged.passUnretained(sink).toOpaque()
      let base: Int64 = 1_000_000_000
      let observed = base + 40_000 * millisecond
      func at(_ value: Int64) -> Int64 { base + value * millisecond }
      var sequence: [UInt64] = [0, 0]
      func drain() {
        XCTAssertTrue(
          mon_wav_mixer_drain_recording(
            mixer, observed, 1_000_000_000, context,
            { context, pcm, count, first, _, coverage in
              let sink = Unmanaged<Sink>.fromOpaque(context!).takeUnretainedValue()
              let samples = Array(UnsafeBufferPointer(start: pcm, count: count))
              sink.writes.append("\(first) \(coverage) \(samples)")
              return true
            },
            { context, frame, start, end in
              let sink = Unmanaged<Sink>.fromOpaque(context!).takeUnretainedValue()
              sink.omissions.append("\(frame) \(start) \(end)")
              return true
            }))
      }
      func push(_ lane: UInt32, _ start: Int64) {
        let pcm = [Int16](repeating: lane == 0 ? 1200 : 3200, count: 4000)
        sequence[Int(lane)] += 1
        let result = mon_wav_mixer_push_recording(
          mixer, lane, 0, sequence[Int(lane)], pcm, pcm.count, at(start), at(start + 250), observed)
        XCTAssertEqual(result.code, MonWavAccepted)
        XCTAssertTrue(
          mon_wav_mixer_advance(mixer, lane, sequence[Int(lane)], at(start + 250)))
        drain()
      }
      func quiet(_ through: Int64) {
        XCTAssertTrue(mon_wav_mixer_advance_quiet(mixer, 1, sequence[1], at(through), true))
        drain()
      }
      func silent(_ through: Int64) {
        XCTAssertTrue(mon_wav_mixer_advance(mixer, 0, sequence[0], at(through)))
        drain()
      }
      push(0, 0)
      quiet(1000)
      silent(1000)
      // 経過時間 1秒と猶予5秒を超える空白を省略した後に、再生を再開する。
      for resumption: Int64 in [20_000, 30_000] {
        quiet(resumption)
        silent(resumption + 1000)
        if extends { quiet(resumption + 350) }
        push(1, resumption + 350)
        push(0, resumption + 1000)
      }
      XCTAssertTrue(
        mon_wav_mixer_finish_recording(
          mixer, 1_000_000_000, context,
          { context, pcm, count, first, _, coverage in
            let sink = Unmanaged<Sink>.fromOpaque(context!).takeUnretainedValue()
            let samples = Array(UnsafeBufferPointer(start: pcm, count: count))
            sink.writes.append("\(first) \(coverage) \(samples)")
            return true
          },
          { context, frame, start, end in
            let sink = Unmanaged<Sink>.fromOpaque(context!).takeUnretainedValue()
            sink.omissions.append("\(frame) \(start) \(end)")
            return true
          }))
      return sink
    }
    let extended = try record(extends: true)
    let original = try record(extends: false)
    XCTAssertFalse(original.omissions.isEmpty)
    XCTAssertEqual(extended.omissions, original.omissions)
    XCTAssertEqual(extended.writes, original.writes)
  }

  func testShortTestWavPublishesNoWaveform() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker(),
      fileName: "system.wav", onlyLane: 1)
    try append(writer, lane: "system", value: 3200, frames: 16_000, start: 1_000_000_000)
    try writer.observeUnreceived(lane: "system", through: 3_000_000_000, quiet: true)
    XCTAssertNil(writer.waveformSnapshot())
  }

  func testWaveformSnapshotDoesNotWaitForTheBlockedDSPOwner() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: commits)
    let entered = DispatchSemaphore(value: 0)
    let release = DispatchSemaphore(value: 0)
    try commits.beginControl()
    commits.submit(lane: "system", bytes: RawSegmentCommitWorker.controlReserveBytes) {
      entered.signal()
      _ = release.wait(timeout: .now() + 10)
    }
    XCTAssertEqual(entered.wait(timeout: .now() + 2), .success)
    var reservations = 0
    while commits.tryBeginSegment() { reservations += 1 }
    for lane in ["microphone", "system"] {
      try append(writer, lane: lane, value: 3000, frames: 16_000, start: 1_000_000_000)
      try writer.closeLane(lane)
    }
    let finished = DispatchSemaphore(value: 0)
    // 確定処理は保存の空きを DSP の所有キューで待つ。
    DispatchQueue.global().async {
      try? writer.finish()
      finished.signal()
    }
    XCTAssertEqual(finished.wait(timeout: .now() + 0.3), .timedOut)
    let read = DispatchSemaphore(value: 0)
    DispatchQueue.global().async {
      _ = writer.waveformSnapshot()
      read.signal()
    }
    let result = read.wait(timeout: .now() + 1)
    release.signal()
    for _ in 0..<reservations { commits.abandonSegment() }
    XCTAssertEqual(result, .success)
    XCTAssertEqual(finished.wait(timeout: .now() + 5), .success)
  }

  func testStorageReservationsPauseAndResumeWavOutput() throws {
    try verifyStorageReservationPressure(jobLimit: false)
    try verifyStorageReservationPressure(jobLimit: true)
  }

  private func verifyStorageReservationPressure(jobLimit: Bool) throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: commits)
    for lane in ["microphone", "system"] {
      try append(writer, lane: lane, value: 3000, frames: 64_000, start: 1_000_000_000)
    }
    commits.drain(lane: "system")
    var reservations = 0
    if jobLimit {
      reservations = CaptureCore.maximumStoragePendingJobs
      for _ in 0..<reservations { try commits.beginControl() }
    } else {
      while commits.tryBeginSegment() { reservations += 1 }
    }
    for lane in ["microphone", "system"] {
      try append(writer, lane: lane, value: 6000, frames: 64_000, start: 5_000_000_000)
    }
    XCTAssertEqual(writer.snapshot().frames, 64_000)
    if jobLimit {
      for _ in 0..<reservations {
        commits.submit(lane: "system", bytes: RawSegmentCommitWorker.controlReserveBytes) {}
      }
      commits.drain(lane: "system")
    } else {
      for _ in 0..<reservations { commits.abandonSegment() }
    }
    try writer.observeUnreceived(lane: "system", through: 9_000_000_000)
    for lane in ["microphone", "system"] { try writer.closeLane(lane) }
    try writer.finish()
    let last = try verifiedLastCheckpoint(root, writer: writer, frames: 128_000)
    XCTAssertEqual(last["coverageFrames"] as? [Int], [64_000, 64_000])
    XCTAssertEqual(last["missingRanges"] as? [[Int]], [])
  }

  /// 保存の空きがない間も、波形は受け取った音声で確定し続ける。保存が戻ると WAV は欠けない。
  func testWaveformFollowsReceivedAudioWhileStorageIsStalled() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: commits)
    let start: Int64 = 1_000_000_000
    // 片方の入力しか届いていない間でも、原点が決まった波形を写し取る。
    try append(writer, lane: "microphone", value: 3000, frames: 16_000, start: start)
    let early = try XCTUnwrap(writer.waveformSnapshot())
    XCTAssertTrue(early.available)
    XCTAssertEqual(early.origin_ns, start)
    XCTAssertEqual(early.count, 0)
    var reservations = 0
    while commits.tryBeginSegment() { reservations += 1 }
    try append(
      writer, lane: "microphone", value: 3000, frames: 48_000, start: start + 1_000_000_000)
    try append(writer, lane: "system", value: 3000, frames: 64_000, start: start)
    let stalled = try XCTUnwrap(writer.waveformSnapshot())
    XCTAssertEqual(stalled.first_bin, 0)
    XCTAssertEqual(stalled.microphoneBins, [Int16](repeating: 92, count: 16))
    XCTAssertEqual(stalled.systemBins, [Int16](repeating: 92, count: 16))
    for _ in 0..<reservations { commits.abandonSegment() }
    try writer.observeUnreceived(lane: "system", through: start + 4_000_000_000)
    for lane in ["microphone", "system"] { try writer.closeLane(lane) }
    try writer.finish()
    let last = try verifiedLastCheckpoint(root, writer: writer, frames: 64_000)
    XCTAssertEqual(last["coverageFrames"] as? [Int], [64_000, 64_000])
    // 確定済みの区間は、保存が戻っても変わらない。
    let resumed = try XCTUnwrap(writer.waveformSnapshot()).microphoneBins
    XCTAssertEqual(Array(resumed.prefix(16)), stalled.microphoneBins)
  }

  func testStorageTimeBoundLeavesAnExactGapAndResumes() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let owner = UUID().uuidString.lowercased()
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(output: root, owner: owner, commits: commits)
    let input = try RawRecordingSegments(
      owner: owner, lane: "microphone", commits: commits, wavSession: writer)
    let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 1))
    let pcm = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 480))
    pcm.frameLength = 480
    pcm.floatChannelData?[0].initialize(repeating: 0.125, count: 480)
    let start: Int64 = 1_000_000_000
    try input.enqueue(pcm, observation: .timestamp(start), sourceFrame: 0)
    try input.drainNormalization()
    let remaining =
      CaptureCore.maximumStoragePendingNanoseconds
      - commits.pending(lane: "microphone").nanoseconds
    XCTAssertTrue(commits.reserveAcquired(lane: "microphone", nanoseconds: remaining))
    try input.enqueue(pcm, observation: .timestamp(start + 10_000_000), sourceFrame: 480)
    commits.releaseAcquired(lane: "microphone", nanoseconds: remaining)
    try input.enqueue(pcm, observation: .timestamp(start + 20_000_000), sourceFrame: 960)
    try input.finish()
    try writer.closeLane("system")
    try writer.finish()
    let last = try verifiedLastCheckpoint(root, writer: writer, frames: 480)
    // 欠落した 10 ms は、変換器を作り直さず無音を流して埋める。無音の位置を中心とする出力は
    // 渡されないため、欠落の範囲はちょうど [160, 320] のまま。
    XCTAssertEqual(last["missingRanges"] as? [[Int]], [[160, 320]])
    XCTAssertEqual(last["coverageFrames"] as? [Int], [320, 0])
  }

  func testSingleWavPublishesVerifiedMixedPrefixAndTrailingGap() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let owner = UUID().uuidString.lowercased()
    let writer = try LiveWavSession(output: root, owner: owner, commits: RawSegmentCommitWorker())
    try append(writer, lane: "microphone", value: 3200, frames: 16000, start: 1_000_000_000)
    try append(writer, lane: "system", value: 9600, frames: 16000, start: 1_000_000_000)
    try writer.closeLane("microphone")
    try writer.closeLane("system")
    try writer.finish(endNanoseconds: 3_000_000_000)
    let saved = writer.snapshot()
    XCTAssertEqual(saved.frames, 32000)
    XCTAssertEqual(saved.checkpoints, 1)
    XCTAssertTrue(saved.producerClosed)
    let data = try Data(contentsOf: root.appendingPathComponent("recording.wav"))
    XCTAssertEqual(data.count, 80 + 32000 * 2)
    XCTAssertEqual(data.prefix(4), Data("RIFF".utf8))
    XCTAssertEqual(
      Int16(littleEndian: data[80..<82].withUnsafeBytes { $0.loadUnaligned(as: Int16.self) }), 6400)
    XCTAssertTrue(data[(80 + 16000 * 2)...].allSatisfy { $0 == 0 })
    let entryData = try Data(contentsOf: root.appendingPathComponent("wav-00000001.json"))
    let entry = try XCTUnwrap(JSONSerialization.jsonObject(with: entryData) as? [String: Any])
    XCTAssertEqual(entry["missingRanges"] as? [[Int]], [[16000, 32000]])
    XCTAssertEqual(
      saved.lastEntrySHA256,
      SHA256.hash(data: entryData).map { String(format: "%02x", $0) }.joined())
    let names = try FileManager.default.contentsOfDirectory(atPath: root.path)
    XCTAssertFalse(names.contains { $0.hasSuffix(".caf") || $0.hasSuffix(".flac") })
    XCTAssertTrue(names.contains("single-wav-owner.json"))
  }

  func testFinalMetadataFailureStillCommitsTheAcceptedShortTail() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker())
    try append(writer, lane: "microphone", value: 3200, frames: 16000, start: 1_000_000_000)
    try writer.closeLane("microphone")
    try writer.closeLane("system")
    let diagnostic = try CaptureSession.finishSharedWav(writer) {
      throw ProbeError.capture("injected final clock failure")
    }
    XCTAssertTrue(try XCTUnwrap(diagnostic).contains("injected final clock failure"))
    XCTAssertEqual(writer.snapshot().frames, 16000)
    XCTAssertTrue(writer.snapshot().producerClosed)
    let data = try Data(contentsOf: root.appendingPathComponent("recording.wav"))
    XCTAssertEqual(data.count, 80 + 32000)
    XCTAssertEqual(data.prefix(80), try VoicePCM.wavHeader(frames: 16000))
    XCTAssertTrue(
      FileManager.default.fileExists(atPath: root.appendingPathComponent("wav-00000001.json").path))
  }

  func testElapsedBudgetCommitsTheGapAtACheckpointBoundary() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let started = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker(),
      recordingStarted: started)
    let origin: Int64 = 1_000_000_000
    let microphoneEnd = origin + 4_000_000_000
    let through = origin + 368_935_000_000_000
    try append(writer, lane: "microphone", value: 3200, frames: 64_000, start: origin)
    try writer.observeUnreceived(lane: "system", through: microphoneEnd)
    try writer.observeUnreceived(lane: "microphone", through: through)
    try writer.observeUnreceived(lane: "system", through: through)
    try writer.closeLane("microphone")
    try writer.closeLane("system")
    try writer.finish()

    let saved = writer.snapshot()
    let now = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    XCTAssertTrue(saved.producerClosed)
    XCTAssertEqual(saved.hasOmissions, true)
    XCTAssertLessThanOrEqual(saved.frames * 62_500, UInt64(now - started) + 5_000_000_000)
    let entry = try Data(contentsOf: root.appendingPathComponent("wav-00000002.json"))
    let value = try XCTUnwrap(JSONSerialization.jsonObject(with: entry) as? [String: Any])
    let omission = try XCTUnwrap(value["omittedCapture"] as? [String: Any])
    XCTAssertEqual(value["frames"] as? Int, 0)
    XCTAssertEqual(omission["frame"] as? Int, 64_000)
    XCTAssertEqual(omission["startNanoseconds"] as? Int64, microphoneEnd)
    let wav = try Data(contentsOf: root.appendingPathComponent("recording.wav"))
    XCTAssertEqual(UInt64(wav.count), 80 + saved.frames * 2)
  }

  func testLateAudioKeepsVerifiedPrefixAndBothLanesContinue() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker())
    let start: Int64 = 1_000_000_000
    let edge = start + 4_000_000_000
    let frame: Int64 = 62_500
    try append(writer, lane: "microphone", value: 10_000, frames: 64_000, start: start)
    try append(writer, lane: "system", value: 10_000, frames: 64_000, start: start)
    let late = try writer.append(
      lane: "system", epoch: 0, pcm: [Int16](repeating: 30_000, count: 16),
      start: edge - 16 * frame, end: edge, acquiredNanoseconds: 0)
    XCTAssertNil(late.keptFrom)
    XCTAssertEqual(late.discarded, 16)
    let partial = try writer.append(
      lane: "system", epoch: 0, pcm: [Int16](repeating: 5000, count: 24),
      start: edge - 16 * frame, end: edge + 8 * frame, acquiredNanoseconds: 0)
    XCTAssertEqual(partial.keptFrom, edge)
    XCTAssertEqual(partial.discarded, 16)
    let future = try XCTUnwrap(PCMInputLevel.nowNanoseconds()) + 120_000_000_000
    let invalid = try writer.append(
      lane: "system", epoch: 0, pcm: [Int16](repeating: 30_000, count: 16),
      start: future, end: future + 16 * frame, acquiredNanoseconds: 0)
    XCTAssertNil(invalid.keptFrom)
    try append(writer, lane: "microphone", value: 1000, frames: 12, start: edge)
    try writer.observeUnreceived(lane: "system", through: edge + 16 * frame)
    try writer.observeUnreceived(lane: "microphone", through: edge + 16 * frame)
    try writer.closeLane("microphone")
    try writer.closeLane("system")
    try writer.finish()
    XCTAssertTrue(writer.snapshot().producerClosed)
    XCTAssertEqual(writer.snapshot().frames, 64_016)
    let wav = try Data(contentsOf: root.appendingPathComponent("recording.wav"))
    let expected =
      [Int16](repeating: 10_000, count: 64_000)
      + [Int16](repeating: 3000, count: 8) + [Int16](repeating: 1000, count: 4) + [0, 0, 0, 0]
    let sampleBytes = expected.map(\.littleEndian).withUnsafeBytes { Data($0) }
    XCTAssertEqual(wav.dropFirst(80), sampleBytes)
    let first = try Data(contentsOf: root.appendingPathComponent("wav-00000001.json"))
    let second = try Data(contentsOf: root.appendingPathComponent("wav-00000002.json"))
    let receipt = try XCTUnwrap(JSONSerialization.jsonObject(with: second) as? [String: Any])
    func hash(_ data: Data) -> String {
      SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    }
    XCTAssertEqual(receipt["pcmSHA256"] as? String, hash(Data(sampleBytes.suffix(32))))
    XCTAssertEqual(receipt["previousEntrySHA256"] as? String, hash(first))
    XCTAssertEqual(receipt["missingRanges"] as? [[Int]], [[64_012, 64_016]])
    XCTAssertEqual(writer.snapshot().lastEntrySHA256, hash(second))
  }

  func testUnprovenStopPreservesAcceptedTailWithoutPublishingClosure() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker())
    try append(writer, lane: "microphone", value: 1200, frames: 16000, start: 1_000_000_000)
    XCTAssertThrowsError(try writer.finish())
    try writer.preserveAcceptedPrefix()
    try writer.preserveAcceptedPrefix()
    XCTAssertEqual(writer.snapshot().frames, 16000)
    XCTAssertFalse(writer.snapshot().producerClosed)
    let data = try Data(contentsOf: root.appendingPathComponent("recording.wav"))
    XCTAssertEqual(data.count, 80 + 32000)
    let tip = try XCTUnwrap(
      JSONSerialization.jsonObject(
        with: Data(contentsOf: root.appendingPathComponent("single-wav.json"))) as? [String: Any])
    XCTAssertEqual(tip["producerClosed"] as? Bool, false)
  }

  func testAuxiliaryClockCapacityDoesNotRejectSharedWavPCM() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: commits)
    let owner = writer.snapshot().ownerId
    let source = try RawRecordingSegments(
      owner: owner, lane: "microphone", maximumTotalClockSegments: 1,
      commits: commits, wavSession: writer)
    let format = try XCTUnwrap(
      AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 16000, channels: 1, interleaved: false))
    let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 1600))
    buffer.frameLength = 1600
    for index in 0..<1600 { buffer.floatChannelData![0][index] = 0.25 }
    try source.enqueue(buffer, observation: .timestamp(1_000_000_000), sourceFrame: nil)
    try source.enqueue(
      buffer, observation: .timestamp(1_200_000_000), sourceFrame: nil, sourceEpoch: 1)
    try source.finish()
    try writer.closeLane("system")
    try writer.finish()
    let stats = source.applyingSavedAudio(to: TrackStats())
    XCTAssertEqual(stats.frames, 3200)
    XCTAssertNotNil(stats.auxiliaryClockFailure)
    XCTAssertNoThrow(try stats.requireWritable())
    XCTAssertEqual(writer.snapshot().frames, 4800)
    XCTAssertTrue(writer.snapshot().producerClosed)
  }

  func testTestInputUsesOnlyItsShortWavAndNoRecoveryJournal() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker(),
      fileName: "microphone.wav", onlyLane: 0)
    try append(writer, lane: "microphone", value: -1200, frames: 8000, start: 2_000_000_000)
    try writer.closeLane("microphone")
    try writer.finish()
    let names = try FileManager.default.contentsOfDirectory(atPath: root.path)
    XCTAssertEqual(names, ["microphone.wav"])
    let data = try Data(contentsOf: root.appendingPathComponent("microphone.wav"))
    XCTAssertEqual(data.count, 80 + 8000 * 2)
    XCTAssertEqual(
      Int16(littleEndian: data[80..<82].withUnsafeBytes { $0.loadUnaligned(as: Int16.self) }), -1200
    )
  }

  func testReplacingDestinationDoesNotOverwriteReplacement() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let writer = try LiveWavSession(
      output: root, owner: UUID().uuidString.lowercased(), commits: RawSegmentCommitWorker())
    let destination = root.appendingPathComponent("recording.wav")
    try FileManager.default.moveItem(
      at: destination, to: root.appendingPathComponent("original.wav"))
    let replacement = Data("retain unrelated replacement".utf8)
    try replacement.write(to: destination)
    try writer.append(
      lane: "microphone", epoch: 0, pcm: [Int16](repeating: 10, count: 1600),
      start: 1_000_000_000, end: 1_100_000_000, acquiredNanoseconds: 0)
    try writer.closeLane("microphone")
    try writer.closeLane("system")
    XCTAssertThrowsError(try writer.finish())
    XCTAssertThrowsError(try writer.preserveAcceptedPrefix())
    XCTAssertEqual(try Data(contentsOf: destination), replacement)
  }

  func testUnsupportedRequestedCaptureFormatFailsDuringParsing() {
    XCTAssertThrowsError(try Options.parse(["--output", "/tmp/unused", "--capture-format", "caf"]))
  }

  func testNormalizersWriteOneWavWithoutRawAudioOrRawTips() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let owner = UUID().uuidString.lowercased()
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(output: root, owner: owner, commits: commits)
    let mic = try RawRecordingSegments(
      owner: owner, lane: "microphone", commits: commits, wavSession: writer)
    let pc = try RawRecordingSegments(
      owner: owner, lane: "system", commits: commits, wavSession: writer)
    let format = try XCTUnwrap(
      AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 48000, channels: 1, interleaved: false))
    let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 48000))
    buffer.frameLength = 48000
    let samples = try XCTUnwrap(buffer.floatChannelData)
    for i in 0..<48000 { samples[0][i] = 0.25 }
    try mic.enqueue(buffer, observation: .timestamp(1_000_000_000), sourceFrame: 0)
    try pc.enqueue(buffer, observation: .timestamp(1_000_000_000), sourceFrame: nil)
    try mic.finish()
    try pc.finish()
    try writer.finish(endNanoseconds: 2_000_000_000)
    let micStats = mic.applyingSavedAudio(to: TrackStats())
    let pcStats = pc.applyingSavedAudio(to: TrackStats())
    XCTAssertEqual(micStats.frames, 16000)
    XCTAssertEqual(pcStats.frames, 16000)
    XCTAssertEqual(writer.snapshot().frames, 16000)
    XCTAssertTrue(writer.snapshot().producerClosed)
    let names = try FileManager.default.contentsOfDirectory(atPath: root.path)
    XCTAssertFalse(names.contains { $0.hasPrefix("raw-") || $0.hasSuffix(".caf") })
  }

  func testIdleObservationCannotOvertakeAdmittedNormalization() throws {
    let root = try directory()
    defer { try? FileManager.default.removeItem(at: root) }
    let owner = UUID().uuidString.lowercased()
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(output: root, owner: owner, commits: commits)
    let entered = DispatchSemaphore(value: 0)
    let released = DispatchSemaphore(value: 0)
    defer { released.signal() }
    let mic = try RawRecordingSegments(
      owner: owner, lane: "microphone",
      beforeAppend: {
        entered.signal()
        _ = released.wait(timeout: .now() + 5)
      }, commits: commits, wavSession: writer)
    let pc = try RawRecordingSegments(
      owner: owner, lane: "system", commits: commits, wavSession: writer)
    let format = try XCTUnwrap(
      AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 16000, channels: 1, interleaved: false))
    let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 16000))
    buffer.frameLength = 16000
    let samples = try XCTUnwrap(buffer.floatChannelData)
    for index in 0..<16000 { samples[0][index] = 0.25 }
    let start = try XCTUnwrap(PCMInputLevel.nowNanoseconds())
    try mic.enqueue(buffer, observation: .timestamp(start), sourceFrame: 0)
    XCTAssertEqual(entered.wait(timeout: .now() + 2), .success)
    mic.observeUnreceived(at: start + 2_000_000_000)
    pc.observeUnreceived(at: start + 2_000_000_000)
    try pc.drainNormalization()
    XCTAssertEqual(writer.snapshot().frames, 0)
    released.signal()
    try mic.finish()
    try pc.finish()
    try writer.finish(endNanoseconds: start + 2_000_000_000)
    XCTAssertEqual(writer.snapshot().frames, 32000)
    let data = try Data(contentsOf: root.appendingPathComponent("recording.wav"))
    let value = data[80..<82].withUnsafeBytes { $0.loadUnaligned(as: Int16.self) }
    XCTAssertEqual(Int16(littleEndian: value), 8192)
  }

  /// Root Rust tests provide the already-owned recording directory. Keep the
  /// exact inode and birth time; copying this fixture would invalidate proof.
  func testExportSingleWavFixture() throws {
    let environment = ProcessInfo.processInfo.environment
    guard let path = environment["MON_SINGLE_WAV_FIXTURE_DIR"],
      let owner = environment["MON_SINGLE_WAV_OWNER"]
    else { throw XCTSkip("requires a Rust-owned single-WAV recording directory") }
    let root = URL(fileURLWithPath: path, isDirectory: true)
    let commits = RawSegmentCommitWorker()
    let writer = try LiveWavSession(output: root, owner: owner, commits: commits)
    let readings = WavClockReading()
    let clock = try CaptureClockDomain(units: MachTimeUnits(numerator: 1, denominator: 1)) {
      readings.read()
    }
    var tracks: [TrackStats] = []
    for lane in ["microphone", "system"] {
      let source = try RawRecordingSegments(
        owner: owner, lane: lane, commits: commits, wavSession: writer)
      let format = try XCTUnwrap(
        AVAudioFormat(
          commonFormat: .pcmFormatFloat32, sampleRate: 16000, channels: 1, interleaved: false))
      let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 16000))
      buffer.frameLength = 16000
      let samples = try XCTUnwrap(buffer.floatChannelData)
      for index in 0..<16000 { samples[0][index] = lane == "microphone" ? 0.25 : 0.5 }
      try source.enqueue(buffer, observation: .timestamp(1_000_000_000), sourceFrame: nil)
      try source.finish()
      var original = TrackStats()
      original.callbackCount = 1
      var stats = source.applyingSavedAudio(to: original)
      let stopped = MicrophoneRecovery.Status(
        state: "stopped", sourceEpoch: 0, interruptions: 0, reason: nil)
      if lane == "microphone" {
        stats.microphoneRecovery = stopped
      } else {
        stats.systemRecovery = stopped
      }
      tracks.append(stats)
    }
    readings.advance()
    let micClosure = try clock.close(.microphone)
    let systemClosure = try clock.close(.system)
    var manifest = Manifest(
      schemaVersion: 5, scenario: "synthetic-single-wav", captureMode: "system",
      backend: environment["MON_SINGLE_WAV_BACKEND"] ?? "coreaudio", targetPID: nil,
      targetPIDs: [], startedAtUTC: "synthetic", requestedDurationSeconds: nil,
      osVersion: "synthetic", architecture: "arm64", state: "saved", microphone: tracks[0],
      system: tracks[1], errors: [], recordingOwnerId: owner)
    // 製品の録音と同じ終了処理。停止を閉じた時刻（3 秒）で WAV を確定する。
    let diagnostic = try CaptureSession.finishSharedWav(writer) {
      try CaptureSession.finishEnding(
        &manifest, clock: clock, geometry: writer.captureGeometry(),
        microphoneClosure: micClosure, systemClosure: systemClosure)
    }
    XCTAssertNil(diagnostic)
    XCTAssertEqual(manifest.captureEnd?.endUs, 2_000_000)
    manifest.singleWav = writer.snapshot()
    let manifestFile = try CaptureSession.createManifest(manifest, output: root)
    try manifestFile.verifyCurrent(manifest.encodedData())
    for name in [
      "recording.wav", "manifest.json", "single-wav-owner.json", "single-wav.json",
      "wav-00000001.json",
    ] {
      var metadata = stat()
      XCTAssertEqual(lstat(root.appendingPathComponent(name).path, &metadata), 0)
      XCTAssertEqual(metadata.st_mode & 0o777, 0o600, name)
    }
    XCTAssertEqual(writer.snapshot().frames, 32000)
    XCTAssertTrue(writer.snapshot().producerClosed)
  }
}
