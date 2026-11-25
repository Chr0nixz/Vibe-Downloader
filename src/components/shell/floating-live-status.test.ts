import { describe, expect, it } from "vitest";

import { FLOATING_LIVE_INTERVAL_MS, floatingAttentionTone, shouldAnnounceFloatingStatus } from "./floating-live-status";

describe("shouldAnnounceFloatingStatus", () => {
  it("announces the first sample and idle transitions", () => {
    const first = shouldAnnounceFloatingStatus(true, 0, 0, null);
    expect(first.announce).toBe(true);

    const stillIdle = shouldAnnounceFloatingStatus(true, 0, 200, first.next);
    expect(stillIdle.announce).toBe(false);

    const active = shouldAnnounceFloatingStatus(false, 12, 400, stillIdle.next);
    expect(active.announce).toBe(true);
  });

  it("announces on 10% buckets or the idle timeout, not every tick", () => {
    const start = shouldAnnounceFloatingStatus(false, 12, 0, null);
    const sameBucket = shouldAnnounceFloatingStatus(false, 18, 400, start.next);
    expect(sameBucket.announce).toBe(false);

    const nextBucket = shouldAnnounceFloatingStatus(false, 21, 800, sameBucket.next);
    expect(nextBucket.announce).toBe(true);

    const timed = shouldAnnounceFloatingStatus(false, 24, FLOATING_LIVE_INTERVAL_MS + 800, nextBucket.next);
    expect(timed.announce).toBe(true);
  });

  it("announces a change in tasks waiting on the user immediately, idle or not", () => {
    const start = shouldAnnounceFloatingStatus(true, 0, 0, null, 0);
    const failed = shouldAnnounceFloatingStatus(true, 0, 100, start.next, 1);
    expect(failed.announce).toBe(true);

    const unchanged = shouldAnnounceFloatingStatus(true, 0, 200, failed.next, 1);
    expect(unchanged.announce).toBe(false);

    const active = shouldAnnounceFloatingStatus(false, 41, 300, unchanged.next, 1);
    const sameBucketNewFailure = shouldAnnounceFloatingStatus(false, 43, 400, active.next, 2);
    expect(sameBucketNewFailure.announce).toBe(true);
  });
});

describe("floatingAttentionTone", () => {
  it("ranks failed above a pending decision and stays quiet when nothing waits", () => {
    expect(floatingAttentionTone(1, 3)).toBe("danger");
    expect(floatingAttentionTone(0, 2)).toBe("warning");
    expect(floatingAttentionTone(0, 0)).toBeNull();
  });
});
