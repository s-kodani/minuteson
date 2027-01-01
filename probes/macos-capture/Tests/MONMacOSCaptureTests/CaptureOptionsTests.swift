import Foundation
import XCTest

@testable import MONMacOSCapture

final class CaptureOptionsTests: XCTestCase {
  private let output = ["--output", "/tmp/mon-capture-options-test"]
  private let controlled = ["--stop-on-file", "--parent-pid", "1234"]
  private let recording = [
    "--until-stopped", "--input-level-owner", "735027d4-a03e-43d3-830a-21e767dfaf88",
    "--capture-format", "wav-v1",
  ]

  func testCaptureClockRecoveryIsOnlyEnabledForOwnedOrdinaryConfirmedSCStreamRecording() throws {
    let owner = "735027d4-a03e-43d3-830a-21e767dfaf88"
    let base = output + controlled + recording
    XCTAssertTrue(try Options.parse(base).recoversCaptureClock)
    XCTAssertFalse(try Options.parse(output).recoversCaptureClock)
    // 録音は共通 WAV にだけ保存する。所有者や形式のない起動は受け付けない。
    for missing in [
      ["--until-stopped"], ["--until-stopped", "--input-level-owner", owner],
      ["--until-stopped", "--capture-format", "wav-v1"],
    ] {
      XCTAssertThrowsError(try Options.parse(output + controlled + missing))
    }
    XCTAssertFalse(
      try Options.parse(output + controlled + ["--duration", "5", "--input-level-owner", owner])
        .recoversCaptureClock)
    // Capture-test flags are checked elsewhere for their inherited lease. Here
    // inspect the same eligibility property without opening a file or device.
    var test = try Options.parse(base)
    test.captureTestOwner = owner
    XCTAssertFalse(test.recoversCaptureClock)
  }

  func testTestRunnerFlagsRemainUnknownCaptureArguments() {
    for arguments in [
      ["--test-bundle-path", "/tmp/mon-test-bundle"],
      ["--testing-library", "swift-testing"],
    ] {
      XCTAssertThrowsError(try Options.parse(output + arguments))
    }
  }

  func testSingletonFlagsRejectDuplicateValuesInsteadOfSilentlyReplacingThem() {
    for arguments in [
      output,
      ["--duration", "1", "--duration", "2"],
      ["--backend", "coreaudio", "--backend", "screencapturekit"],
      ["--scenario", "first", "--scenario", "second"],
      ["--stop-on-file", "--stop-on-file"],
      ["--stop-on-file", "--parent-pid", "123", "--parent-pid", "456"],
    ] {
      XCTAssertThrowsError(try Options.parse(output + arguments))
    }
  }

  func testDefaultAndExplicitProbeDurationRemainBounded() throws {
    let startedAt = ContinuousClock.now
    for (arguments, seconds) in [([], 30.0), (["--duration", "14400"], 14400.0)] {
      let options = try Options.parse(output + arguments)
      XCTAssertEqual(options.duration, seconds)
      XCTAssertFalse(options.stopOnFile)
      XCTAssertTrue(
        options.shouldContinueRecording(
          startedAt: startedAt, now: startedAt.advanced(by: .seconds(seconds - 1)),
          stopRequested: false, parentExited: false))
      XCTAssertFalse(
        options.shouldContinueRecording(
          startedAt: startedAt, now: startedAt.advanced(by: .seconds(seconds)),
          stopRequested: false, parentExited: false))
    }
  }

  func testBoundedFileStopStillHonorsDeadlineStopAndParentExit() throws {
    let options = try Options.parse(output + controlled + ["--duration", "900"])
    let startedAt = ContinuousClock.now
    XCTAssertEqual(options.duration, 900)
    XCTAssertTrue(options.stopOnFile)
    XCTAssertEqual(options.parentPID, 1234)
    for (seconds, stop, exited, expected) in [
      (899, false, false, true), (900, false, false, false),
      (1, true, false, false), (1, false, true, false), (1, true, true, false),
    ] {
      XCTAssertEqual(
        options.shouldContinueRecording(
          startedAt: startedAt, now: startedAt.advanced(by: .seconds(seconds)),
          stopRequested: stop, parentExited: exited), expected)
    }
  }

