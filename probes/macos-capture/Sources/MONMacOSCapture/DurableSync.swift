import Darwin
import Foundation

/// 保存済みの範囲が電源断でも残るための同期。
///
/// `fsync(2)` はデータをドライブへ渡すだけで、ドライブが実際に書き込む前に電源が切れると、
/// 新しい書込みだけが残って古い書込みが失われる並べ替えが起こりうる（`man 2 fsync`）。
/// Apple はこれが必要なアプリに `fcntl(F_FULLFSYNC)` を勧めている（ドライブに内部バッファの
/// 書き出しを要求し、同じ装置で先に同期した内容を含めて永続化してから戻る。`man 2 fcntl`）。
/// F_FULLFSYNC が使えない（ファイルシステムが未対応など）または失敗したときは、`fsync` に戻す。
/// `fsync` も失敗した場合だけエラーにする。
enum DurableSync {
  struct Operations: Sendable {
    var full: @Sendable (Int32) -> Int32 = { fcntl($0, F_FULLFSYNC) }
    var plain: @Sendable (Int32) -> Int32 = { fsync($0) }
  }

  struct Counters: Equatable, Sendable {
    var full = 0
    var fellBack = 0
  }

  private static let lock = NSLock()
  nonisolated(unsafe) private static var operations = Operations()
  nonisolated(unsafe) private static var counters = Counters()
  nonisolated(unsafe) private static var reported = false

  static var snapshot: Counters { lock.withLock { counters } }

  /// テストが呼び出しを置き換える。終わったら戻す。
  static func withOperations<T>(_ replacement: Operations, _ body: () throws -> T) rethrows -> T {
    let previous = lock.withLock { () -> Operations in
      defer { operations = replacement }
      return operations
    }
    defer { lock.withLock { operations = previous } }
    return try body()
  }

  static func resetForTesting() {
    lock.withLock {
      counters = Counters()
      reported = false
    }
  }

  /// `descriptor`（ファイルまたはディレクトリ）の内容を永続化する。
  static func sync(_ descriptor: Int32) throws {
    let current = lock.withLock { operations }
    if current.full(descriptor) == 0 {
      lock.withLock { counters.full += 1 }
      return
    }
    let reason = errno
    let announce = lock.withLock { () -> Bool in
      counters.fellBack += 1
      defer { reported = true }
      return !reported
    }
    // 初回だけ、F_FULLFSYNC が使えず fsync に戻ったことを診断に残す。
    if announce {
      FileHandle.standardError.write(
        Data(
          "mon_capture_sync: F_FULLFSYNC failed (\(String(cString: strerror(reason)))); using fsync\n"
            .utf8))
    }
    guard current.plain(descriptor) == 0 else {
      throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
    }
  }
}
