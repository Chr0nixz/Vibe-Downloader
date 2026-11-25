import { cn } from "@/lib/utils";

interface ProgressBarProps {
  value: number;
  label: string;
  active?: boolean;
  /** When false, skip transform transitions during frequent progress updates.
   * When true, an active fill glides linearly across the gap between engine
   * ticks and an idle one settles with the shorter UI ease. */
  smooth?: boolean;
  /** Bytes are arriving right now: a sheen travels along the fill. */
  live?: boolean;
  /** The total is unknown: `value` is ignored, no percentage is announced, and
   * a segment travels the track (a slow fade under reduced motion) instead of
   * a fill whose length would claim a share of the work. */
  indeterminate?: boolean;
  tone?: "primary" | "success" | "warning" | "danger" | "neutral";
  /** Increase height for prominence; "default" keeps the slim row variant and
   * "compact" is a 2px hairline for the dense row preset. */
  size?: "default" | "lg" | "compact";
  className?: string;
  trackClassName?: string;
}

const sizeClass: Record<NonNullable<ProgressBarProps["size"]>, string> = {
  default: "h-1.5",
  lg: "h-2.5",
  compact: "h-0.5",
};

const toneFill: Record<NonNullable<ProgressBarProps["tone"]>, string> = {
  primary: "bg-accent-primary",
  success: "bg-status-success",
  // A transfer that is moving but fighting errors (retrying) reads amber, not
  // the accent a healthy download wears.
  warning: "bg-status-warning",
  danger: "bg-status-danger",
  // Inactive fills use the dedicated ≥3:1 token, not border-subtle — the bar is
  // the row's primary graphic for paused/failed tasks (WCAG 1.4.11).
  neutral: "bg-progress-fill-inactive",
};

const toneGlow: Record<NonNullable<ProgressBarProps["tone"]>, string> = {
  primary: "shadow-[0_0_8px_color-mix(in_oklch,var(--accent-primary)_35%,transparent)]",
  success: "shadow-[0_0_6px_color-mix(in_oklch,var(--status-success)_30%,transparent)]",
  warning: "shadow-[0_0_6px_color-mix(in_oklch,var(--status-warning)_30%,transparent)]",
  danger: "shadow-[0_0_6px_color-mix(in_oklch,var(--status-danger)_30%,transparent)]",
  neutral: "",
};

// Large active primary fills use the three-hue accent gradient (energy→primary→peak)
// instead of a flat solid. The gradient is part of the product's visual signature;
// slim row bars stay solid so the row doesn't get noisier at default density.
const lgGradientFill =
  "bg-[linear-gradient(to_top,var(--accent-energy)_0%,var(--accent-primary)_55%,var(--accent-peak)_100%)]";

export function ProgressBar({
  value,
  label,
  active = true,
  smooth = false,
  live = false,
  indeterminate = false,
  tone = "primary",
  size = "default",
  className,
  trackClassName,
}: ProgressBarProps) {
  const clamped = Math.min(1, Math.max(0, value));
  const percent = Math.round(clamped * 100);
  const useGradient = !indeterminate && active && tone === "primary" && size === "lg";
  const inactive = !active || tone === "neutral";

  return (
    <div
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      // An indeterminate progressbar must not report a value at all; "0%"
      // under a moving bar was what screen readers heard before.
      aria-valuenow={indeterminate ? undefined : percent}
      aria-valuetext={indeterminate ? undefined : `${percent}%`}
      className={cn(
        // Track now uses a dedicated --surface-track token so the bar is visible
        // against the page background instead of disappearing into it.
        "relative overflow-hidden rounded-full bg-surface-track",
        sizeClass[size],
        trackClassName,
        className,
      )}
    >
      <div
        aria-hidden
        // Hook for the forced-colors rules in globals.css, which repaint the
        // fill in system colors once Contrast themes flatten the tone classes.
        data-progress-fill={inactive ? "inactive" : "active"}
        className={cn(
          "absolute inset-y-0 left-0 w-full origin-left rounded-full",
          indeterminate
            ? "progress-indeterminate"
            : !smooth
              ? "transition-none"
              : active
                ? "transition-transform duration-[var(--motion-progress)] ease-linear motion-reduce:transition-none"
                : "transition-transform duration-ui ease-out motion-reduce:transition-none",
          live && active && !indeterminate && "progress-sheen",
          useGradient ? lgGradientFill : active ? toneFill[tone] : toneFill.neutral,
          active && tone !== "neutral" && size === "lg" && !useGradient && toneGlow[tone],
          useGradient && "shadow-[0_0_8px_color-mix(in_oklch,var(--accent-primary)_40%,transparent)]",
        )}
        style={indeterminate ? undefined : { transform: `scaleX(${clamped})` }}
      />
    </div>
  );
}
