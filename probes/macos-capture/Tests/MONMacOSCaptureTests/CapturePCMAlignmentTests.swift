import XCTest

@testable import MONMacOSCapture

final class CapturePCMAlignmentTests: XCTestCase {
  func testLatePacketsKeepOneOffsetAndRealGapsAndNewBindingReset() throws {
    var alignment = CapturePCMAlignment()
    let first = try alignment.map(
      start: 1000, duration: 100, frames: 10, sourceEpoch: 1, emittedThrough: nil)
    XCTAssertEqual(first.start, 1000)
    let late = try alignment.map(
      start: 500, duration: 100, frames: 10, sourceEpoch: 1, emittedThrough: 1100)
    XCTAssertEqual(late.start, 1100)
    XCTAssertEqual(late.end, 1200)
    let next = try alignment.map(
      start: 600, duration: 100, frames: 10, sourceEpoch: 1, emittedThrough: 1200)
    XCTAssertEqual(next.start, 1200)
    let gap = try alignment.map(
      start: 900, duration: 100, frames: 10, sourceEpoch: 1, emittedThrough: 1300)
    XCTAssertEqual(gap.start, 1500)
    let rebound = try alignment.map(
      start: 1700, duration: 100, frames: 10, sourceEpoch: 2, emittedThrough: 1600)
    XCTAssertEqual(rebound.start, 1700)
    XCTAssertEqual(alignment.diagnostics?.clockAdjustments, 1)
    XCTAssertEqual(alignment.diagnostics?.correctionNanoseconds, 600)
    XCTAssertEqual(alignment.diagnostics?.retimedPackets, 3)
    XCTAssertThrowsError(
      try alignment.map(
        start: 1800, duration: 100, frames: 10, sourceEpoch: 1, emittedThrough: 1800))
  }

  func testUnemittedHaloCanFollowMeasuredDriftWithoutInventingACorrection() throws {
    var alignment = CapturePCMAlignment()
    _ = try alignment.map(
      start: 1000, duration: 100, frames: 10, sourceEpoch: 1, emittedThrough: nil)
    let next = try alignment.map(
      start: 1099, duration: 100, frames: 10, sourceEpoch: 1, emittedThrough: 1090)
    XCTAssertEqual(next.start, 1099)
    XCTAssertNil(alignment.diagnostics)
  }

  func testAnomalyHistoryIsBoundedAndOverflowRemainsAnError() throws {
    var alignment = CapturePCMAlignment()
    for index in 0..<100 {
      _ = try alignment.map(
        start: 1000, duration: 100, frames: 10, sourceEpoch: 1,
        emittedThrough: index == 0 ? nil : Int64(1000 + index * 100))
    }
    XCTAssertEqual(alignment.diagnostics?.firstAnomalies.count, 16)
    XCTAssertEqual(alignment.diagnostics?.truncated, true)
    XCTAssertEqual(alignment.diagnostics?.clockAdjustments, 99)
    XCTAssertThrowsError(
      try alignment.map(
        start: Int64.max, duration: 1, frames: 1, sourceEpoch: 1, emittedThrough: nil))
  }

  private let packet: Int64 = 100_000_000  // 100 ms
  private let origin: Int64 = 10_000_000_000

