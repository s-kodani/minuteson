import AVFoundation
import CoreMedia
import CryptoKit
import Darwin
import Foundation
import MONCaptureCore

struct RawSegmentStatus: Encodable {
  let schemaVersion = 2
  let ownerId: String
  let lane: String
  let sealedSegments: Int
  let sealedFrames: Int64
  let lastEntrySHA256: String?
  let producerClosed: Bool
  let failure: String?
}

/// 750 ms 以上受け付けていない入力について、録音側が確かめた状況。
/// 変換器は、切断や形式の変更でない限り作り直さない。
enum UnreceivedEvidence: Equatable, Sendable {
  /// 切断・準備中・取得し直しの直後。音声は来ない。時刻だけを進め、区間は空白のまま。
  case absent
  /// 同じ取得が区間の前から接続中で、OS も再生を示していない（または情報がない）。無音として進める。
  case silent
  /// 接続中で、OS は再生中と示している。受付の遅れとして待つ。長く続けば無音とみなす。
  case playing
  /// 接続中のマイク。受付の途絶は配達の異常で、再取得（切断扱い）まで待つ。
  case delivering
}

/// 無音で位置を進めた記録。実機で配達が続くかを後から判定するための数。
struct SilenceFillDiagnostics: Encodable, Equatable {
  /// 観測の無音で変換器へ流した回数・フレーム数（入力レート）。
  var silenceFills = 0
  var silenceFilledFrames: Int64 = 0
  /// 受付がない区間の穴を無音で埋めた回数・フレーム数。
  var gapFills = 0
  var gapFilledFrames: Int64 = 0
  /// 再生中と示されていたが、受付が途絶え続けたため無音とみなして進めた回数。
  var playingOverrides = 0
  /// 無音で進めた区間に遅れて届いた PCM のうち、重なるため捨てた件数・フレーム数（入力レート）。
  var lateOverlapPackets = 0
  var lateOverlapFrames: Int64 = 0
}

/// Immutable, independently readable raw CAFs plus an fsynced prefix pointer.
/// Audio callbacks only enqueue bounded copies. A segment is advertised after
/// its PCM, measured clock boundary and hash have all been durably stored.
/// This is raw recovery evidence, NOT a successful acquisition closure or the
/// final FLAC manifest. Never infer a missing tail or insert silence from it.
final class RawRecordingSegments: @unchecked Sendable {
  // Tests may inject storage faults; native defaults always write and sync (F_FULLFSYNC).
  // No command-line or application setting can disable durability.
  struct StorageIO: Sendable {
    var write: @Sendable (Data, Int32) throws -> Void = {
      try RawRecordingSegments.write($0, to: $1)
    }
    var synchronize: @Sendable (Int32) throws -> Void = {
      try DurableSync.sync($0)
    }
  }
  static let maximumSegments = CaptureCore.maximumSegments
  // Bound both affine maps and nanosecond witnesses within the 65KiB entry.
  static let maximumClockSegments = 128
  static let maximumPendingBytes = CaptureCore.maximumPendingBytes
  static let maximumPendingNanoseconds = CaptureCore.maximumPendingNanoseconds
  private struct Payload: @unchecked Sendable {
    let buffer: AVAudioPCMBuffer
    let observation: CaptureClockObservation
    let sourceFrame: Int64?
    let sourceEpoch: UInt64
    let bytes: Int
    let durationNanoseconds: Int64
    let sequence: UInt64
    let continuesQuiet: Bool
  }
  private struct Entry: Encodable {
    let schemaVersion = 3
    let sampleEncoding = "pcm16"
    let ownerId: String
    let lane: String
    let sequence: Int
    let audioName: String
    let sourceFrameStart: Int64
    let frames: Int64
    let sampleRate: Int64
    let channels: Int
    let captureOriginNanoseconds: Int64
    let clockSegments: [CapturedClockSegment]
    let clockNanoseconds: [CapturedClockEndpoints]
    let audioBytes: Int64
    let audioSHA256: String
    let previousEntrySHA256: String?
  }
  private final class Active {
    let origin: Int64
    var pcm: Data
    var frames: Int64 = 0
    var acquiredNanoseconds: Int64 = 0
    var timing: CaptureTrackTiming
    init(origin: Int64, timing: CaptureTrackTiming) throws {
      self.origin = origin
      self.timing = timing
      pcm = try VoicePCM.header(frames: 0)
      pcm.reserveCapacity(128_068)
    }
  }
  private struct SegmentJob: @unchecked Sendable {
    let sequence: Int
    let frameStart: Int64
    let frames: Int64
    let pcm: Data
    let acquiredNanoseconds: Int64
    let priorHash: String?
    let audioSHA256: String
    let entry: Data
    let nextPrefix: CaptureRawPrefix
    let tip: Data
  }
  private struct SourceCredit {
    // A native packet remains charged until the durable segment containing
    // its last normalized frame commits. This includes the converter's halo
    // and avoids rounding an upsampled packet into an early budget release.
    let frameEnd: Int64
    /// 変換器が出力した範囲の終わりがここへ届いたとき、この入力の最後の出力まで渡し終えている。
    /// 無音の出力は渡されず出力の通し番号が保存フレーム数とずれるため、WAV ではこちらで解放する。
    let captureEnd: Int64
    let nanoseconds: Int64
  }
  /// 出力の 1 フレーム（16 kHz の 62.5 µs）と丸めの余裕。最後の出力の終わりは入力の終わり以上だが、
  /// 整数の補間で数 ns 手前になりうる。
  private static let creditSlackNanoseconds: Int64 = 63_500
  /// 再生中と示されているのに受付が途絶え続けた場合に、無音とみなすまでの時間。

