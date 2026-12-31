import AVFoundation
import CoreMedia
import Foundation

/// PC 音声を共通 WAV へ渡す。One writer survives all source epochs.
final class SystemPCMWriter: SystemTrackWriter, @unchecked Sendable {
  let lock = NSLock()
  private var sourceFormat: AVAudioFormat?
  private var sourceEpoch: UInt64?
  private var closed = false
  private var finishFailure: String?
  var savedStats = TrackStats()
  private let segments: RawRecordingSegments
  var stats: TrackStats {
    lock.withLock {
      var result = savedStats
      if result.captureFailure != nil || segments.failureDetail != nil {
        result.inputLevel.invalidate()
      }
      return segments.applyingSavedAudio(to: result)
    }
  }

  init(_ segments: RawRecordingSegments) {
    self.segments = segments
    savedStats.clockCapacity = segments.clockCapacity
  }
  var ready: Bool { lock.withLock { !closed && (try? requireWritable()) != nil } }

  /// `lock` を保持して呼ぶ。
  private func requireWritable() throws {
    try savedStats.requireWritable(storageFailure: segments.failureDetail)
  }

  func observeUnreceived(at now: Int64, evidence: UnreceivedEvidence) -> Bool {
    segments.observeUnreceived(at: now, evidence: evidence)
  }

  func retireSource() throws {
    do { try segments.retireSource() } catch {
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
    do { try requireWritable() } catch {
      savedStats.inputLevel.invalidate()
      throw error
    }
    var accepted = false
    var rejectedInput = false
    defer {
      // Rejected input did not fail the persistent writer.
      if !accepted && !rejectedInput {
        savedStats.appendFailures += 1
        savedStats.inputLevel.invalidate()
      }
    }
    guard !closed else { throw ProbeError.capture("system audio writer is closed") }
    guard sample.isValid, sample.numSamples > 0,
      let description = sample.formatDescription,
      let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(description)?.pointee
    else {
      rejectedInput = true
      throw CaptureInputFault.invalidFormat
    }
    let format = AVAudioFormat(cmAudioFormatDescription: description)
    // A new, owned binding can have a different hardware format. The normalizer
    // drains its old converter at an epoch boundary and stores every epoch as
    // 16 kHz mono. A format change inside one live binding remains rejected.
    let newBinding = self.sourceEpoch.map({ sourceEpoch > $0 }) == true
    if let sourceFormat, !sourceFormat.isEqual(format), !newBinding {
      rejectedInput = true
      throw SystemAppendError.formatChanged
    }
    do {
      try segments.enqueue(
        sample, observation: observation, sourceEpoch: sourceEpoch, continuesQuiet: continuesQuiet)
    } catch let fault as CaptureInputFault {
      rejectedInput = true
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
  }

  func finish(allowUnreceivedAudio: Bool = false) async throws {
    try lock.withLock {
      try requireWritable()
      if closed {
        if let finishFailure { throw ProbeError.capture(finishFailure) }
        return
      }
      if savedStats.frames == 0 && !allowUnreceivedAudio {
        throw ProbeError.capture("no system audio samples were received")
      }
      closed = true
    }
    do { try segments.finish() } catch {
      lock.withLock { finishFailure = String(describing: error) }
      throw error
    }
  }
}
