import AVFoundation
import CoreMedia
import Foundation

enum MicrophoneFileError: Error { case formatChanged }

/// `--duration` の計測のマイクの保存先。入力の形式のまま 1 つの CAF に書く。
/// 計測は入力を取り直さないので、形式の確定は 1 回だけ。
final class ContinuousMicrophoneFile: MicrophoneTrackWriter, @unchecked Sendable {
  private let url: URL
  // Guarded by the recorder's lock.
  private var file: AVAudioFile?
  let clockCapacity = 1024
  var failureDetail: String? { nil }

  init(_ url: URL) { self.url = url }

  func prepare(_ format: AVAudioFormat, stats: inout TrackStats) throws {
    guard file == nil, stats.frames == 0 else {
      throw ProbeError.capture("microphone writer cannot be reopened")
    }
    let created = try AVAudioFile(
      forWriting: url, settings: format.settings, commonFormat: .pcmFormatFloat32,
      interleaved: false)
    file = created
    stats.sampleRate = format.sampleRate
    stats.channels = format.channelCount
    guard MicrophonePCMFormat.matches(created.processingFormat, format) else {
      throw MicrophoneFileError.formatChanged
    }
  }

  func write(
    _ buffer: AVAudioPCMBuffer, at when: AVAudioTime, observation: CaptureClockObservation?,
    sourceFrameOffset: Int64, sourceEpoch: UInt64, processingFormat: AVAudioFormat,
    stats: inout TrackStats
  ) throws {
    guard let file else { throw ProbeError.capture("microphone CAF writer is closed") }
    guard stats.acceptsMicrophonePCM(buffer, at: when, processingFormat: file.processingFormat)
    else {
      throw MicrophoneFormatRejection(
        detail:
          "マイクの入力PCMと選択済みの保存形式が一致しません（microphone_pcm_format_changed）; inputRate=\(buffer.format.sampleRate), channels=\(buffer.format.channelCount), inputFormat=\(buffer.format.commonFormat.rawValue), interleaved=\(buffer.format.isInterleaved), savedRate=\(file.processingFormat.sampleRate), savedChannels=\(file.processingFormat.channelCount), timestampRate=\(when.sampleRate)"
      )
    }
    var sourceFrame: Int64?
    if when.isSampleTimeValid {
      let (frame, overflow) = when.sampleTime.addingReportingOverflow(sourceFrameOffset)
      guard !overflow else { throw ProbeError.capture("microphone frame offset overflows") }
      sourceFrame = frame
    }
    try CaptureInputFault.validate(buffer)
    try stats.prepareSavedClock(
      observation, frames: Int64(buffer.frameLength), sourceFrame: sourceFrame,
      sourceEpoch: sourceEpoch)
    try file.write(from: buffer)
    if when.isSampleTimeValid, when.sampleRate > 0 {
      let seconds = Double(sourceFrame ?? when.sampleTime) / when.sampleRate
      if stats.firstPresentationTimeSeconds == nil { stats.firstPresentationTimeSeconds = seconds }
      stats.lastPresentationTimeSeconds = seconds
    }
  }

  func observeUnreceived(at now: Int64, evidence: UnreceivedEvidence) -> Bool { false }
  func retireSource() throws {}

  /// 1 つも受け付けなかったファイルは残さない。
  func closeAcquisition(stats: inout TrackStats) {
    let ownedEmptyFile = file != nil && stats.frames == 0 && stats.callbackCount == 0
    file = nil
    guard ownedEmptyFile, stats.captureFailure == nil else { return }
    do {
      try FileManager.default.removeItem(at: url)
      stats.sampleRate = nil
      stats.channels = nil
    } catch {
      stats.appendFailures += 1
      stats.retainCaptureFailure(error)
    }
  }

  func finish() throws {}
  func applyingSavedAudio(to stats: TrackStats) -> TrackStats { stats }
}

/// `--duration` の計測の PC 音声の保存先。取得した形式のまま 1 つの CAF に続けて書く。
/// Its timestamps describe physical file frames, not the capture timeline.
final class ContinuousSystemFile: SystemTrackWriter, @unchecked Sendable {
  private let outputURL: URL
  let lock = NSLock()
  private var writer: AVAssetWriter?
  private var input: AVAssetWriterInput?
  private var sourceFormat: AVAudioFormat?
  private var closed = false
  private var finishFailure: String?
  var savedStats = TrackStats()

  init(_ outputURL: URL) { self.outputURL = outputURL }

  var stats: TrackStats {
    lock.withLock {
      var result = savedStats
      if result.captureFailure != nil { result.inputLevel.invalidate() }
      return result
    }
  }
  var ready: Bool {
    lock.withLock {
      !closed && (try? savedStats.requireWritable()) != nil
        && (input?.isReadyForMoreMediaData ?? true)
    }
  }

  func observeUnreceived(at now: Int64, evidence: UnreceivedEvidence) -> Bool { false }
  func retireSource() throws {}

