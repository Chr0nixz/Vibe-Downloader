import {
  AppWindow,
  CircleX,
  FolderOpen,
  type LucideIcon,
  Pause,
  Play,
  Plus,
  Power,
  Settings,
  TriangleAlert,
  X,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { floatingAttentionTone } from "@/components/shell/floating-live-status";
import type { AppSettings, TrayMenuAction } from "@/generated/bindings";
import type { TranslationKey } from "@/i18n";
import { createLogger } from "@/lib/logger";
import { applyGlobalSpeedLimit } from "@/lib/settings";
import { SPEED_LIMIT_PRESETS, speedLimitPresetLabel } from "@/lib/speed-limit";
import { bulkTaskActionGlobal, getSettings, getTaskStats, runTrayMenuAction } from "@/lib/tauri";
import { cn, formatSpeed } from "@/lib/utils";
import { EMPTY_TASK_STATS, normalizeTaskStatsSnapshot, type TaskStats } from "@/stores/task-store";

const log = createLogger("tray-menu");

/** The tray only offers presets that fit one row; 512 KB/s and custom limits
 * still show as the current value and stay one click away in the window. */
const TRAY_SPEED_PRESETS = SPEED_LIMIT_PRESETS.filter((preset) => preset.id !== "512k");

type PendingAction = TrayMenuAction | "pauseAll" | "resumeAll" | `speed:${string}`;

interface TrayMenuItem {
  action: TrayMenuAction;
  labelKey: TranslationKey;
  icon: LucideIcon;
  tone?: "primary" | "danger";
}

const openItems: TrayMenuItem[] = [
  { action: "newDownload", labelKey: "trayMenu.newDownload", icon: Plus, tone: "primary" },
  { action: "openApp", labelKey: "trayMenu.openApp", icon: AppWindow },
];

const placeItems: TrayMenuItem[] = [
  { action: "openDownloads", labelKey: "trayMenu.openDownloads", icon: FolderOpen },
  { action: "settings", labelKey: "trayMenu.settings", icon: Settings },
];

const quitItem: TrayMenuItem = { action: "quit", labelKey: "trayMenu.quit", icon: Power, tone: "danger" };

const ITEM_SELECTOR = 'button[role="menuitem"]:not(:disabled), button[role="menuitemradio"]:not(:disabled)';

export function TrayMenu() {
  const { t } = useTranslation();
  const [pendingAction, setPendingAction] = useState<PendingAction | null>(null);
  const [failed, setFailed] = useState(false);
  const [stats, setStats] = useState<TaskStats>(EMPTY_TASK_STATS);
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const navRef = useRef<HTMLElement>(null);

  // The tray window is created once and then shown and hidden; refresh what it
  // reports every time it comes back so the header never shows a stale state.
  const refresh = useCallback(async () => {
    try {
      const [snapshot, nextSettings] = await Promise.all([getTaskStats(), getSettings()]);
      setStats(normalizeTaskStatsSnapshot(snapshot));
      setSettings(nextSettings);
    } catch (err) {
      log.error("tray menu refresh failed", err);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const onFocus = () => {
      setFailed(false);
      void refresh();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [refresh]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        void hideWindow();
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const handleNavKeyDown = useCallback((event: React.KeyboardEvent<HTMLElement>) => {
    const nav = navRef.current;
    if (!nav) return;
    const buttons = Array.from(nav.querySelectorAll<HTMLButtonElement>(ITEM_SELECTOR));
    if (buttons.length === 0) return;
    const currentIndex = buttons.indexOf(document.activeElement as HTMLButtonElement);

    let nextIndex = -1;
    switch (event.key) {
      case "ArrowDown":
      case "ArrowRight":
        event.preventDefault();
        nextIndex = currentIndex < buttons.length - 1 ? currentIndex + 1 : 0;
        break;
      case "ArrowUp":
      case "ArrowLeft":
        event.preventDefault();
        nextIndex = currentIndex > 0 ? currentIndex - 1 : buttons.length - 1;
        break;
      case "Home":
        event.preventDefault();
        nextIndex = 0;
        break;
      case "End":
        event.preventDefault();
        nextIndex = buttons.length - 1;
        break;
      default:
        return;
    }
    buttons[nextIndex]?.focus();
  }, []);

  async function run(action: PendingAction, task: () => Promise<unknown>, closeAfter = true) {
    if (pendingAction) return;
    setPendingAction(action);
    setFailed(false);
    try {
      await task();
      if (closeAfter) await hideWindow();
    } catch (err) {
      log.error("tray menu action failed", action, err);
      setFailed(true);
    } finally {
      setPendingAction(null);
      void refresh();
    }
  }

  const runMenuAction = (action: TrayMenuAction) =>
    // The backend hides the window itself before acting.
    run(action, () => runTrayMenuAction(action), false);

  const needsYou = stats.failed + stats.attention;
  const attentionTone = floatingAttentionTone(stats.failed, stats.attention);
  const activity =
    stats.active > 0
      ? t("statusBar.downloadingAt", { count: stats.active, speed: formatSpeed(stats.totalSpeed) })
      : stats.queued > 0
        ? t("statusBar.queuedOnly", { count: stats.queued })
        : t("statusBar.idle");
  const needsYouText = needsYou > 0 ? t("floatingStatus.needsYou", { count: needsYou }) : "";
  const statusTitle = needsYouText ? `${needsYouText} · ${activity}` : activity;
  const currentLimit = Number(settings?.globalSpeedLimitBps ?? 0);
  const canPause = stats.active + stats.queued > 0;
  const canResume = stats.paused + stats.waitingNetwork > 0;

  return (
    <main className="flex h-full items-start justify-center p-1.5">
      <section
        className="w-full overflow-hidden rounded-lg border border-border-container bg-surface-overlay shadow-[var(--shadow-popover)]"
        aria-label={t("trayMenu.title")}
        role="dialog"
      >
        <div className="flex h-12 items-center gap-2.5 border-b border-border-divider pl-2.5 pr-1.5">
          <img src="/logo-48.png" alt="" width={24} height={24} className="shrink-0 select-none" draggable={false} />
          <div className="min-w-0 flex-1">
            <h2 className="truncate text-[0.8rem] font-semibold leading-4 text-text-primary">{t("trayMenu.title")}</h2>
            {/* What needs the user comes first so truncation never hides it.
                A failed tray action takes the same line, so the window keeps
                the fixed height the native side sizes it to. */}
            {failed ? (
              <p role="alert" className="truncate text-[11px] leading-4 text-status-danger">
                {t("toast.actionFailed")}
              </p>
            ) : (
              <p role="status" className="flex min-w-0 items-center gap-1 text-[11px] leading-4" title={statusTitle}>
                {attentionTone ? (
                  <>
                    {attentionTone === "danger" ? (
                      <CircleX className="h-3 w-3 shrink-0 text-status-danger" aria-hidden />
                    ) : (
                      <TriangleAlert className="h-3 w-3 shrink-0 text-status-warning" aria-hidden />
                    )}
                    <span
                      className={cn(
                        "shrink-0 font-medium",
                        attentionTone === "danger" ? "text-status-danger" : "text-status-warning",
                      )}
                    >
                      {needsYouText}
                    </span>
                    <span className="shrink-0 text-text-muted" aria-hidden>
                      ·
                    </span>
                  </>
                ) : null}
                <span className="truncate text-text-secondary">{activity}</span>
              </p>
            )}
          </div>
          <button
            type="button"
            className="grid h-7 w-7 shrink-0 place-items-center rounded-md text-text-muted outline-none transition hover:bg-surface-raised hover:text-text-primary focus-visible:ring-2 focus-visible:ring-accent-primary"
            aria-label={t("trayMenu.close")}
            onClick={() => void hideWindow()}
          >
            <X className="h-4 w-4" aria-hidden />
          </button>
        </div>

        <nav ref={navRef} className="p-1" aria-label={t("trayMenu.title")} onKeyDown={handleNavKeyDown}>
          {openItems.map((item) => (
            <TrayMenuButton
              key={item.action}
              icon={item.icon}
              label={t(item.labelKey)}
              tone={item.tone}
              pending={pendingAction === item.action}
              onClick={() => void runMenuAction(item.action)}
            />
          ))}

          <TraySeparator />
          <TrayMenuButton
            icon={Pause}
            label={t("taskList.pauseAll")}
            pending={pendingAction === "pauseAll"}
            disabled={!canPause}
            onClick={() => void run("pauseAll", () => bulkTaskActionGlobal("pause"))}
          />
          <TrayMenuButton
            icon={Play}
            label={t("taskList.resumeAll")}
            pending={pendingAction === "resumeAll"}
            disabled={!canResume}
            onClick={() => void run("resumeAll", () => bulkTaskActionGlobal("resume"))}
          />
          <div className="px-2 pb-1 pt-1.5">
            <div className="flex items-baseline justify-between gap-2 text-[11px] leading-4">
              <span id="tray-speed-limit-label" className="text-text-muted">
                {t("trayMenu.speedLimit")}
              </span>
              <span className="truncate font-mono tabular-nums text-text-secondary">
                {speedLimitPresetLabel(currentLimit > 0 ? currentLimit : null)}
              </span>
            </div>
            <fieldset
              className="m-0 mt-1 flex min-w-0 gap-0.5 rounded-md border-0 bg-surface-raised p-0.5"
              aria-labelledby="tray-speed-limit-label"
            >
              {TRAY_SPEED_PRESETS.map((preset) => {
                const checked = preset.value === null ? currentLimit <= 0 : currentLimit === preset.value;
                const pendingKey = `speed:${preset.id}` as const;
                return (
                  <button
                    key={preset.id}
                    type="button"
                    role="menuitemradio"
                    aria-checked={checked}
                    disabled={!settings || pendingAction === pendingKey}
                    className={cn(
                      "h-6 min-w-0 flex-auto whitespace-nowrap rounded px-1 text-[11px] font-medium tabular-nums outline-none transition duration-ui ease-out focus-visible:ring-2 focus-visible:ring-accent-primary disabled:opacity-60",
                      checked
                        ? "bg-surface-overlay text-text-primary shadow-[var(--shadow-raised)]"
                        : "text-text-secondary hover:text-text-primary",
                    )}
                    onClick={() => void run(pendingKey, () => applyGlobalSpeedLimit(preset.value))}
                  >
                    {preset.value === null ? t("trayMenu.speedOff") : speedLimitPresetLabel(preset.value)}
                  </button>
                );
              })}
            </fieldset>
          </div>

          <TraySeparator />
          {placeItems.map((item) => (
            <TrayMenuButton
              key={item.action}
              icon={item.icon}
              label={t(item.labelKey)}
              pending={pendingAction === item.action}
              onClick={() => void runMenuAction(item.action)}
            />
          ))}

          <TraySeparator />
          <TrayMenuButton
            icon={quitItem.icon}
            label={t(quitItem.labelKey)}
            tone={quitItem.tone}
            pending={pendingAction === quitItem.action}
            onClick={() => void runMenuAction(quitItem.action)}
          />
        </nav>
      </section>
    </main>
  );
}

function TraySeparator() {
  return <hr className="mx-1 my-1 h-px border-0 bg-border-separator" />;
}

function TrayMenuButton({
  icon: Icon,
  label,
  tone,
  pending,
  disabled = false,
  onClick,
}: {
  icon: LucideIcon;
  label: string;
  tone?: "primary" | "danger";
  pending: boolean;
  disabled?: boolean;
  onClick: () => void;
}) {
  const { t } = useTranslation();

  return (
    <button
      type="button"
      role="menuitem"
      className={cn(
        "group flex h-8 w-full min-w-0 items-center gap-2 rounded-md px-2 text-left outline-none transition duration-ui ease-out hover:bg-surface-raised focus-visible:ring-2 focus-visible:ring-accent-primary disabled:pointer-events-none disabled:opacity-45",
        tone === "danger" && "hover:bg-status-danger/10",
      )}
      disabled={pending || disabled}
      onClick={onClick}
    >
      <Icon
        className={cn(
          "h-4 w-4 shrink-0 text-text-secondary",
          tone === "primary" && "text-accent-primary",
          tone === "danger" && "text-status-danger",
        )}
        aria-hidden
      />
      <span
        className={cn(
          "min-w-0 flex-1 truncate text-[0.8rem] leading-5 text-text-primary",
          tone === "primary" && "font-medium",
          tone === "danger" && "group-hover:text-status-danger",
        )}
      >
        {pending ? t("trayMenu.working") : label}
      </span>
    </button>
  );
}

async function hideWindow() {
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  await getCurrentWindow().hide();
}
