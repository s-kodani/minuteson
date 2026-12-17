import Dispatch
import Foundation

/// 取得から保存までの各キューの QoS（優先度）を 1 か所で決める。
///
/// 根拠（Apple の `sys/qos.h` と GCD の文書）: QoS を指定しないキューは `default` で動き、
/// CPU が混み合うと `user-interactive`・`user-initiated` の仕事より後回しになる。Core Audio の
/// IOProc ブロックは HAL が決まった周期で呼ぶため、ここから先の配送・変換・合成が遅れると
/// 入力の波形が左へずれる、PCM が溜まる、といった遅延として現れる。
/// - `user-interactive`: 「近い（ほぼ今の）完了が要求され、競合時も CPU と I/O の帯域をほぼ
///   使い切って動く」クラス。大きな仕事には向かない（省電力でない）と文書にあるため、1 パケット
///   （数 ms〜数十 ms 分）あたりの短い仕事である配送・変換・合成だけに使う。
/// - `user-initiated`: 「ユーザーが結果を待っている」短い仕事のクラス。約 4 秒ぶんの書込みと
///   同期（数十 ms）は短く、録音の継続を止めるため、`default` より上のこのクラスにする。
///   `user-interactive` にしないのは、同期の待ちが配送・変換を押しのけないようにするため。
enum CaptureQueue {
  /// IOProc の直後の受け渡し（`tap-io`・`tap-delivery`・ScreenCaptureKit の受信）。
  static let delivery: DispatchQoS = .userInteractive
  /// 変換（変換器）と共通 WAV ミキサー（合成）。
  static let conversion: DispatchQoS = .userInteractive
  /// 確定する単位（約 4 秒）の書込み・同期・読戻し。
  static let storage: DispatchQoS = .userInitiated

  private static let lock = NSLock()
  nonisolated(unsafe) private static var registry: [String: DispatchQoS.QoSClass] = [:]

  /// ラベル付きのキューを作り、指定した QoS を記録する（テストが指定の取りこぼしを検出する）。
  static func make(label: String, qos: DispatchQoS) -> DispatchQueue {
    lock.withLock { registry[label] = qos.qosClass }
    return DispatchQueue(label: label, qos: qos)
  }

  static func registeredQoS(_ label: String) -> DispatchQoS.QoSClass? {
    lock.withLock { registry[label] }
  }
}