  private let owner: String
  private let lane: String
  private let directory: Int32
  private let pointer: InputEventJournalFile?
  private let wavSession: LiveWavSession?
  private let beforeAppend: @Sendable () -> Void
  private let storageIO: StorageIO
  private let maximumTotalClockSegments: Int
  private let commits: RawSegmentCommitWorker
  private let queue = CaptureQueue.make(
    label: "app.mon.capture.raw-segments", qos: CaptureQueue.conversion)
  private let lock = NSLock()
  private let finishLock = NSLock()
  private var pendingBytes = 0
  private var pendingNanoseconds: Int64 = 0
  private var pendingPackets = 0
  private var accepting = true
  // Admission failure retires new callbacks but does not invalidate PCM that
  // was already accepted. Storage/normalization poison remains separate.
  private var admissionFailure: String?
  private var failure: String?
  // A later normalization error cannot revoke already-prevalidated jobs.
  // Only an actual durable-commit failure poisons that ordered job stream.
  private var commitPoison = false
  private var closed = false
  private var prefix = CaptureRawPrefix()
  private var sealedCount: Int { prefix.segments }
  private var sealedFrames: Int64 { prefix.frames }
  private var previousHash: String? { prefix.hash }
  // Only accessed by the normalization queue, including its finish barrier.
  private var active: Active?
  private var converter: VoicePCM?
  private var converterEpoch: UInt64?
  private var sourceEnd: Int64?
  private var sourceCaptureEnd: Int64?
  private var compactCaptureEnd: Int64?
  private var normalizedFrames: Int64 = 0
  private let allowsClockRebasing: Bool
  private var alignment = CapturePCMAlignment()
  private var plannedPrefix = CaptureRawPrefix()
  private var converterInputFrames: Int64 = 0
  private var converterOutputBase: Int64 = 0
  private var sourceCredits: [SourceCredit] = []
  // Admission owns the last source counter; the serial normalizer must never
  // discover malformed source data after it has mutated converter state.
  private var admittedEpoch: UInt64?
  private var admittedFormat: AVAudioFormat?
  private var admittedSourceEnd: Int64?
  private var compactStats = TrackStats()
  private var outputEpoch: UInt64 = 0
  private var lastAdmissionNanoseconds: Int64?
  private var admittedSequence: UInt64 = 0
  private var processedSequence: UInt64 = 0
  private var unreceivedObservationQueued = false
  /// 保存の遅れで受け付けなかった入力の終わり。そこまでの時刻は再生がない区間ではない。
  private var refusedThrough: Int64?
  /// 正規化の直列キューだけで使う。次に合成へ渡す PCM の開始までは無音を延ばせない。
  private var quietBlocked = false
  /// 正規化の直列キューだけで使う。観測が無音で位置を進めた終わり。これより前に始まる PCM は、
  /// 後ろへずらさず重なる先頭を捨てる。
  private var silenceThrough: Int64?
  private var silenceDiagnostics = SilenceFillDiagnostics()
  private let createdNanoseconds = PCMInputLevel.nowNanoseconds()

  var silenceFill: SilenceFillDiagnostics { lock.withLock { silenceDiagnostics } }
  /// 診断とテスト用。変換器が作り直されていないこと（同じ個体・同じ出力の世代）を確かめる。
  var converterIdentity: ObjectIdentifier? { queue.sync { converter.map(ObjectIdentifier.init) } }
  var outputGeneration: UInt64 { queue.sync { outputEpoch } }

  /// Snapshot contains normalized 16kHz frames, never native acquisition frames.
  /// Only rawSegments.sealedFrames describes the durable prefix while recording.
  func applyingSavedAudio(to original: TrackStats) -> TrackStats {
    lock.withLock {
      var result = original
      result.frames = compactStats.frames
      result.sampleRate = compactStats.sampleRate
      result.channels = compactStats.channels
      result.timing = compactStats.timing
      result.clockSegments = nil
      result.clockAlignment = compactStats.clockAlignment
      result.auxiliaryClockFailure = compactStats.clockFailure
      result.rawSegments = RawSegmentStatus(
        ownerId: owner, lane: lane, sealedSegments: sealedCount,
        sealedFrames: sealedFrames, lastEntrySHA256: previousHash, producerClosed: closed,
        failure: failure ?? admissionFailure)
      if let wavSession {
        result.rawSegments = nil
        if let detail = failure ?? admissionFailure ?? wavSession.failureDetail {
          result.appendFailures = max(1, result.appendFailures)
          result.captureFailureDetail = detail
        }
      }
      return result
    }
  }

  init(
    output: URL, owner: String, lane: String,
    beforeAppend: @escaping @Sendable () -> Void = {}, storageIO: StorageIO = StorageIO(),
    tipStorageIO: InputEventJournalFile.StorageIO = InputEventJournalFile.StorageIO(),
    maximumTotalClockSegments: Int = CapturedClockMap.maximumTrackSegments,
    allowsClockRebasing: Bool = false,
    commits: RawSegmentCommitWorker = RawSegmentCommitWorker(),
    wavSession: LiveWavSession? = nil
  ) throws {
    guard InputLevelReport.validOwner(owner), ["microphone", "system"].contains(lane),
      (1...CapturedClockMap.maximumTrackSegments).contains(maximumTotalClockSegments)
    else {
      throw ProbeError.capture("raw segment owner or lane is invalid")
    }
    self.owner = owner
    self.lane = lane
    self.beforeAppend = beforeAppend
    self.storageIO = storageIO
    self.maximumTotalClockSegments = maximumTotalClockSegments
    self.allowsClockRebasing = allowsClockRebasing
    self.commits = commits
    self.wavSession = wavSession
    directory = try InputEventJournalFile.pin(output)
    do {
      if wavSession == nil {
        let data = try CaptureRawPrefix().tip(owner: owner, lane: lane, closed: false)
        pointer = try InputEventJournalFile(
          output: output, initial: data, leaf: lane == "microphone" ? .rawMicrophone : .rawSystem,
          storageIO: tipStorageIO)
      } else {
        pointer = nil
      }
    } catch {
      close(directory)
      if let posix = error as? POSIXError, [.ENOSPC, .EDQUOT, .EIO].contains(posix.code) {
        let code = Self.storageFailure(error, fallback: "raw_segment_write_or_sync_failed")
        throw ProbeError.capture(CaptureFailureGuide.message(code))
      }
      throw error
    }
  }
  deinit {
    close(directory)
  }

