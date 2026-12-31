import Darwin
import Foundation

/// 入力レベル（`InputLevelReport`）を標準出力へ JSON Lines として書く。
/// 呼び出しは telemetry の DispatchQueue だけから行う（制御・IO のスレッドでは待たない）。
/// 受信側（アプリ）が遅れても書き込みで待たないよう、パイプは非同期（O_NONBLOCK）にする。
/// 書けなかった分は溜めず、次の周期で作り直した最新の 1 行だけを書く。ただし 1 行の途中まで
/// 書いた場合は、行を壊さないよう残りだけを先に書き終える。
final class LevelLineWriter: @unchecked Sendable {
  /// 1 行は改行を含めてこの値未満。受信側（`LevelFeed`）の上限と同じ。
  static let lineLimit = CaptureCore.maximumLevelLineBytes
  struct Oversized: Error {}

  private let descriptor: Int32
  private let limit: Int
  private let diagnostic: @Sendable (String) -> Void
  private let restoredFlags: Int32?
  /// telemetry キューだけが読み書きする。
  private var remainder = Data()
  private var warnedOversized = false
  private var stoppedFlag = false
  private let lock = NSLock()

  var stopped: Bool { lock.withLock { stoppedFlag } }

  static func standardOutput() -> LevelLineWriter { LevelLineWriter(descriptor: STDOUT_FILENO) }

  /// `SIGPIPE` を無視し、受信側が閉じても録音を止めず `EPIPE` として扱う。
  init(
    descriptor: Int32, lineLimit: Int = LevelLineWriter.lineLimit,
    diagnostic: @escaping @Sendable (String) -> Void = {
      FileHandle.standardError.write(Data(($0 + "\n").utf8))
    }
  ) {
    signal(SIGPIPE, SIG_IGN)
    self.descriptor = descriptor
    limit = lineLimit
    self.diagnostic = diagnostic
    // 端末やファイルの記述子は親と共有される場合があるため、パイプとソケットだけ変える。
    var info = stat()
    let flags = fcntl(descriptor, F_GETFL)
    if fstat(descriptor, &info) == 0,
      info.st_mode & S_IFMT == S_IFIFO
        || info.st_mode & S_IFMT == S_IFSOCK, flags >= 0, flags & O_NONBLOCK == 0,
      fcntl(descriptor, F_SETFL, flags | O_NONBLOCK) == 0
    {
      restoredFlags = flags
    } else {
      restoredFlags = nil
    }
  }

  /// 録音の最後に標準出力の `print` が待てるよう、変えた記述子の状態を戻す。
  func close() {
    if let restoredFlags { _ = fcntl(descriptor, F_SETFL, restoredFlags) }
  }

  /// telemetry キューから呼ぶ。書けない周期は黙って次へ送る。
  func publish(_ report: InputLevelReport) {
    guard !stopped else { return }
    guard flushRemainder() else { return }
    let line: Data
    do { line = try report.line(limit: limit) } catch is Oversized {
      if !warnedOversized {
        warnedOversized = true
        diagnostic("mon_capture_levels: oversized")
      }
      return
    } catch {
      return
    }
    remainder = line
    // 1 バイトも書けなかった行は残さない。次の周期で作り直した最新の行だけを書く。
    if !flushRemainder(), remainder.count == line.count { remainder.removeAll() }
  }

  /// 残りをすべて書けたら true。パイプが一杯なら false で残す。失敗なら以後の出力をやめる。
  private func flushRemainder() -> Bool {
    while !remainder.isEmpty {
      let count = remainder.withUnsafeBytes { Darwin.write(descriptor, $0.baseAddress, $0.count) }
      if count > 0 {
        remainder.removeFirst(count)
      } else if count < 0, errno == EINTR {
        continue
      } else if count < 0, errno == EAGAIN || errno == EWOULDBLOCK {
        return false
      } else {
        let code = count < 0 ? errno : EIO
        lock.withLock { stoppedFlag = true }
        remainder.removeAll()
        diagnostic(
          "mon_capture_telemetry: level output stopped: \(String(cString: strerror(code)))")
        return false
      }
    }
    return true
  }
}