  func testUntilStoppedContinuesBeyondFourHoursButStopsOnEitherControl() throws {
    let options = try Options.parse(output + controlled + recording)
    XCTAssertNil(options.duration)
    XCTAssertTrue(options.stopOnFile)
    XCTAssertEqual(options.parentPID, 1234)
    let startedAt = ContinuousClock.now
    for seconds in [0, 14400, 14401, 28800, 172800] {
      let now = startedAt.advanced(by: .seconds(seconds))
      XCTAssertTrue(
        options.shouldContinueRecording(
          startedAt: startedAt, now: now, stopRequested: false, parentExited: false))
      for (stop, exited) in [(true, false), (false, true), (true, true)] {
        XCTAssertFalse(
          options.shouldContinueRecording(
            startedAt: startedAt, now: now, stopRequested: stop, parentExited: exited))
      }
    }
  }

  func testUntilStoppedRequiresBothControlsAndRejectsDurationInEitherOrder() {
    // 1 つのリテラルに + を並べると型推論が終わらないので、録音の引数の前後に足す分だけを並べる。
    let cases: [(before: [String], after: [String])] = [
      ([], []), ([], ["--stop-on-file"]),
      ([], ["--parent-pid", "1234"]),
      (controlled, ["--duration", "30"]),
      (["--duration", "30"], controlled),
      (["--stop-on-file", "--parent-pid", "0"], []),
      (["--stop-on-file", "--parent-pid", "-1"], []),
    ]
    for (before, after) in cases {
      let arguments: [String] = output + before + recording + after
      XCTAssertThrowsError(try Options.parse(arguments))
    }
  }

  func testProbeDurationAndCaptureSelectionValidationRemainStrict() {
    for value in ["0", "-1", "14401", "nan", "inf", "-inf", "invalid"] {
      XCTAssertThrowsError(try Options.parse(output + ["--duration", value]))
    }
    XCTAssertThrowsError(try Options.parse(output + ["--parent-pid", "1234"]))
  }

  func testRemovedApplicationSelectionArgumentsAreRejectedAsUnknown() {
    for (arguments, unknown) in [
      (["--mode", "system"], "--mode"), (["--mode", "application"], "--mode"),
      (["--pid", "1234"], "--pid"), (["--application-identity", "{}"], "--application-identity"),
      (["--list-capture-applications"], "--list-capture-applications"),
      (["--list-apps"], "--list-apps"), (["--list-audio-processes"], "--list-audio-processes"),
    ] as [([String], String)] {
      let all: [String] = output + controlled + recording + arguments
      XCTAssertThrowsError(try Options.parse(all)) { error in
        XCTAssertEqual(String(describing: error), "unknown argument: \(unknown)")
      }
    }
  }

  func testMicrophoneUIDRemainsOneBoundedArgumentAndDoesNotChangeStopControls() throws {
    let uid = "USB input/名前 with spaces"
    let selected = try Options.parse(
      output + controlled + recording + ["--microphone-uid", uid])
    XCTAssertEqual(selected.microphoneUID, uid)
    XCTAssertNil(selected.duration)
    XCTAssertEqual(selected.parentPID, 1234)
    XCTAssertNil(try Options.parse(output).microphoneUID)
    for arguments in [
      ["--microphone-uid"], ["--microphone-uid", ""], ["--microphone-uid", "a\nb"],
      ["--microphone-uid", String(repeating: "x", count: 1025)],
      ["--microphone-uid", uid, "--microphone-uid", uid],
    ] {
      XCTAssertThrowsError(try Options.parse(output + arguments))
    }
  }

  func testAudioOnlyOwnedRecordingAndFiveSecondTestUseSharedRecoveryWithoutScreenFallback() throws {
    let owner = "735027d4-a03e-43d3-830a-21e767dfaf88"
    let base =
      output + controlled + ["--backend", "coreaudio", "--capture-format", "wav-v1"]
    let recording = try Options.parse(base + ["--until-stopped", "--input-level-owner", owner])
    XCTAssertEqual(recording.backend, "coreaudio")
    XCTAssertTrue(recording.recoversInputs)
    XCTAssertTrue(recording.recoversCaptureClock)
    let test = try Options.parse(
      base + ["--microphone-uid", "fixed-mic", "--five-second-test", owner])
    XCTAssertEqual(test.backend, "coreaudio")
    XCTAssertFalse(test.recoversCaptureClock)
    XCTAssertEqual(test.duration, 5)
  }
}