  func snapshot() -> RawSegmentStatus {
    lock.withLock {
      RawSegmentStatus(
        ownerId: owner, lane: lane, sealedSegments: sealedCount, sealedFrames: sealedFrames,
        lastEntrySHA256: previousHash, producerClosed: closed,
        failure: failure ?? admissionFailure ?? wavSession?.failureDetail)
    }
  }

  func enqueue(
    _ sample: CMSampleBuffer, observation: CaptureClockObservation?, sourceEpoch: UInt64,
    continuesQuiet: Bool = false
  ) throws {
    try enqueue(
      CaptureInputFault.copy(sample), observation: observation, sourceFrame: nil,
      sourceEpoch: sourceEpoch, continuesQuiet: continuesQuiet)
  }

  func enqueue(
    _ buffer: AVAudioPCMBuffer, observation: CaptureClockObservation?, sourceFrame: Int64?,
    sourceEpoch: UInt64 = 0, continuesQuiet: Bool = false
  ) throws {
    let frames = Int(buffer.frameLength)
    try CaptureInputFault.validate(buffer)
    guard let observation, case .timestamp(let timestamp) = observation,
      timestamp >= 0
    else {
      throw CaptureInputFault.invalidClock
    }
    let bytes = frames * Int(buffer.format.channelCount) * 4
    let rate = Int64(buffer.format.sampleRate)
    // Round each reservation up: repeated fractional nanoseconds must never
    // admit more PCM than the shared pending limit. requireFormat bounds
    // frames and the integer rate, so this numerator cannot overflow Int64.
    let duration = (Int64(frames) * 1_000_000_000 + rate - 1) / rate
    guard timestamp <= Int64.max - duration else { throw CaptureInputFault.invalidClock }
    let sourceEnd: Int64?
    if let sourceFrame {
      let (end, overflow) = sourceFrame.addingReportingOverflow(Int64(frames))
      guard !overflow, sourceFrame >= 0 else { throw CaptureInputFault.sourceCounter }
      sourceEnd = end
    } else {
      sourceEnd = nil
    }
    try lock.withLock {
      guard accepting, failure == nil, admissionFailure == nil else {
        throw ProbeError.capture("raw segment writer is closed or failed")
      }
      guard admittedSequence < UInt64.max else {
        throw ProbeError.capture("recording input sequence exceeded its capacity")
      }
      if let admittedEpoch {
        guard sourceEpoch >= admittedEpoch else {
          throw ProbeError.capture("retired source entered raw recording admission")
        }
        if sourceEpoch == admittedEpoch {
          if let admittedFormat, !admittedFormat.isEqual(buffer.format) {
            throw CaptureInputFault.invalidFormat
          }
          if let sourceFrame, let admittedSourceEnd, sourceFrame < admittedSourceEnd {
            throw CaptureInputFault.sourceCounter
          }
        }
      }
      guard
        CaptureCore.permitsPending(
          bytes: pendingBytes, nanoseconds: pendingNanoseconds,
          packets: pendingPackets, nextBytes: bytes, nextNanoseconds: duration)
      else {
        if wavSession?.recoversCapacity == true {
          mon_capture_pressure(
            0, lane == "microphone" ? 0 : 1, timestamp, timestamp + duration, UInt64(frames))
          throw CaptureInputFault.acquisitionOverload
        }
        accepting = false
        admissionFailure = "raw_segment_callback_rejected"
        throw ProbeError.capture("raw segment writer exceeded its admission capacity")
      }
      guard commits.reserveAcquired(lane: lane, nanoseconds: duration) else {
        if wavSession?.recoversCapacity == true {
          refusedThrough = max(refusedThrough ?? 0, timestamp + duration)
          mon_capture_pressure(
            1, lane == "microphone" ? 0 : 1, timestamp, timestamp + duration, UInt64(frames))
          return
        }
        accepting = false
        admissionFailure = "raw_segment_callback_rejected"
        throw ProbeError.capture("recording storage is more than 120 seconds behind acquisition")
      }
      pendingBytes += bytes
      pendingNanoseconds += duration
      pendingPackets += 1
      do {
        guard
          let copy = AVAudioPCMBuffer(
            pcmFormat: buffer.format, frameCapacity: buffer.frameLength)
        else { throw ProbeError.capture("raw segment buffer allocation failed") }
        copy.frameLength = buffer.frameLength
        let from = UnsafeMutableAudioBufferListPointer(
          UnsafeMutablePointer(mutating: buffer.audioBufferList))
        let to = UnsafeMutableAudioBufferListPointer(copy.mutableAudioBufferList)
        guard from.count == to.count else { throw ProbeError.capture("raw segment layout changed") }
        for index in from.indices {
          guard let src = from[index].mData, let dst = to[index].mData,
            from[index].mDataByteSize == to[index].mDataByteSize
          else { throw ProbeError.capture("raw segment PCM layout is invalid") }
          memcpy(dst, src, Int(from[index].mDataByteSize))
        }
        let payload = Payload(
          buffer: copy, observation: observation, sourceFrame: sourceFrame,
          sourceEpoch: sourceEpoch, bytes: bytes, durationNanoseconds: duration,
          sequence: admittedSequence + 1,
          continuesQuiet: continuesQuiet && refusedThrough == nil)
        // Keep admission and queue ordering under one lock. finish() cannot drain
        // before an already accepted callback has actually entered the queue.
        queue.async { [self] in
          defer {
            lock.withLock {
              pendingBytes -= payload.bytes
              pendingNanoseconds -= payload.durationNanoseconds
              pendingPackets -= 1
            }
          }
          beforeAppend()
          guard lock.withLock({ failure == nil }) else { return }
          do { try appendSource(payload) } catch {
            FileHandle.standardError.write(Data("mon_capture_compact_save: \(error)\n".utf8))
            lock.withLock {
              if failure == nil {
                failure = Self.storageFailure(error, fallback: "raw_segment_write_or_sync_failed")
              }
            }
          }
        }
        admittedEpoch = sourceEpoch
        admittedFormat = buffer.format
        admittedSourceEnd = sourceEnd
        admittedSequence = payload.sequence
        // 受け付けた入力が合成処理の位置を、受け付けなかった範囲より先へ進める。
        refusedThrough = nil
        lastAdmissionNanoseconds = PCMInputLevel.nowNanoseconds()
      } catch {
        pendingBytes -= bytes
        pendingNanoseconds -= duration
        pendingPackets -= 1
        commits.releaseAcquired(lane: lane, nanoseconds: duration)
        accepting = false
        admissionFailure = "raw_segment_callback_copy_failed"
        throw error
      }
    }
  }

