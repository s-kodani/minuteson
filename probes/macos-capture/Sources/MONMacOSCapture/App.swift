import AVFoundation
import AudioToolbox
import CoreMedia
import Darwin
import Foundation

/// The executable owns @main; importing the core must not import a C entry
/// point into an optimized test runner. Preserve async-main actor isolation.
public enum CaptureCommand {
  @MainActor
  public static func run() async {
    do {
      let arguments = Array(CommandLine.arguments.dropFirst())
      if arguments.first == "--import-audio" {
        try await AudioImporter.command(arguments)
        return
      }
      if arguments == ["--list-input-devices"] {
        let data = try JSONEncoder().encode(InputDevices.live())
        guard data.count <= 256 * 1024 else {
          throw ProbeError.capture("input device report is too large")
        }
        print(String(decoding: data, as: UTF8.self))
        return
      }
      let options = try Options.parse(arguments)
      try await CaptureSession.run(options)
    } catch ProbeError.help {
      print(usage)
    } catch {
      FileHandle.standardError.write(Data("error: \(error)\n".utf8))
      FileHandle.standardError.write(Data(usage.utf8))
      Foundation.exit(2)
    }
  }

  private static let usage = """
    Usage: mon-macos-capture --list-input-devices
           mon-macos-capture --output <directory> [--duration <seconds>]
             [--scenario <id>] [--backend screencapturekit|coreaudio] [--stop-on-file]
             [--parent-pid <pid>] [--until-stopped] [--microphone-uid <stable-device-uid>]
             [--input-level-owner <session-uuid>]
             [--five-second-test <test-uuid>]
             [--capture-test-lease-fd <inherited-descriptor>]
             [--capture-format wav-v1]
    --until-stopped requires --stop-on-file and --parent-pid, without --duration.
    --five-second-test requires --stop-on-file, --parent-pid and --microphone-uid.
    Its shared 5-second capture window opens only after both inputs initialize.
    A supplied capture-test lease must be inherited, private, locked and bound to that test's output.
    wav-v1 requires an owned recording or five-second test. Ordinary recordings write recording.wav;
    five-second tests write separate microphone.wav and system.wav after permissions are granted.
    --until-stopped and --five-second-test require --capture-format wav-v1.
    --duration measurement probes write microphone.caf and system.caf.
    """
}
