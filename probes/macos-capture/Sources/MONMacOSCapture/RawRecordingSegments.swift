import AVFoundation
import CoreMedia
import Foundation
import MONCaptureCore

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

/// 1 つの入力を 16 kHz に変換し、共通の WAV（`LiveWavSession`）へ渡す。
/// Audio callbacks only enqueue bounded copies; one serial queue converts them in
/// admission order. Never infer a missing tail or insert silence from a failure.
final class RawRecordingSegments: @unchecked Sendable {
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
  private struct SourceCredit {
    /// 変換器が出力した範囲の終わりがここへ届いたとき、この入力の最後の出力まで渡し終えている。
    let captureEnd: Int64
    let nanoseconds: Int64
  }
  /// 出力の 1 フレーム（16 kHz の 62.5 µs）と丸めの余裕。最後の出力の終わりは入力の終わり以上だが、
  /// 整数の補間で数 ns 手前になりうる。
  private static let creditSlackNanoseconds: Int64 = 63_500

  private let owner: String
  private let lane: String
  private let wavSession: LiveWavSession
  private let beforeAppend: @Sendable () -> Void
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
  private var closed = false
  // Only accessed by the normalization queue, including its finish barrier.
  private var converter: VoicePCM?
  private var converterEpoch: UInt64?
  private var sourceEnd: Int64?
  private var sourceCaptureEnd: Int64?
  private var compactCaptureEnd: Int64?
  private var normalizedFrames: Int64 = 0
  private let allowsClockRebasing: Bool
  private var alignment = CapturePCMAlignment()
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
      if let detail = failure ?? admissionFailure ?? wavSession.failureDetail {
        result.appendFailures = max(1, result.appendFailures)
        result.captureFailureDetail = detail
      }
      return result
    }
  }

  init(
    owner: String, lane: String,
    beforeAppend: @escaping @Sendable () -> Void = {},
    maximumTotalClockSegments: Int = CapturedClockMap.maximumTrackSegments,
    allowsClockRebasing: Bool = false,
    commits: RawSegmentCommitWorker = RawSegmentCommitWorker(),
    wavSession: LiveWavSession
  ) throws {
    guard InputLevelReport.validOwner(owner), ["microphone", "system"].contains(lane),
      (1...CapturedClockMap.maximumTrackSegments).contains(maximumTotalClockSegments)
    else {
      throw ProbeError.capture("raw segment owner or lane is invalid")
    }
    self.owner = owner
    self.lane = lane
    self.wavSession = wavSession
    self.beforeAppend = beforeAppend
    self.maximumTotalClockSegments = maximumTotalClockSegments
    self.allowsClockRebasing = allowsClockRebasing
    self.commits = commits
  }

  var failureDetail: String? {
    lock.withLock { failure ?? admissionFailure ?? wavSession.failureDetail }
  }
  var producerClosed: Bool { lock.withLock { closed } }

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
        if wavSession.recoversCapacity {
          mon_capture_pressure(
            0, lane == "microphone" ? 0 : 1, timestamp, timestamp + duration, UInt64(frames))
          throw CaptureInputFault.acquisitionOverload
        }
        accepting = false
        admissionFailure = "raw_segment_callback_rejected"
        throw ProbeError.capture("raw segment writer exceeded its admission capacity")
      }
      guard commits.reserveAcquired(lane: lane, nanoseconds: duration) else {
        if wavSession.recoversCapacity {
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
              if failure == nil { failure = "raw_segment_write_or_sync_failed" }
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

  /// Non-callback inspection barrier. It does not declare successful acquisition.
  func drainAcceptedPCM() throws {
    queue.sync {}
    commits.drain(lane: lane)
    try requireHealthy()
  }

  /// Also used by fault tests to prove normalization progresses independently
  /// of blocked storage, without publishing buffered audio.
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
    lock.withLock {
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
  /// valid filter tail without closing the recording lane.
  func retireSource() throws {
    do {
      try queue.sync {
        try requireHealthy()
        try rebuildConverter()
        guard sourceCredits.isEmpty else {
          throw ProbeError.capture("retired source retained unmatched acquisition credits")
        }
      }
    } catch {
      lock.withLock {
        if failure == nil { failure = "raw_segment_write_or_sync_failed" }
      }
      throw error
    }
  }

  private func requireHealthy(allowAdmissionFailure: Bool = false) throws {
    if let failure = lock.withLock({ failure ?? (allowAdmissionFailure ? nil : admissionFailure) })
    {
      throw ProbeError.capture(CaptureFailureGuide.message(failure))
    }
    try wavSession.requireHealthy()
  }

  /// Called after native callbacks drain. The shared WAV owns durable storage
  /// and its own completion barrier.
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
        guard sourceCredits.isEmpty else {
          throw ProbeError.capture("WAV conversion retained unmatched acquisition credits")
        }
        reportSilenceFill()
        try wavSession.closeLane(lane)
        lock.withLock { closed = true }
      }
    } catch {
      // Drain admitted commits before returning.
      commits.drain(lane: lane)
      lock.withLock {
        if failure == nil && admissionFailure == nil { failure = "raw_segment_final_sync_failed" }
      }
      throw error
    }
  }

  func verifyClosed(expected: TrackStats) throws {
    try requireHealthy()
    guard lock.withLock({ closed && compactStats.frames == expected.frames }),
      expected.frames == 0 || (expected.sampleRate == 16000 && expected.channels == 1)
    else { throw ProbeError.capture("WAV normalized input differs from capture statistics") }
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
      // その時間は欠落として記録され、無音とは記録されない。
      let filled: Bool
      if let end = sourceCaptureEnd, start > end {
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
        filled = sourceCaptureEnd.map({ start <= $0 }) == true
      }
      if !filled { try rebuildConverter() }
    }
    // 直前の入力の出力を渡し終えてから、この入力の条件を次の出力に適用する。
    if !payload.continuesQuiet { quietBlocked = true }
    if converter == nil { converter = try VoicePCM(rate: rate, channels: channels) }
    let mapped =
      try allowsClockRebasing
      ? alignment.map(
        start: observedStart, duration: duration, frames: frames, sourceEpoch: payload.sourceEpoch,
        emittedThrough: compactCaptureEnd) : (start: start, end: nominalEnd)
    sourceCredits.append(SourceCredit(captureEnd: mapped.end, nanoseconds: credit))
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
  }
}
