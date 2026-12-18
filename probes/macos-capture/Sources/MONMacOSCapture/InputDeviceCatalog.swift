import AVFoundation
import CoreAudio
import Foundation

/// マイクの機器一覧と権限の、保持した読み取り結果。
///
/// 制御ループ（100 ms ごと）が毎回 `InputDevices.live()` を呼ぶと、全機器の列挙と TCC への
/// 同期 XPC（平均 17 ms の待ち）が 10 回/秒になる。機器の追加・削除・既定入力の変更は HAL の
/// プロパティリスナーで検出して作り直し、リスナーを取りこぼしても `heartbeatNanoseconds`
/// （1 秒）以内に作り直す。権限（TCC に変更通知はない）も同じ heartbeat で読み直す。
/// リスナーを登録できない場合は保持せず、毎回読む（従来と同じ）。
final class InputDeviceCatalog: @unchecked Sendable {
  static let heartbeatNanoseconds: UInt64 = 1_000_000_000
  static let shared = InputDeviceCatalog()

  private let lock = NSLock()
  private let readDevices: @Sendable () throws -> CaptureInputDevices
  private let readPermission: @Sendable () -> AVAuthorizationStatus
  private let now: @Sendable () -> UInt64
  private var listening = false
  private var devicesCache: (value: CaptureInputDevices, at: UInt64)?
  private var permissionCache: (value: AVAuthorizationStatus, at: UInt64)?
  private(set) var deviceReads = 0
  private(set) var permissionReads = 0

  /// `observe` は、機器の変化の通知を `invalidate` へ結ぶ。登録できたら true。
  init(
    readDevices: @escaping @Sendable () throws -> CaptureInputDevices = {
      try InputDevices.live()
    },
    readPermission: @escaping @Sendable () -> AVAuthorizationStatus = {
      AVCaptureDevice.authorizationStatus(for: .audio)
    },
    now: @escaping @Sendable () -> UInt64 = { DispatchTime.now().uptimeNanoseconds },
    observe: ((@escaping @Sendable () -> Void) -> Bool)? = nil
  ) {
    self.readDevices = readDevices
    self.readPermission = readPermission
    self.now = now
    let register = observe ?? InputDeviceCatalog.observeHardware
    listening = register { [weak self] in self?.invalidate() }
  }

  func invalidate() {
    lock.withLock { devicesCache = nil }
  }

  func devices() throws -> CaptureInputDevices {
    let at = now()
    if let value = lock.withLock({ () -> CaptureInputDevices? in
      guard listening, let cache = devicesCache, at &- cache.at < Self.heartbeatNanoseconds
      else { return nil }
      return cache.value
    }) {
      return value
    }
    lock.withLock { deviceReads += 1 }
    let value = try readDevices()
    lock.withLock { devicesCache = (value, at) }
    return value
  }

  /// 権限の状態。開始時の確認（要求の直後の読み直しを含む）には使わず、制御ループの heartbeat
  /// だけが使う。
  func permission() -> AVAuthorizationStatus {
    let at = now()
    if let value = lock.withLock({ () -> AVAuthorizationStatus? in
      guard let cache = permissionCache, at &- cache.at < Self.heartbeatNanoseconds else {
        return nil
      }
      return cache.value
    }) {
      return value
    }
    lock.withLock { permissionReads += 1 }
    let value = readPermission()
    lock.withLock { permissionCache = (value, at) }
    return value
  }

  private static let listenerQueue = DispatchQueue(label: "app.mon.capture.input-devices")

  private static func observeHardware(_ changed: @escaping @Sendable () -> Void) -> Bool {
    let system = AudioObjectID(kAudioObjectSystemObject)
    var registered = true
    for selector in [kAudioHardwarePropertyDevices, kAudioHardwarePropertyDefaultInputDevice] {
      var address = AudioObjectPropertyAddress(
        mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain)
      let status = AudioObjectAddPropertyListenerBlock(
        system, &address, listenerQueue, { _, _ in changed() })
      if status != noErr { registered = false }
    }
    return registered
  }
}