  /// 遅れた分は、確定済みの位置に支えられていない間、1000 ppm（1 秒あたり 1 ms）で OS の時刻へ戻る。
  func testCorrectionReturnsToTheOSClockAtOneThousandPartsPerMillion() throws {
    var alignment = CapturePCMAlignment()
    var observed = origin
    var emitted: Int64?
    // 先頭の 5 パケットは正常。
    var end = origin
    for _ in 0..<5 {
      let mapped = try alignment.map(
        start: observed, duration: packet, frames: 1600, sourceEpoch: 1, emittedThrough: emitted)
      XCTAssertEqual(mapped.start, observed)
      end = mapped.end
      emitted = mapped.end
      observed += packet
    }
    // OS の時刻が 40 ms 戻る。確定済みの位置まで補正する。
    observed -= 40_000_000
    let late = try alignment.map(
      start: observed, duration: packet, frames: 1600, sourceEpoch: 1, emittedThrough: emitted)
    XCTAssertEqual(late.start, end)
    XCTAssertEqual(alignment.diagnostics?.correctionNanoseconds, 40_000_000)
    // 補正した当のパケットは戻さない（確定済みの位置に支えられている）。
    XCTAssertEqual(late.end, late.start + packet)
    XCTAssertEqual(alignment.diagnostics?.recoveredNanoseconds, 0)
    emitted = late.end
    var previous = late.end
    observed += packet
    var recovered: Int64 = 0
    var packets = 0
    while true {
      let mapped = try alignment.map(
        start: observed, duration: packet, frames: 1600, sourceEpoch: 1, emittedThrough: emitted)
      // 次のパケットは直前の終わりから途切れず始まり、1 パケットで最大 100 µs（1000 ppm）縮む。
      XCTAssertEqual(mapped.start, previous)
      XCTAssertGreaterThanOrEqual(mapped.start, emitted ?? 0)
      let step = packet - (mapped.end - mapped.start)
      XCTAssertTrue((0...100_000).contains(step), "\(step)")
      emitted = mapped.end
      previous = mapped.end
      observed += packet
      if step == 0 {
        // 戻り終えると、パケットは OS の時刻に一致する。
        XCTAssertEqual(mapped.start, observed - packet)
        XCTAssertEqual(mapped.end, observed)
        break
      }
      recovered += step
      packets += 1
    }
    XCTAssertEqual(recovered, 40_000_000)
    XCTAssertEqual(packets, 400)
    XCTAssertEqual(alignment.diagnostics?.recoveredNanoseconds, 40_000_000)
    XCTAssertEqual(alignment.diagnostics?.recoveredPackets, 400)
    // 戻した分だけで、新たな補正は起きていない。
    XCTAssertEqual(alignment.diagnostics?.clockAdjustments, 1)
    XCTAssertEqual(alignment.diagnostics?.correctionNanoseconds, 40_000_000)
  }

  /// 戻している途中で OS の時刻が再び戻っても、確定済みの位置より前へは置かず、補正が増える。
  func testCorrectionNeverReturnsBehindTheConfirmedPosition() throws {
    var alignment = CapturePCMAlignment()
    let first = try alignment.map(
      start: origin, duration: packet, frames: 1600, sourceEpoch: 1, emittedThrough: nil)
    var emitted = first.end
    var observed = origin + 50_000_000  // 50 ms 戻った
    var floor = first.end
    var recoveredBefore: Int64 = 0
    for index in 0..<40 {
      // 20 パケット目の後に、OS の時刻がさらに 30 ms 戻る。
      if index == 20 { observed -= 30_000_000 }
      let mapped = try alignment.map(
        start: observed, duration: packet, frames: 1600, sourceEpoch: 1, emittedThrough: emitted)
      XCTAssertGreaterThanOrEqual(mapped.start, floor, "packet \(index)")
      XCTAssertGreaterThanOrEqual(mapped.start, emitted, "packet \(index)")
      XCTAssertGreaterThan(mapped.end, mapped.start)
      if index == 19 { recoveredBefore = alignment.diagnostics?.recoveredNanoseconds ?? 0 }
      floor = mapped.end
      emitted = mapped.end
      observed += packet
    }
    XCTAssertGreaterThan(recoveredBefore, 0)
    XCTAssertEqual(alignment.diagnostics?.clockAdjustments, 2)
    // 戻した分も、戻した後にまた補正した分も、診断に残る。
    XCTAssertGreaterThan(alignment.diagnostics?.recoveredNanoseconds ?? 0, recoveredBefore)
    XCTAssertGreaterThan(alignment.diagnostics?.correctionNanoseconds ?? 0, 50_000_000)
  }
}