  /// Non-callback inspection barrier. It does not seal an incomplete raw CAF,
  /// declare successful acquisition or advertise PCM without a synced entry.
  func drainAcceptedPCM() throws {
    queue.sync {}
    commits.drain(lane: lane)
    try requireHealthy()
  }

  /// Also used by fault tests to prove normalization progresses independently
  /// of a blocked durable commit, without publishing buffered audio.
  func drainNormalization() throws {
    queue.sync {}
    try requireHealthy()
  }

  /// This event is enqueued behind all admitted PCM under the admission lock.
  /// A timer cannot bypass a converter or publish a frontier over its backlog.
  /// 位置を進めるのは、無音または空白だと録音側が確かめたときだけ。配達が遅れているだけの
  /// 可能性があるとき（`.delivering`、`.playing`）は進めず、変換器にも触れない。
  /// 無音は変換器へ無音のフレームとして流し、変換器を作り直さない（出力に段差を作らない）。
  /// 時刻を進める観測を並べた場合に true を返す。
  @discardableResult
  func observeUnreceived(at now: Int64, evidence: UnreceivedEvidence = .absent) -> Bool {
    guard let wavSession else { return false }
    return lock.withLock {
      guard accepting, failure == nil, admissionFailure == nil, !unreceivedObservationQueued,
        lastAdmissionNanoseconds.map({ now - $0 > CaptureCore.inputStallNanoseconds }) ?? true
      else { return false }
      // 何も受け付けていない間は、変換器も保護する PCM もない。
      let idleSince = lastAdmissionNanoseconds ?? createdNanoseconds ?? now
      let kind: UnreceivedEvidence
      switch evidence {
      case .delivering:
        // まだ 1 つも受け付けていない入力には、保護する変換器も遅れて届く PCM もない。
        guard lastAdmissionNanoseconds == nil else { return false }
        kind = .absent
      case .playing:
        guard now - idleSince >= CaptureCore.playingOverrideNanoseconds else { return false }
        silenceDiagnostics.playingOverrides += 1
        kind = .silent
      case .absent, .silent:
        kind = evidence
      }
      let frontier = admittedSequence
      let through = max(0, now - CaptureCore.mixLatencyNanoseconds)
      let quiet = kind == .silent && refusedThrough == nil
      if refusedThrough.map({ through >= $0 }) ?? false { refusedThrough = nil }
      unreceivedObservationQueued = true
      queue.async { [self] in
        defer { lock.withLock { unreceivedObservationQueued = false } }
        do {
          try requireHealthy()
          guard processedSequence == frontier else {
            throw ProbeError.capture("WAV observation overtook admitted input sequence")
          }
          if kind == .silent, let converter, let end = sourceCaptureEnd, through > end {
            // 無音の PCM を実際に入れて変換したのと同じ結果になる。長すぎる穴だけ作り直す。
            if !(try fillSilence(converter, until: through)) { try rebuildConverter() }
          } else if kind == .absent {
            try rebuildConverter()
          }
          if kind == .silent { silenceThrough = max(silenceThrough ?? 0, through) }
          // この観測が位置の最後の更新になるため、以前の入力による制限は残さない。
          quietBlocked = false
          try wavSession.observeUnreceived(lane: lane, through: through, quiet: quiet)
        } catch {
          lock.withLock { if failure == nil { failure = String(describing: error) } }
        }
      }
      return true
    }
  }

  /// 正規化の直列キューだけで使う。入力レートの無音を [sourceCaptureEnd, end) として流す。
  /// 1 回の上限を超える長さ・時間の穴は流さずに false を返す。
  private func fillSilence(_ converter: VoicePCM, until end: Int64) throws -> Bool {
    guard let start = sourceCaptureEnd, end > start else { return true }
    let frames = ((end - start) * Int64(converter.rate) + 500_000_000) / 1_000_000_000
    guard frames <= converter.maximumSilenceFrames else { return false }
    guard frames >= 1 else { return true }
    try converter.pushSilence(frames: Int(frames), start: start, end: end) {
      [self] pcm, start, end in
      try appendCompact(pcm, start: start, end: end)
    }
    sourceCaptureEnd = end
    lock.withLock {
      silenceDiagnostics.silenceFills += 1
      silenceDiagnostics.silenceFilledFrames += frames
    }
    return true
  }

