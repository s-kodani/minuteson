import Foundation
import MONCaptureCore

/// One bounded timer owns telemetry IO and revisions. Native reconfiguration
/// may wait for Bluetooth on the control thread; it must not age the other
/// input's live status. Every tick reads the actual policies, never old reports.
/// 入力レベルは標準出力へ 1 行ずつ書く（`LevelLineWriter`）。`input-status.json` などの
/// 状態は従来どおり `output` のファイルへ書く。
final class CaptureTelemetryPublisher: @unchecked Sendable {
  /// 波形は 100 ms ごとに受信側へ届く値で、遅れると画面が止まって見える。
  private let queue = DispatchQueue(label: "app.mon.capture.telemetry", qos: .userInteractive)
  private let key = DispatchSpecificKey<UInt8>()
  private var timer: DispatchSourceTimer?
  private var stopped = false
  private var revision: Int64 = 0
  /// 状態ファイルは、変化したときと heartbeat（500 ms）だけ書く。レベル行は 100 ms ごとに出す。
  private var statusGate = PublicationGate<InputStatusReport.Content>()
  private let output: URL
  private let levels: LevelLineWriter
  private let owner: String
  private let publishesStatus: Bool
  private let snapshots: @Sendable () -> (TrackStats, TrackStats)
  private let journal: @Sendable () -> Void
  /// 合成処理が写し取り済みの波形区間。DSP の処理を待たずに返すこと。
  private let waveform: @Sendable () -> MonWaveformSnapshot?
  /// 公開済みの WAV の確定記録の数。単一 WAV の録音でないときは nil（行に鍵を出さない）。
  private let checkpoints: @Sendable () -> UInt32?

  init(
    output: URL, levels: LevelLineWriter, owner: String, publishesStatus: Bool,
    snapshots: @escaping @Sendable () -> (TrackStats, TrackStats),
    journal: @escaping @Sendable () -> Void = {},
    waveform: @escaping @Sendable () -> MonWaveformSnapshot? = { nil },
    checkpoints: @escaping @Sendable () -> UInt32? = { nil }
  ) {
    self.output = output
    self.levels = levels
    self.owner = owner
    self.publishesStatus = publishesStatus
    self.snapshots = snapshots
    self.journal = journal
    self.waveform = waveform
    self.checkpoints = checkpoints
    queue.setSpecific(key: key, value: 1)
  }

  func start() {
    queue.sync {
      guard !stopped, timer == nil else { return }
      publish()
      let source = DispatchSource.makeTimerSource(queue: queue)
      source.schedule(deadline: .now(), repeating: .milliseconds(100), leeway: .milliseconds(10))
      source.setEventHandler { [weak self] in self?.publish() }
      timer = source
      source.resume()
    }
  }

  /// Drains the sole publication owner before session cleanup removes leaves.
  /// DispatchSource coalesces timer ticks; slow IO cannot queue unlimited jobs.
  func stop() {
    let cancel = {
      self.stopped = true
      self.timer?.setEventHandler {}
      self.timer?.cancel()
      self.timer = nil
      self.levels.close()
    }
    if DispatchQueue.getSpecific(key: key) != nil { cancel() } else { queue.sync(execute: cancel) }
  }

  deinit { stop() }

  private func publish() {
    guard !stopped, revision < Int64(InputEventHistory.safe) else { return }
    revision += 1
    let (microphone, system) = snapshots()
    let monotonic = DispatchTime.now().uptimeNanoseconds
    if publishesStatus, let status = microphone.microphoneRecovery,
      let history = microphone.inputEventHistory
    {
      let report = InputStatusReport(
        ownerId: owner, revision: revision, microphone: status,
        system: system.systemRecovery, microphoneHistory: history,
        systemHistory: system.inputEventHistory)
      if statusGate.shouldPublish(report.content, at: monotonic),
        (try? report.publish(to: output)) != nil
      {
        statusGate.published(report.content, at: monotonic)
      }
    }
    journal()
    let bins = waveform()
    // 合成処理の時刻と同じ時計で、経過時間と無音の新しさを測る。
    let now = PCMInputLevel.nowNanoseconds()
    var systemLevel = system.inputLevel.snapshot(at: now)
    if let now {
      systemLevel = InputLevelTrack.system(
        systemLevel, snapshot: bins, nowNanoseconds: now,
        connected: system.systemRecovery?.state == "connected")
    }
    levels.publish(
      InputLevelReport(
        ownerId: owner, revision: revision,
        microphone: microphone.inputLevel.snapshot(at: now), system: systemLevel,
        waveform: now.flatMap { now in
          bins.flatMap { WaveformReport.make($0, nowNanoseconds: now) }
        },
        checkpoints: checkpoints()
      ))
  }
}
