import test from "node:test";
import assert from "node:assert/strict";
import { formatDuration, trackPosition, seekPosition } from "../src/lib/playback.ts";
import { firstJoinOffsetsMs, intervalsFromEvents, isPresentAt } from "../src/lib/presence.ts";
import { formatEta, computeTransferStats, pushSample } from "../src/lib/transferProgress.ts";
import { resampleCubic, softClip } from "../src/lib/audioDsp.ts";

test("episode time is readable across the hour boundary", () => {
  assert.equal(formatDuration(-1), "0:00");
  assert.equal(formatDuration(3599.9), "59:59");
  assert.equal(formatDuration(3600), "1:00:00");
  assert.equal(formatDuration(7384), "2:03:04");
});

test("a late track starts at local zero and stops at its own duration", () => {
  assert.deepEqual(trackPosition(4, 5000, 3), { local: 0, active: false });
  assert.deepEqual(trackPosition(5, 5000, 3), { local: 0, active: true });
  assert.deepEqual(trackPosition(8, 5000, 3), { local: 3, active: false });
  assert.deepEqual(trackPosition(45, 5000, 3), { local: 3, active: false });
});

test("padded legacy audio and unpadded video seek independently", () => {
  assert.equal(trackPosition(20, 0, 90).local, 20);
  assert.equal(trackPosition(20, 5500, 84.5).local, 14.5);
  assert.equal(trackPosition(20, 5500, Infinity).active, true);
});

test("seek clamps at both ends", () => {
  assert.equal(seekPosition(-5, 42), 0);
  assert.equal(seekPosition(25, 42), 25);
  assert.equal(seekPosition(45, 42), 42);
});

test("presence supports duplicate joins, unsorted events, gaps and rejoining", () => {
  const events = [["leave", 800], ["join", 100], ["join", 110], ["join", 1200]]
    .map(([kind, t_ms]) => ({ participant_id: "a", kind, t_ms }));
  const intervals = intervalsFromEvents(events, 2000);
  assert.deepEqual(firstJoinOffsetsMs(events), { a: 100 });
  for (const [time, present] of [[0,false],[100,true],[799,true],[800,false],[1199,false],[1200,true],[2000,false]]) {
    assert.equal(isPresentAt(intervals, "a", time), present);
  }
  assert.equal(isPresentAt(intervals, "missing-metadata", 500), true);
  assert.deepEqual(firstJoinOffsetsMs([{ participant_id: "b", kind: "join", t_ms: -1 }]), { b: 0 });
});

test("transfer estimate survives bursts of many small chunks", () => {
  let history = [];
  for (let i = 0; i <= 1000; i++) history = pushSample(history, i * 1024, 2048000, i);
  const stats = computeTransferStats(history, 1000);
  assert.ok(history.length <= 24);
  assert.equal(stats.pct, 50);
  assert.equal(stats.bytesPerSec, 1024000);
  assert.equal(stats.etaSec, 1);
});

test("resume at a smaller host cursor resets stale speed and ETA", () => {
  let history = pushSample([], 100000, 500000, 0);
  history = pushSample(history, 300000, 500000, 1000);
  history = pushSample(history, 200000, 500000, 1200);
  assert.equal(history.length, 1);
  const stats = computeTransferStats(history, 1200);
  assert.equal(stats.pct, 40);
  assert.equal(stats.etaSec, null);
});

test("progress and time display stay in range", () => {
  assert.equal(formatEta(119.2), "~2m left");
  assert.equal(formatEta(3599.5), "~1h left");
  assert.equal(computeTransferStats([{ bytes: 200, total: 100, at: 0 }]).pct, 100);
  assert.equal(computeTransferStats([{ bytes: -3, total: 10, at: 0 }]).bytes, 0);
});

test("voice resampling preserves silence and input length ratio", () => {
  const result = resampleCubic(new Float32Array(4800), 48000, 16000);
  assert.equal(result.length, 1600);
  assert.ok(result.every((x) => x === 0));
  assert.equal(softClip(0.4), 0.4);
  assert.ok(softClip(4) <= 1 && softClip(-4) >= -1);
});