  /// 無音で進めた回数と、遅れて届いて捨てた量を、終了時に 1 行だけ標準エラーへ残す。
  /// 実機で受付が続くか（再生情報と無音の判定が合うか）を後から調べるための記録。
  private func reportSilenceFill() {
    let value = lock.withLock { silenceDiagnostics }
    guard value != SilenceFillDiagnostics() else { return }
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.sortedKeys]
    guard let data = try? encoder.encode(value) else { return }
    FileHandle.standardError.write(
      Data("mon_capture_silence_fill: lane=\(lane) \(String(decoding: data, as: UTF8.self))\n".utf8)
    )
  }

  /// 切断・形式の変更・長すぎる穴のときだけ、残りを排出して変換器を作り直す。
  private func rebuildConverter() throws {
    try converter?.finish { [self] pcm, start, end in
      try appendCompact(pcm, start: start, end: end)
    }
    if converter != nil { outputEpoch += 1 }
    converter = nil
    silenceThrough = nil
  }

  /// Control owner only, after native callbacks have quiesced. Preserve the
  /// valid filter tail and partial segment without closing the recording lane.
  func retireSource() throws {
    do {
      try queue.sync {
        try requireHealthy()
        try rebuildConverter()
        // Keep the partial assembler: a short intermediate receipt cannot be
        // extended by the Rust reader. The next binding continues this bounded
        // four-second segment with a new clock map; final stop seals its tail.
        guard sourceCredits.isEmpty else {
          throw ProbeError.capture("retired source retained unmatched acquisition credits")
        }
      }
    } catch {
      lock.withLock {
        if failure == nil {
          failure = Self.storageFailure(error, fallback: "raw_segment_write_or_sync_failed")
        }
      }
      throw error
    }
  }

  private func requireHealthy(allowAdmissionFailure: Bool = false) throws {
    if let failure = lock.withLock({ failure ?? (allowAdmissionFailure ? nil : admissionFailure) })
    {
      throw ProbeError.capture(CaptureFailureGuide.message(failure))
    }
    try wavSession?.requireHealthy()
  }

  /// Called after native callbacks drain. Normalization and durable commits
  /// have distinct barriers; neither a queued job nor an in-memory tail is a receipt.
  func finish() throws {
    finishLock.lock()
    defer { finishLock.unlock() }
    lock.withLock { accepting = false }
    do {
      try queue.sync {
        try requireHealthy(allowAdmissionFailure: true)
        if lock.withLock({ closed }) { return }
        try converter?.finish { [self] pcm, start, end in
          try appendCompact(pcm, start: start, end: end)
        }
        converter = nil
        if let wavSession {
          guard sourceCredits.isEmpty else {
            throw ProbeError.capture("WAV conversion retained unmatched acquisition credits")
          }
          reportSilenceFill()
          try wavSession.closeLane(lane)
          lock.withLock { closed = true }
          return
        }
        if let active {
          let maps = try active.timing.finish(
            originNanoseconds: active.origin, expectedFrames: active.frames)
          try seal(active, maps: maps)
        }
        guard sourceCredits.isEmpty else {
          throw ProbeError.capture("compact conversion retained unmatched acquisition credits")
        }
      }
      if wavSession != nil { return }
      commits.drain(lane: lane)
      // Accepted audio has been rescued, but refused acquisition must remain a
      // failed, unclosed producer rather than becoming a successful recording.
      try requireHealthy()
      if lock.withLock({ closed }) { return }
      try commits.beginControl()
      commits.submit(lane: lane, bytes: RawSegmentCommitWorker.controlReserveBytes) { [self] in
        guard lock.withLock({ failure == nil }) else { return }
        do {
          try pointer?.replace(try tip(producerClosed: true))
          lock.withLock { closed = true }
        } catch {
          lock.withLock {
            commitPoison = true
            if failure == nil {
              failure = Self.storageFailure(error, fallback: "raw_segment_final_sync_failed")
            }
          }
        }
      }
      commits.drain(lane: lane)
      try requireHealthy()
    } catch {
      // Drain admitted commits before returning: the caller may release the
      // pinned directory after this method fails.
      commits.drain(lane: lane)
      let code = Self.storageFailure(error, fallback: "raw_segment_final_sync_failed")
      lock.withLock { if failure == nil && admissionFailure == nil { failure = code } }
      throw error
    }
  }

  /// Each committed segment was read back and verified before its receipt.
  /// Do not require or reconstruct a redundant continuous CAF on normal stop.
  func verifyClosed(expected: TrackStats) throws {
    try requireHealthy()
    if wavSession != nil {
      guard lock.withLock({ closed && compactStats.frames == expected.frames }),
        expected.frames == 0 || (expected.sampleRate == 16000 && expected.channels == 1)
      else { throw ProbeError.capture("WAV normalized input differs from capture statistics") }
      return
    }
    let valid = lock.withLock {
      closed && prefix.frames == expected.frames && compactStats.frames == expected.frames
        && (expected.frames == 0 || (expected.sampleRate == 16000 && expected.channels == 1))
    }
    guard valid else { throw ProbeError.capture("recorded raw prefix differs from saved audio") }
    try pointer?.verifyCurrent(try tip(producerClosed: true))
  }

  private func appendSource(_ payload: Payload) throws {
    guard payload.sequence == processedSequence + 1 else {
      throw ProbeError.capture("recording input sequence is discontinuous")
    }
    guard case .timestamp(var observedStart) = payload.observation else {
      throw ProbeError.capture("missing compact capture clock")
    }
    let rate = UInt32(payload.buffer.format.sampleRate)
    let channels = payload.buffer.format.channelCount
    var frames = Int64(payload.buffer.frameLength)
    var samples = try VoicePCM.interleaved(payload.buffer)
    guard samples.allSatisfy({ abs($0) <= 16 }) else {
      throw ProbeError.capture("invalid captured PCM amplitude")
    }
    var sourceFrame = payload.sourceFrame
    var credit = payload.durationNanoseconds
    var duration = frames * 1_000_000_000 / Int64(rate)
    var start =
      try allowsClockRebasing
      ? alignment.projectedStart(observedStart, sourceEpoch: payload.sourceEpoch) : observedStart
    // 無音で位置を進めた区間に遅れて届いた PCM は、後ろへずらさない。重なる先頭だけを捨て、
    // 残りは元の時刻で置く。
    if let through = silenceThrough, start < through,
      converterEpoch.map({ payload.sourceEpoch == $0 }) ?? true
    {
      let overlap = (through - start) * Int64(rate)
      let drop = min(frames, (overlap + 999_999_999) / 1_000_000_000)
      let kept = frames - drop
      let keptCredit = kept == 0 ? 0 : credit * kept / frames
      commits.releaseAcquired(lane: lane, nanoseconds: credit - keptCredit)
      lock.withLock {
        silenceDiagnostics.lateOverlapPackets += 1
        silenceDiagnostics.lateOverlapFrames += drop
      }
      if kept == 0 {
        sourceEnd = sourceFrame.map { $0 + frames }
        processedSequence = payload.sequence
        return
      }
      samples.removeFirst(Int(drop) * Int(channels))
      observedStart += drop * 1_000_000_000 / Int64(rate)
      start += drop * 1_000_000_000 / Int64(rate)
      sourceFrame = sourceFrame.map { $0 + drop }
      credit = keptCredit
      frames = kept
      duration = frames * 1_000_000_000 / Int64(rate)
      // 丸めで観測の終わりより手前になる場合も、確定した位置より前にはしない。
      if start < through {
        observedStart += through - start
        start = through
      }
    }
    silenceThrough = nil
    let (nominalEnd, overflow) = start.addingReportingOverflow(duration)
    guard !overflow, converterEpoch.map({ payload.sourceEpoch >= $0 }) ?? true else {
      throw ProbeError.capture("source PCM clock overflow or retired binding")
    }
    let epochChanged = converterEpoch != nil && converterEpoch != payload.sourceEpoch
    if !epochChanged, converter != nil,
      converter?.rate != rate || converter?.channels != channels
        || (sourceFrame != nil && sourceEnd != nil && sourceFrame! < sourceEnd!)
    {
      throw ProbeError.capture("source PCM format or counter changed without a retired binding")
    }
    let gap: Bool
    if let previous = sourceEnd, let frame = sourceFrame, !epochChanged {
      gap = frame != previous
    } else {
      gap =
        sourceCaptureEnd.map { start > $0 + (1_000_000_000 + Int64(rate) - 1) / Int64(rate) }
        ?? false
    }
    let formatChanged =
      converter != nil && (converter?.rate != rate || converter?.channels != channels)
    if converter != nil && (epochChanged || formatChanged) {
      try rebuildConverter()
    } else if let converter, gap {
      // 届かなかった区間は、無音を入れて変換器を続ける。無音だけで決まる出力は渡されないため、
      // その時間は欠落として記録され、無音とは記録されない。WAV でない保存は従来どおり作り直す。
      let filled: Bool
      if wavSession != nil, let end = sourceCaptureEnd, start > end {
        let missing = ((start - end) * Int64(rate) + 500_000_000) / 1_000_000_000
        filled = missing >= 1 && missing <= converter.maximumSilenceFrames
        if filled {
          try converter.pushSilence(frames: Int(missing), start: end, end: start) {
            [self] pcm, start, end in
            try appendCompact(pcm, start: start, end: end)
          }
          lock.withLock {
            silenceDiagnostics.gapFills += 1
            silenceDiagnostics.gapFilledFrames += missing
          }
        }
      } else {
        filled = wavSession != nil && sourceCaptureEnd.map({ start <= $0 }) == true
      }
      if !filled { try rebuildConverter() }
    }
    // 直前の入力の出力を渡し終えてから、この入力の条件を次の出力に適用する。
    if !payload.continuesQuiet { quietBlocked = true }
    if converter == nil {
      converter = try VoicePCM(rate: rate, channels: channels)
      converterInputFrames = 0
      converterOutputBase =
        wavSession == nil ? lock.withLock { compactStats.frames } : normalizedFrames
    }
    let mapped =
      try allowsClockRebasing
      ? alignment.map(
        start: observedStart, duration: duration, frames: frames, sourceEpoch: payload.sourceEpoch,
        emittedThrough: compactCaptureEnd) : (start: start, end: nominalEnd)
    converterInputFrames += frames
    let target = (converterInputFrames * 16_000 + Int64(rate) - 1) / Int64(rate)
    sourceCredits.append(
      SourceCredit(
        frameEnd: converterOutputBase + target, captureEnd: mapped.end, nanoseconds: credit))
    converterEpoch = payload.sourceEpoch
    sourceEnd = sourceFrame.map { $0 + frames }
    sourceCaptureEnd = mapped.end
    try converter?.push(samples, start: mapped.start, end: mapped.end) { [self] pcm, start, end in
      try appendCompact(pcm, start: start, end: end)
    }
    lock.withLock { compactStats.clockAlignment = alignment.diagnostics }
    processedSequence = payload.sequence
  }

  private func appendCompact(_ pcm: [Int16], start: Int64, end: Int64) throws {
    guard !pcm.isEmpty else { return }
    let frames = Int64(pcm.count)
    if let wavSession {
      let normalized = normalizedFrames + frames
      // 無音の出力は渡されないため、通し番号ではなく出力した範囲の終わりで解放する。
      let released = { (credit: SourceCredit) in
        credit.captureEnd <= end + Self.creditSlackNanoseconds
      }
      let acquired = sourceCredits.prefix(while: released)
        .reduce(Int64(0)) { $0 + $1.nanoseconds }
      let outcome = try wavSession.append(
        lane: lane, epoch: outputEpoch, pcm: pcm, start: start, end: end,
        acquiredNanoseconds: acquired, continuesQuiet: !quietBlocked)
      quietBlocked = false
      lock.withLock {
        compactStats.sampleRate = 16000
        compactStats.channels = 1
        // The shared mixer validates PCM order and timestamps. This separate
        // whole-track map serves diagnostics only and must not revoke audio.
        if compactStats.clockFailure == nil, let keptFrom = outcome.keptFrom {
          do {
            if compactStats.timing == nil {
              compactStats.timing = try CaptureTrackTiming(
                sampleRate: 16000, maximumSegments: maximumTotalClockSegments)
            }
            try compactStats.timing?.recordSaved(
              frames: frames - Int64(outcome.discarded), observation: .timestamp(keptFrom),
              sourceFrame: nil,
              sourceEpoch: outputEpoch, captureEndNanoseconds: end)
          } catch { compactStats.clockFailure = String(describing: error) }
        }
        compactStats.frames += frames - Int64(outcome.discarded)
      }
      if outcome.keptFrom != nil { compactCaptureEnd = end }
      normalizedFrames = normalized
      while let first = sourceCredits.first, released(first) { sourceCredits.removeFirst() }
      return
    }
    if let active,
      active.frames + frames > CaptureCore.checkpointFrames || active.timing.needsSegmentRollover
    {
      let maps = try active.timing.finishBeforeNext(
        frames: frames, observation: .timestamp(start),
        sourceFrame: nil, sourceEpoch: outputEpoch, originNanoseconds: active.origin,
        expectedFrames: active.frames)
      try seal(active, maps: maps)
    }
    if active == nil {
      try commits.beginSegment()
      active = try Active(
        origin: start,
        timing: CaptureTrackTiming(sampleRate: 16000, maximumSegments: Self.maximumClockSegments))
    }
    guard let active else { throw ProbeError.capture("compact raw writer unavailable") }
    var timing = active.timing
    try timing.recordSaved(
      frames: frames, observation: .timestamp(start), sourceFrame: nil,
      sourceEpoch: outputEpoch, captureEndNanoseconds: end)
    try commits.validateSegmentBytes(current: active.pcm.count, next: pcm.count * 2)
    pcm.withUnsafeBytes { active.pcm.append(contentsOf: $0) }
    active.frames += frames
    active.timing = timing
    try lock.withLock {
      compactStats.sampleRate = 16000
      compactStats.channels = 1
      if compactStats.timing == nil {
        compactStats.timing = try CaptureTrackTiming(
          sampleRate: 16000, maximumSegments: maximumTotalClockSegments)
      }
      try compactStats.timing?.recordSaved(
        frames: frames, observation: .timestamp(start), sourceFrame: nil,
        sourceEpoch: outputEpoch, captureEndNanoseconds: end)
      compactStats.frames += frames
    }
    compactCaptureEnd = end
    let savedFrames = lock.withLock { compactStats.frames }
    while let first = sourceCredits.first, first.frameEnd <= savedFrames {
      active.acquiredNanoseconds += first.nanoseconds
      sourceCredits.removeFirst()
    }
  }

  private func seal(_ segment: Active, maps: [CapturedClockSegment]) throws {
    guard plannedPrefix.clockMaps <= maximumTotalClockSegments - maps.count,
      plannedPrefix.segments < Self.maximumSegments
    else { throw ProbeError.capture("raw segment total clock or segment capacity exceeded") }
    segment.pcm.replaceSubrange(0..<68, with: try VoicePCM.header(frames: segment.frames))
    let sequence = plannedPrefix.segments + 1
    let name = String(format: "raw-%@-%08d.caf", lane, sequence)
    let audioSHA256 = Self.hex(SHA256.hash(data: segment.pcm))
    let entry = try Self.encode(
      Entry(
        ownerId: owner, lane: lane, sequence: sequence, audioName: name,
        sourceFrameStart: plannedPrefix.frames, frames: segment.frames, sampleRate: 16000,
        channels: 1, captureOriginNanoseconds: segment.origin, clockSegments: maps,
        clockNanoseconds: segment.timing.finalizedEndpoints(),
        audioBytes: Int64(segment.pcm.count), audioSHA256: audioSHA256,
        previousEntrySHA256: plannedPrefix.hash))
    // Admission is a pure bounded plan. The durable worker must never discover
    // an over-capacity receipt only after writing its audio.
    let plan = try plannedPrefix.prepare(entry)
    let job = SegmentJob(
      sequence: sequence, frameStart: plannedPrefix.frames,
      frames: segment.frames, pcm: segment.pcm, acquiredNanoseconds: segment.acquiredNanoseconds,
      priorHash: plannedPrefix.hash, audioSHA256: audioSHA256, entry: entry,
      nextPrefix: plan.prefix, tip: plan.tip)
    plannedPrefix = plan.prefix
    active = nil
    commits.submit(lane: lane, bytes: RawSegmentCommitWorker.segmentReserveBytes) { [self] in
      guard lock.withLock({ !commitPoison }) else { return }
      do {
        try commit(job)
        commits.releaseAcquired(lane: lane, nanoseconds: job.acquiredNanoseconds)
      } catch {
        lock.withLock {
          commitPoison = true
          if failure == nil {
            failure = Self.storageFailure(error, fallback: "raw_segment_write_or_sync_failed")
          }
        }
      }
    }
  }

  private func commit(_ segment: SegmentJob) throws {
    guard
      lock.withLock({
        sealedCount + 1 == segment.sequence && sealedFrames == segment.frameStart
          && previousHash == segment.priorHash
      })
    else { throw ProbeError.capture("raw segment commit order changed") }
    let name = String(format: "raw-%@-%08d.caf", lane, segment.sequence)
    let audio = try create(name)
    defer { close(audio) }
    var audioIdentity = stat()
    guard fstat(audio, &audioIdentity) == 0 else {
      throw ProbeError.capture("raw segment identity is unavailable")
    }
    let header = try VoicePCM.header(frames: segment.frames)
    try storageIO.write(segment.pcm, audio)
    let size = Int64(header.count) + segment.frames * 2
    try require(audio, name: name, identity: audioIdentity, size: size)
    try storageIO.synchronize(audio)
    guard lseek(audio, 0, SEEK_SET) == 0 else {
      throw ProbeError.capture("raw segment sync failed")
    }
    var frozen = stat()
    guard fstat(audio, &frozen) == 0 else {
      throw ProbeError.capture("raw segment sync identity is unavailable")
    }
    // Stream the actual descriptor back, comparing PCM to what was written.
    // Hashing an arbitrary later pathname is not proof of our captured audio.
    var whole = SHA256()
    var pcm = SHA256()
    var offset: Int64 = 0
    var block = [UInt8](repeating: 0, count: 128 * 1024)
    while offset < size {
      let count = Darwin.read(audio, &block, min(block.count, Int(size - offset)))
      if count < 0 && errno == EINTR { continue }
      guard count > 0 else { throw ProbeError.capture("raw segment readback failed") }
      let bytes = Data(block.prefix(count))
      whole.update(data: bytes)
      let pcmStart = max(0, header.count - Int(offset))
      if pcmStart < count { pcm.update(data: bytes.dropFirst(pcmStart)) }
      if offset == 0, !bytes.starts(with: header) {
        throw ProbeError.capture("raw segment finalized header changed")
      }
      offset += Int64(count)
    }
    guard pcm.finalize() == SHA256.hash(data: segment.pcm.dropFirst(header.count)),
      Self.hex(whole.finalize()) == segment.audioSHA256
    else {
      throw ProbeError.capture("raw segment stored PCM differs from accepted frames")
    }
    try require(audio, name: name, identity: audioIdentity, size: size)
    try requireUnmodified(audio, frozen: frozen)
    let sequence = segment.sequence
    let entry = segment.entry
    let entryName = String(format: "raw-%@-%08d.json", lane, sequence)
    let descriptor = try create(entryName)
    defer { close(descriptor) }
    var identity = stat()
    guard fstat(descriptor, &identity) == 0 else {
      throw ProbeError.capture("raw segment entry identity is unavailable")
    }
    try storageIO.write(entry, descriptor)
    try require(descriptor, name: entryName, identity: identity, size: Int64(entry.count))
    var entryFrozen = stat()
    guard fstat(descriptor, &entryFrozen) == 0 else {
      throw ProbeError.capture("raw segment entry identity is unavailable")
    }
    try storageIO.synchronize(descriptor)
    try storageIO.synchronize(directory)
    guard lseek(descriptor, 0, SEEK_SET) == 0 else {
      throw ProbeError.capture("raw segment entry seek failed")
    }
    var entryRead = [UInt8](repeating: 0, count: entry.count)
    var readOffset = 0
    while readOffset < entryRead.count {
      let remaining = entryRead.count - readOffset
      let count = entryRead.withUnsafeMutableBytes {
        Darwin.read(
          descriptor, $0.baseAddress!.advanced(by: readOffset), remaining)
      }
      if count < 0 && errno == EINTR { continue }
      guard count > 0 else { throw ProbeError.capture("raw segment entry readback failed") }
      readOffset += count
    }
    guard Data(entryRead) == entry else { throw ProbeError.capture("raw segment entry changed") }
    try requireUnmodified(descriptor, frozen: entryFrozen)
    try requireUnmodified(audio, frozen: frozen)
    try pointer?.replace(segment.tip)
    try require(descriptor, name: entryName, identity: identity, size: Int64(entry.count))
    try require(audio, name: name, identity: audioIdentity, size: size)
    try requireUnmodified(descriptor, frozen: entryFrozen)
    try requireUnmodified(audio, frozen: frozen)
    lock.withLock {
      prefix = segment.nextPrefix
    }
  }

  private func tip(producerClosed: Bool) throws -> Data {
    try lock.withLock { try prefix.tip(owner: owner, lane: lane, closed: producerClosed) }
  }
  private func create(_ name: String) throws -> Int32 {
    let descriptor = openat(
      directory, name, O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
    guard descriptor >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
    return descriptor
  }
  private func requireUnmodified(_ descriptor: Int32, frozen: stat) throws {
    var actual = stat()
    guard fstat(descriptor, &actual) == 0, actual.st_size == frozen.st_size,
      actual.st_dev == frozen.st_dev, actual.st_ino == frozen.st_ino,
      actual.st_mtimespec.tv_sec == frozen.st_mtimespec.tv_sec,
      actual.st_mtimespec.tv_nsec == frozen.st_mtimespec.tv_nsec
    else { throw ProbeError.capture("raw segment content changed during publication") }
  }
  private func require(_ descriptor: Int32, name: String, identity: stat, size: Int64) throws {
    var actual = stat()
    var named = stat()
    guard fstat(descriptor, &actual) == 0,
      fstatat(directory, name, &named, AT_SYMLINK_NOFOLLOW) == 0,
      actual.st_mode & S_IFMT == S_IFREG, actual.st_uid == geteuid(), actual.st_nlink == 1,
      actual.st_mode & 0o077 == 0, actual.st_size == size,
      actual.st_dev == identity.st_dev, actual.st_ino == identity.st_ino,
      actual.st_birthtimespec.tv_sec == identity.st_birthtimespec.tv_sec,
      actual.st_birthtimespec.tv_nsec == identity.st_birthtimespec.tv_nsec,
      named.st_dev == actual.st_dev, named.st_ino == actual.st_ino,
      named.st_size == actual.st_size, named.st_nlink == 1,
      named.st_mtimespec.tv_sec == actual.st_mtimespec.tv_sec,
      named.st_mtimespec.tv_nsec == actual.st_mtimespec.tv_nsec
    else { throw ProbeError.capture("raw segment leaf identity or content changed") }
  }
  private static func encode<T: Encodable>(_ value: T) throws -> Data {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.sortedKeys]
    let data = try encoder.encode(value)
    guard data.count <= 65 * 1024 else {
      throw ProbeError.capture("raw segment entry exceeds limit")
    }
    return data
  }
  private static func hex<D: Sequence>(_ digest: D) -> String where D.Element == UInt8 {
    digest.map { String(format: "%02x", $0) }.joined()
  }
  private static func write(_ data: Data, to descriptor: Int32) throws {
    try data.withUnsafeBytes { bytes in
      var offset = 0
      while offset < data.count {
        let count = Darwin.write(
          descriptor, bytes.baseAddress!.advanced(by: offset), data.count - offset)
        if count < 0 && errno == EINTR { continue }
        guard count > 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
        offset += count
      }
    }
  }
  private static func storageFailure(_ error: Error, fallback: String) -> String {
    guard let error = error as? POSIXError else { return fallback }
    switch error.code {
    case .ENOSPC, .EDQUOT: return "raw_segment_storage_full"
    case .EIO: return "raw_segment_storage_io_failed"
    default: return fallback
    }
  }
  private static func header(rate: Int64, channels: Int, frames: Int64) throws -> Data {
    try CaptureCore.cafHeader(rate: rate, channels: channels, frames: frames)
  }
}
