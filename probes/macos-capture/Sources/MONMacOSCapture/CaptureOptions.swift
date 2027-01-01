import AVFoundation
import AudioToolbox
import CoreAudio
import CoreMedia
import Darwin
import Foundation
import ScreenCaptureKit

struct Options {
  let output: URL
  let duration: TimeInterval?
  let scenario: String
  let backend: String
  let stopOnFile: Bool
  let parentPID: pid_t?
  var microphoneUID: String? = nil
  var inputLevelOwner: String? = nil
  var publishesInputStatus: Bool {
    duration == nil && captureTestOwner == nil && inputLevelOwner != nil
  }
  var recoversInputs: Bool { duration == nil && captureTestOwner == nil }
  var recoversCaptureClock: Bool { publishesInputStatus }
  // Creating the tap aggregate may notify existing microphone engines. A
  // private test opens no save window until both explicitly requested inputs
  // are ready, so prepare its tap before activating the microphone.
  var startsSystemBeforeMicrophone: Bool { captureTestOwner != nil && backend == "coreaudio" }
  var captureTestOwner: String? = nil
  var captureTestLeaseFD: Int32? = nil
  var captureFormat: String? = nil
  var generationLease = false
  var writesWav: Bool { captureFormat == "wav-v1" }

  static func parse(_ arguments: [String]) throws -> Self {
    var output: URL?
    var duration: TimeInterval = 30
    var durationSpecified = false
    var untilStopped = false
    var scenario = "manual"
    var backend = "screencapturekit"
    var stopOnFile = false
    var parentPID: pid_t?
    var microphoneUID: String?
    var inputLevelOwner: String?
    var captureTestOwner: String?
    var captureTestLeaseFD: Int32?
    var captureFormat: String?
    var generationLease = false
    var seen = Set<String>()
    var index = 0
    while index < arguments.count {
      let argument = arguments[index]
      if !seen.insert(argument).inserted {
        throw ProbeError.usage("duplicate argument: \(argument)")
      }
      switch argument {
      case "--generation-lease":
        generationLease = true
      case "--capture-format":
        index += 1
        guard index < arguments.count, arguments[index] == "wav-v1" else {
          throw ProbeError.usage("unsupported capture format; expected wav-v1")
        }
        captureFormat = arguments[index]
      case "--output":
        index += 1
        guard index < arguments.count else { throw ProbeError.usage("--output requires a path") }
        output = URL(fileURLWithPath: arguments[index], isDirectory: true)
      case "--duration":
        index += 1
        guard index < arguments.count, let value = Double(arguments[index]), value > 0,
          value <= 14_400
        else {
          throw ProbeError.usage("--duration must be in (0, 14400]")
        }
        duration = value
        durationSpecified = true
      case "--scenario":
        index += 1
        guard index < arguments.count, !arguments[index].isEmpty else {
          throw ProbeError.usage("--scenario requires an ID")
        }
        scenario = arguments[index]
      case "--backend":
        index += 1
        guard index < arguments.count,
          ["screencapturekit", "coreaudio"].contains(arguments[index])
        else {
          throw ProbeError.usage("--backend must be screencapturekit or coreaudio")
        }
        backend = arguments[index]
      case "--microphone-uid":
        index += 1
        guard index < arguments.count, microphoneUID == nil,
          InputDevices.validUID(arguments[index])
        else { throw ProbeError.usage("--microphone-uid requires one valid device UID") }
        microphoneUID = arguments[index]
      case "--stop-on-file":
        stopOnFile = true
      case "--input-level-owner":
        index += 1
        guard index < arguments.count, inputLevelOwner == nil,
          InputLevelReport.validOwner(arguments[index])
        else { throw ProbeError.usage("--input-level-owner requires one canonical UUID v4") }
        inputLevelOwner = arguments[index]
      case "--five-second-test":
        index += 1
        guard index < arguments.count, captureTestOwner == nil,
          InputLevelReport.validOwner(arguments[index])
        else { throw ProbeError.usage("--five-second-test requires one canonical UUID v4") }
        captureTestOwner = arguments[index]
      case "--capture-test-lease-fd":
        index += 1
        guard index < arguments.count, captureTestLeaseFD == nil,
          let descriptor = Int32(arguments[index]), descriptor >= 3,
          String(descriptor) == arguments[index]
        else { throw ProbeError.usage("--capture-test-lease-fd requires one descriptor >= 3") }
        captureTestLeaseFD = descriptor
      case "--until-stopped":
        untilStopped = true
      case "--parent-pid":
        index += 1
        guard index < arguments.count, let value = pid_t(arguments[index]), value > 0 else {
          throw ProbeError.usage("--parent-pid must be a positive process ID")
        }
        parentPID = value
      case "--help", "-h":
        throw ProbeError.help
      default:
        throw ProbeError.usage("unknown argument: \(arguments[index])")
      }
      index += 1
    }
    guard let output else { throw ProbeError.usage("--output is required") }
    if parentPID != nil && !stopOnFile {
      throw ProbeError.usage("--parent-pid requires --stop-on-file")
    }
    if untilStopped && (!stopOnFile || parentPID == nil || durationSpecified) {
      throw ProbeError.usage(
        "--until-stopped requires --stop-on-file and --parent-pid, without --duration")
    }
    if inputLevelOwner != nil && (!stopOnFile || parentPID == nil) {
      throw ProbeError.usage("input levels require stop control and a parent PID")
    }
    if let captureTestOwner {
      guard stopOnFile, parentPID != nil, microphoneUID != nil,
        !durationSpecified, !untilStopped, inputLevelOwner == nil
      else {
        throw ProbeError.usage(
          "five-second test requires stop control, parent PID and microphone UID; duration, until-stopped and input-level-owner are not accepted"
        )
      }
      duration = 5
      inputLevelOwner = captureTestOwner
    }
    if captureTestLeaseFD != nil && captureTestOwner == nil {
      throw ProbeError.usage("an inherited test lease is only valid for a five-second test")
    }
    if captureFormat != nil {
      guard inputLevelOwner != nil, untilStopped || captureTestOwner != nil else {
        throw ProbeError.usage("wav-v1 requires an owned recording or five-second test")
      }
    }
    // 録音と 5 秒テストは共通 WAV だけに保存する。CAF は `--duration` の計測だけが使う。
    if (untilStopped || captureTestOwner != nil) && captureFormat == nil {
      throw ProbeError.usage(
        "--until-stopped and --five-second-test require --capture-format wav-v1")
    }
    if generationLease && (!untilStopped || inputLevelOwner == nil || captureFormat != "wav-v1") {
      throw ProbeError.usage("録音世代の書込み権には録音セッションが必要です")
    }
    return Self(
      // Foundation rewrites /private/tmp and /private/var into symlink aliases
      // even when the native owner supplied a canonical path. Ordinary owned
      // recordings retain that path for descriptor-relative journal pinning.
      // Bounded measurement probes keep their existing path contract.
      output: captureFormat == "wav-v1" ? output : output.standardizedFileURL,
      duration: untilStopped ? nil : duration,
      scenario: scenario,
      backend: backend, stopOnFile: stopOnFile,
      parentPID: parentPID, microphoneUID: microphoneUID,
      inputLevelOwner: inputLevelOwner, captureTestOwner: captureTestOwner,
      captureTestLeaseFD: captureTestLeaseFD, captureFormat: captureFormat,
      generationLease: generationLease)
  }

  func shouldContinueRecording(
    startedAt: ContinuousClock.Instant, now: ContinuousClock.Instant,
    stopRequested: Bool, parentExited: Bool
  ) -> Bool {
    !stopRequested && !parentExited
      && (duration.map { now < startedAt.advanced(by: .seconds($0)) } ?? true)
  }
}

enum ProbeError: Error, CustomStringConvertible {
  case help
  case usage(String)
  case permission(String)
  case capture(String)

  var description: String {
    switch self {
    case .help: return ""
    case .usage(let message), .permission(let message), .capture(let message): return message
    }
  }
}
