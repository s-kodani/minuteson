import Foundation
import XCTest

@testable import MONMacOSCapture

/// `LevelLineWriter` の出力先を一時ファイルにして、書かれた行を読み戻す。
final class LevelLineCapture {
  let url: URL
  let writer: LevelLineWriter
  private let descriptor: Int32

  init(
    lineLimit: Int = LevelLineWriter.lineLimit,
    diagnostic: @escaping @Sendable (String) -> Void = { _ in }
  ) throws {
    url = FileManager.default.temporaryDirectory.appendingPathComponent(
      "mon-level-lines-\(UUID().uuidString)")
    descriptor = open(url.path, O_WRONLY | O_CREAT | O_EXCL, 0o600)
    guard descriptor >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
    writer = LevelLineWriter(
      descriptor: descriptor, lineLimit: lineLimit, diagnostic: diagnostic)
  }

  deinit {
    close(descriptor)
    try? FileManager.default.removeItem(at: url)
  }

  /// 書かれた行（改行を含む）。
  func lines() throws -> [Data] {
    let data = try Data(contentsOf: url)
    var result: [Data] = []
    var start = data.startIndex
    while let end = data[start...].firstIndex(of: 0x0A) {
      result.append(data[start...end])
      start = data.index(after: end)
    }
    XCTAssertEqual(start, data.endIndex, "every line ends with a newline")
    return result
  }

  func objects() throws -> [[String: Any]] {
    try lines().map {
      try XCTUnwrap(JSONSerialization.jsonObject(with: $0) as? [String: Any])
    }
  }
}

/// 保存先に使える、正規化済みで自分だけが読み書きできる一時ディレクトリ。
func canonicalTemporaryDirectory() throws -> URL {
  let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
  try FileManager.default.createDirectory(
    at: root, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  let path = try XCTUnwrap(realpath(root.path, nil))
  defer { free(path) }
  return URL(fileURLWithPath: String(cString: path), isDirectory: true)
}
