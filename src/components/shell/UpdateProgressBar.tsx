import { useTranslation } from "react-i18next";

import { ProgressBar } from "@/components/ui/progress-bar";
import { cn, formatBytes } from "@/lib/utils";
import type { UpdateProgress } from "@/stores/updater-store";

/**
 * Download progress for an app update, shared by Settings and About.
 *
 * Without a Content-Length the total is unknown, so the bar runs
 * indeterminate and announces no percentage. Both copies used to draw a full
 * bar there while reporting `aria-valuenow={0}`.
 */
export function UpdateProgressBar({ progress, className }: { progress: UpdateProgress; className?: string }) {
  const { t } = useTranslation();
  const downloaded = progress.downloadedBytes;
  const total = progress.totalBytes;
  const known = total !== undefined && total > 0;
  const ratio = known ? Math.min(1, downloaded / total) : 0;

  const label = known
    ? t("settings.updateProgress", { downloaded: formatBytes(downloaded), total: formatBytes(total) })
    : t("settings.updateProgressUnknown", { downloaded: formatBytes(downloaded) });

  return (
    <div className={cn("flex flex-col gap-1.5", className)}>
      <div className="flex items-center justify-between gap-2 text-xs text-text-muted">
        <span className="min-w-0 truncate">{label}</span>
        {known ? <span className="shrink-0 font-mono tabular-nums">{Math.round(ratio * 100)}%</span> : null}
      </div>
      <ProgressBar value={ratio} label={label} indeterminate={!known} smooth />
    </div>
  );
}