  func append(
    _ sample: CMSampleBuffer, observation: CaptureClockObservation?, sourceEpoch: UInt64,
    levelsEnabled: Bool, receivedAt: Int64?, continuesQuiet: Bool = false
  ) throws {
    lock.lock()
    defer { lock.unlock() }
    do { try savedStats.requireWritable() } catch {
      savedStats.inputLevel.invalidate()
      throw error
    }
    var accepted = false
    var formatChanged = false
    defer {
      if !accepted && !formatChanged {
        savedStats.appendFailures += 1
        savedStats.inputLevel.invalidate()
      }
    }
    guard !closed else { throw ProbeError.capture("system audio writer is closed") }
    guard sample.isValid, sample.numSamples > 0,
      let description = sample.formatDescription,
      let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(description)?.pointee
    else { throw ProbeError.capture("system audio format is unavailable") }
    let format = AVAudioFormat(cmAudioFormatDescription: description)
    if let sourceFormat, !sourceFormat.isEqual(format) {
      formatChanged = true
      throw SystemAppendError.formatChanged
    }
    try CaptureInputFault.validate(CaptureInputFault.copy(sample))
    let contiguous = try continuousPCMSample(
      sample, frameOffset: savedStats.frames, sampleRate: asbd.mSampleRate)
    if writer == nil {
      let settings: [String: Any] = [
        AVFormatIDKey: kAudioFormatLinearPCM, AVSampleRateKey: asbd.mSampleRate,
        AVNumberOfChannelsKey: asbd.mChannelsPerFrame,
        AVLinearPCMBitDepthKey: 32, AVLinearPCMIsFloatKey: true,
        AVLinearPCMIsNonInterleaved: false, AVLinearPCMIsBigEndianKey: false,
      ]
      let writer = try AVAssetWriter(outputURL: outputURL, fileType: .caf)
      guard writer.canApply(outputSettings: settings, forMediaType: .audio) else {
        throw ProbeError.capture("cannot write system audio format to CAF")
      }
      let input = AVAssetWriterInput(mediaType: .audio, outputSettings: settings)
      input.expectsMediaDataInRealTime = true
      guard writer.canAdd(input) else { throw ProbeError.capture("cannot add system audio input") }
      writer.add(input)
      guard writer.startWriting() else {
        throw ProbeError.capture("cannot start system CAF writer")
      }
      writer.startSession(atSourceTime: .zero)
      self.writer = writer
      self.input = input
      sourceFormat = format
      savedStats.sampleRate = asbd.mSampleRate
      savedStats.channels = asbd.mChannelsPerFrame
      savedStats.firstPresentationTimeSeconds = sample.presentationTimeStamp.seconds
    }
    savedStats.callbackCount += 1
    let frames = Int64(sample.numSamples)
    try savedStats.prepareSavedClock(
      observation, frames: frames, sourceFrame: nil, sourceEpoch: sourceEpoch)
    guard let input, input.isReadyForMoreMediaData, input.append(contiguous) else {
      throw ProbeError.capture("system audio writer is not ready or append failed")
    }
    savedStats.frames += frames
    savedStats.lastPresentationTimeSeconds = sample.presentationTimeStamp.seconds
    if levelsEnabled { savedStats.inputLevel.receive(sample, at: receivedAt) }
    accepted = true
  }

  func finish(allowUnreceivedAudio: Bool = false) async throws {
    let pending = try lock.withLock { () -> AVAssetWriter? in
      if closed {
        if let finishFailure { throw ProbeError.capture(finishFailure) }
        return nil
      }
      closed = true
      guard let writer, let input, let rate = savedStats.sampleRate else {
        // The caller must prove healthy acquisition and a successful stop.
        // A quiet PC need not deliver callbacks. Never invent silent frames.
        do { try savedStats.requireWritable() } catch {
          finishFailure = String(describing: error)
          throw error
        }
        if allowUnreceivedAudio, savedStats.frames == 0,
          savedStats.callbackCount == 0, savedStats.sampleRate == nil,
          savedStats.channels == nil, savedStats.captureFailureDetail == nil
        {
          return nil
        }
        finishFailure = "no system audio samples were received"
        throw ProbeError.capture(finishFailure!)
      }
      self.writer = nil
      self.input = nil
      // Explicit end time also preserves a partial final PCM packet.
      writer.endSession(atSourceTime: CMTime(value: savedStats.frames, timescale: Int32(rate)))
      input.markAsFinished()
      return writer
    }
    guard let writer = pending else { return }
    await writer.finishWriting()
    guard writer.status == .completed else {
      let failure =
        "system CAF finalization failed: \(writer.error?.localizedDescription ?? String(describing: writer.status))"
      lock.withLock { finishFailure = failure }
      throw ProbeError.capture(failure)
    }
    try lock.withLock {
      do { try savedStats.requireWritable() } catch {
        finishFailure = "system audio storage or capture clock failed"
        throw error
      }
    }
  }
}
