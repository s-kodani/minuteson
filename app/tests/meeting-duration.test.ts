import test from "node:test";
import assert from "node:assert/strict";
import { formatMeetingDuration } from "../src/meeting-duration.ts";

const us = (hours: number, minutes: number, seconds: number, micro = 0) => (((hours * 60) + minutes) * 60 + seconds) * 1_000_000 + micro;

test("meeting durations use m:ss under an hour and h:mm:ss from an hour", () => {
  assert.equal(formatMeetingDuration(us(0, 23, 45)).visible, "23:45");
  assert.equal(formatMeetingDuration(us(1, 23, 45)).visible, "1:23:45");
  assert.equal(formatMeetingDuration(us(1, 0, 0)).visible, "1:00:00");
  assert.equal(formatMeetingDuration(us(0, 59, 59, 999_999)).visible, "59:59");
  assert.equal(formatMeetingDuration(us(12, 5, 9)).visible, "12:05:09");
  assert.equal(formatMeetingDuration(us(0, 0, 15)).visible, "0:15");
  assert.equal(formatMeetingDuration(us(0, 0, 0, 400_000)).visible, "0:00");
});

test("meeting durations are spoken in Japanese units", () => {
  assert.equal(formatMeetingDuration(us(1, 23, 45)).spoken, "1時間23分45秒");
  assert.equal(formatMeetingDuration(us(1, 0, 0)).spoken, "1時間0分0秒");
  assert.equal(formatMeetingDuration(us(0, 23, 45)).spoken, "23分45秒");
  assert.equal(formatMeetingDuration(us(0, 0, 15)).spoken, "15秒");
});

test("a meeting without a readable audio duration shows an em dash", () => {
  for (const value of [null, undefined, -1, Number.NaN, Number.POSITIVE_INFINITY, 1.5, Number.MAX_SAFE_INTEGER + 1]) {
    assert.deepEqual(formatMeetingDuration(value), { visible: "—", spoken: "音声の長さなし" });
  }
});
