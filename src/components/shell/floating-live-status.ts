export const FLOATING_LIVE_INTERVAL_MS = 5000;
export const FLOATING_LIVE_PERCENT_BUCKET = 10;

export type FloatingLiveMemory = {
  idle: boolean;
  bucket: number;
  needsYou: number;
  at: number;
};

/**
 * Announce idle and needs-you transitions immediately, and progress at 10% or
 * 5s intervals. A task that starts (or stops) waiting on the user is the one
 * change a hidden-window user must hear without waiting for the next bucket.
 */
export function shouldAnnounceFloatingStatus(
  idle: boolean,
  percent: number,
  now: number,
  last: FloatingLiveMemory | null,
  needsYou = 0,
): { announce: boolean; next: FloatingLiveMemory } {
  const bucket = idle ? -1 : Math.floor(percent / FLOATING_LIVE_PERCENT_BUCKET);
  const next = { idle, bucket, needsYou, at: now };
  if (!last) return { announce: true, next };
  if (idle !== last.idle || needsYou !== last.needsYou) return { announce: true, next };
  if (idle) return { announce: false, next: { ...last, idle: true, bucket: -1 } };
  if (bucket !== last.bucket || now - last.at >= FLOATING_LIVE_INTERVAL_MS) {
    return { announce: true, next };
  }
  return { announce: false, next: last };
}

/** Which status tone the floating surfaces wear: failed outranks a pending decision. */
export function floatingAttentionTone(failed: number, attention: number): "danger" | "warning" | null {
  if (failed > 0) return "danger";
  if (attention > 0) return "warning";
  return null;
}
