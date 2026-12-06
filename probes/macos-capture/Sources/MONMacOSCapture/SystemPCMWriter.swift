import AVFoundation
import CoreMedia
import Foundation

/// One writer survives all source epochs;
/// its timestamps describe physical file frames, not the capture timeline.
final class SystemPCMWriter: @unchecked Sendable {
  enum AppendError: Error { case formatChanged }
  private let outputURL: URL
  private let lock = NSLock()
  private var writer: AVAssetWriter?
  private var input: AVAssetWriterInput?
  private var sourceFormat: AVAudioFormat?
  private var sourceEpoch: UInt64?
  private var closed = false
  private var finishFailure: String?
  private var savedStats = TrackStats()
  private let rawSegments: RawRecordingSegments?
  var stats: TrackStats {
    lock.withLock {
      var result = savedStats
      result.rawSegments = rawSegments?.snapshot()
      if result.captureFailure != nil { result.inputLevel.invalidate() }
      return rawSegments?.applyingSavedAudio(to: result) ?? result
    }
  }
  // Test-window limits use native frames before the normalized public view.
  var acquiredFrames: Int64 { lock.withLock { savedStats.frames } }

  init(outputURL: URL, rawSegments: RawRecordingSegments? = nil) {
    self.outputURL = outputURL
    self.rawSegments = rawSegments
    savedStats.clockCapacity = rawSegments == nil ? 1024 : CapturedClockMap.maximumTrackSegments
  }
  var ready: Bool {
    lock.withLock {
      !closed && (try? savedStats.requireWritable(raw: rawSegments?.snapshot())) != nil
        && (input?.isReadyForMoreMediaData ?? true)
    }
  }

  func invalidateLevels() { lock.withLock { savedStats.inputLevel.invalidate() } }
  func recordFailure(_ error: Error? = nil) {
    lock.withLock {
      savedStats.appendFailures += 1
      if let error { savedStats.retainCaptureFailure(error) }
      savedStats.inputLevel.invalidate()
    }
  }

  func retainFailure(_ error: Error) {
    lock.withLock { savedStats.retainCaptureFailure(error) }
  }

  func retireSource() throws {
    do { try rawSegments?.retireSource() } catch {
      recordFailure(error)
      throw error
    }
  }

  func append(
    _ sample: CMSampleBuffer, observation: CaptureClockObservation?, sourceEpoch: UInt64,
    levelsEnabled: Bool, receivedAt: Int64?, continuesQuiet: Bool = false
  ) throws {
    lock.lock()
    defer { lock.unlock() }
    do { try savedStats.requireWritable(raw: rawSegments?.snapshot()) } catch {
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
    else {
      if rawSegments != nil {
        formatChanged = true
        throw CaptureInputFault.invalidFormat
      }
      throw ProbeError.capture("system audio format is unavailable")
    }
    let format = AVAudioFormat(cmAudioFormatDescription: description)
    // A new, owned binding can have a different hardware format. The raw
    // normalizer already drains its old converter at an epoch boundary and
    // stores every epoch as 16 kHz mono. A legacy continuous CAF or an
    // unexpected format change inside one live binding remains rejected.
    let ownedRawTransition =
      rawSegments != nil
      && self.sourceEpoch.map({ sourceEpoch > $0 }) == true
    if let sourceFormat, !sourceFormat.isEqual(format), !ownedRawTransition {
      formatChanged = true
      throw AppendError.formatChanged
    }
    if let rawSegments {
      do {
        try rawSegments.enqueue(
          sample, observation: observation, sourceEpoch: sourceEpoch,
          continuesQuiet: continuesQuiet)
      } catch let fault as CaptureInputFault {
        formatChanged = true  // Rejected input did not fail the persistent writer.
        throw fault
      }
      sourceFormat = format
      self.sourceEpoch = sourceEpoch
      savedStats.sampleRate = asbd.mSampleRate
      savedStats.channels = asbd.mChannelsPerFrame
      savedStats.callbackCount += 1
      savedStats.frames += Int64(sample.numSamples)
      if levelsEnabled { savedStats.inputLevel.receive(sample, at: receivedAt) }
      accepted = true
      return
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
    try rawSegments?.enqueue(sample, observation: observation, sourceEpoch: sourceEpoch)
    accepted = true
  }

  func finish(allowUnreceivedAudio: Bool = false) async throws {
    if let rawSegments {
      try lock.withLock {
        try savedStats.requireWritable(raw: rawSegments.snapshot())
        if closed {
          if let finishFailure { throw ProbeError.capture(finishFailure) }
          return
        }
        if savedStats.frames == 0 && !allowUnreceivedAudio {
          throw ProbeError.capture("no system audio samples were received")
        }
        closed = true
      }
      do { try rawSegments.finish() } catch {
        lock.withLock { finishFailure = String(describing: error) }
        throw error
      }
      return
    }
    let pending = try lock.withLock { () -> AVAssetWriter? in
      if closed {
        if let finishFailure { throw ProbeError.capture(finishFailure) }
        return nil
      }
      closed = true
      guard let writer, let input, let rate = savedStats.sampleRate else {
        // The caller must prove healthy acquisition and a successful stop.
        // A quiet PC need not deliver callbacks. Never invent silent frames.
        do { try savedStats.requireWritable(raw: rawSegments?.snapshot()) } catch {
          finishFailure = String(describing: error)
          throw error
        }
        if allowUnreceivedAudio, savedStats.frames == 0,
          savedStats.callbackCount == 0, savedStats.sampleRate == nil,
          savedStats.channels == nil, savedStats.captureFailureDetail == nil
        {
          do { try rawSegments?.finish() } catch {
            finishFailure = String(describing: error)
            throw error
          }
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
    do { try rawSegments?.finish() } catch {
      lock.withLock {
        finishFailure = "raw system audio finalization failed"
        savedStats.appendFailures += 1
      }
      throw error
    }
    try lock.withLock {
      do { try savedStats.requireWritable() } catch {
        finishFailure = "system audio storage or capture clock failed"
        throw error
      }
    }
  }
}
