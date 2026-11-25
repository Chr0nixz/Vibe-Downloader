import { AlertTriangle, CheckCircle2, Info, X } from "lucide-react";
import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { type AppToast, TOAST_TIMEOUT_MS, useToastStore } from "@/stores/toast-store";

const COLLAPSED_VISIBLE = 4;

function orderToasts(toasts: AppToast[]): AppToast[] {
  // UX-09: Undo toasts stay reachable — pin them above ordinary messages.
  const undo: AppToast[] = [];
  const rest: AppToast[] = [];
  for (const toast of toasts) {
    if (toast.onAutoCommit) undo.push(toast);
    else rest.push(toast);
  }
  return [...undo, ...rest];
}

export function ToastViewport() {
  const { t } = useTranslation();
  const toasts = useToastStore((s) => s.toasts);
  const dismissToast = useToastStore((s) => s.dismissToast);
  const hideToast = useToastStore((s) => s.hideToast);
  const clearToasts = useToastStore((s) => s.clearToasts);
  const reduceMotion = useReducedMotion();
  const [expanded, setExpanded] = useState(false);

  const ordered = useMemo(() => orderToasts(toasts), [toasts]);
  const shown = ordered.filter((toast) => !toast.hidden);
  // Closed undo toasts render nothing but stay mounted: their timers own the commit.
  const closedUndo = ordered.filter((toast) => toast.hidden);
  const undoCount = shown.filter((toast) => toast.onAutoCommit).length;
  // Always keep every Undo toast visible even when collapsed.
  const collapsedLimit = Math.max(COLLAPSED_VISIBLE, undoCount);
  const visible = expanded ? shown : shown.slice(0, collapsedLimit);
  const hiddenCount = shown.length - visible.length;

  useEffect(() => {
    if (hiddenCount === 0 && expanded) setExpanded(false);
  }, [expanded, hiddenCount]);

  // Portaled into <body> like LiveRegion: an aria-live container inside #root
  // kept #root out of a modal's aria-hidden, so the app behind a dialog stayed
  // reachable by a screen reader's virtual cursor.
  return createPortal(
    <div
      className="pointer-events-none fixed bottom-28 right-3 z-[70] flex w-[calc(100vw-1.5rem)] max-w-sm flex-col gap-2 md:bottom-12 md:right-4"
      aria-live="polite"
      aria-atomic="false"
    >
      <AnimatePresence initial={false}>
        {[...closedUndo, ...visible].map((toast) => (
          <ToastItem
            key={toast.id}
            toast={toast}
            reduceMotion={!!reduceMotion}
            dismissLabel={t("toast.dismiss")}
            onDismiss={() => dismissToast(toast.id)}
            onHide={() => {
              hideToast(toast.id);
              toast.onHide?.();
            }}
          />
        ))}
      </AnimatePresence>
      {hiddenCount > 0 || expanded || shown.length > 1 ? (
        <div className="pointer-events-auto flex flex-wrap items-center justify-center gap-2">
          {hiddenCount > 0 || expanded ? (
            <button
              type="button"
              onClick={() => setExpanded((value) => !value)}
              className="rounded-full border border-border-subtle bg-surface-popover px-3 py-1 text-xs text-text-secondary shadow-md transition-colors hover:bg-surface-raised hover:text-text-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-primary"
            >
              {expanded ? t("toast.showLess") : t("toast.showMore", { count: hiddenCount })}
            </button>
          ) : null}
          {shown.length > 1 ? (
            <button
              type="button"
              onClick={() => clearToasts()}
              className="rounded-full border border-border-subtle bg-surface-popover px-3 py-1 text-xs text-text-secondary shadow-md transition-colors hover:bg-surface-raised hover:text-text-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-primary"
            >
              {t("toast.clearAll")}
            </button>
          ) : null}
        </div>
      ) : null}
    </div>,
    document.body,
  );
}

function ToastItem({
  toast,
  reduceMotion,
  onDismiss,
  onHide,
  dismissLabel,
}: {
  toast: AppToast;
  reduceMotion: boolean;
  dismissLabel: string;
  onDismiss: () => void;
  onHide: () => void;
}) {
  const timerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const duration = toast.durationMs ?? TOAST_TIMEOUT_MS;
  const remainingRef = useRef(duration);
  const startedAtRef = useRef(Date.now());
  const pausedRef = useRef(false);
  // One settle path per mount: commit (timeout/X) or undo — never both.
  const settledRef = useRef(false);
  // Keep callbacks in refs so the dismiss timer is not reset when the store
  // replaces toast object identity without changing duration. UX-21: this
  // must include onDismiss — the viewport passes a fresh inline arrow on
  // every unrelated render, and a changing settle identity re-ran the
  // startTimer effect below, silently restarting the auto-dismiss window
  // (and the countdown bar) whenever ANY toast was added or updated.
  const onAutoCommitRef = useRef(toast.onAutoCommit);
  const actionRef = useRef(toast.action);
  const onDismissRef = useRef(onDismiss);
  const onHideRef = useRef(onHide);
  onAutoCommitRef.current = toast.onAutoCommit;
  actionRef.current = toast.action;
  onDismissRef.current = onDismiss;
  onHideRef.current = onHide;
  // CSS countdown pauses via animation-play-state; remount key resets on resume.
  const [countdownKey, setCountdownKey] = useState(0);
  const [countdownPaused, setCountdownPaused] = useState(false);
  const [countdownMs, setCountdownMs] = useState(duration);

  const settleCommit = useCallback(() => {
    if (settledRef.current) return;
    settledRef.current = true;
    clearTimeout(timerRef.current);
    onAutoCommitRef.current?.();
    onDismissRef.current();
  }, []);

  const settleUndo = useCallback(() => {
    if (settledRef.current) return;
    settledRef.current = true;
    clearTimeout(timerRef.current);
    actionRef.current?.onClick();
    onDismissRef.current();
  }, []);

  const startTimer = useCallback(() => {
    startedAtRef.current = Date.now();
    pausedRef.current = false;
    setCountdownPaused(false);
    setCountdownMs(remainingRef.current);
    setCountdownKey((key) => key + 1);
    timerRef.current = setTimeout(settleCommit, remainingRef.current);
  }, [settleCommit]);

  const pauseTimer = useCallback(() => {
    if (pausedRef.current || settledRef.current) return;
    clearTimeout(timerRef.current);
    remainingRef.current -= Date.now() - startedAtRef.current;
    if (remainingRef.current < 0) remainingRef.current = 0;
    pausedRef.current = true;
    setCountdownPaused(true);
  }, []);

  const resumeTimer = useCallback(() => {
    // Hiding a focused toast also fires blur, so a resume can arrive while the
    // timer already runs; a second timer would outlive the unmount cleanup.
    if (settledRef.current || !pausedRef.current) return;
    if (remainingRef.current <= 0) {
      settleCommit();
      return;
    }
    startTimer();
  }, [settleCommit, startTimer]);

  // Closing an undo toast clears the notice, not the decision: the window keeps
  // running from where hover or focus paused it, and Mod+Z still reaches it.
  const closeKeepingWindow = useCallback(() => {
    resumeTimer();
    onHideRef.current();
  }, [resumeTimer]);

  useEffect(() => {
    startTimer();
    return () => clearTimeout(timerRef.current);
  }, [startTimer]);

  const Icon = toast.tone === "success" ? CheckCircle2 : toast.tone === "error" ? AlertTriangle : Info;

  return (
    <motion.div
      layout={!reduceMotion}
      initial={reduceMotion ? { opacity: 1 } : { opacity: 0, y: 12, scale: 0.98 }}
      animate={{ opacity: 1, y: 0, scale: 1 }}
      exit={reduceMotion ? { opacity: 0 } : { opacity: 0, y: 8, scale: 0.98 }}
      transition={{ duration: 0.2, ease: [0.16, 1, 0.3, 1] }}
      className={cn(
        // Quiet product surface: border + single raised shadow, no blur/glow stack.
        "pointer-events-auto relative grid grid-cols-[auto_minmax(0,1fr)_auto] gap-3 overflow-hidden rounded-lg border bg-surface-popover px-3 py-3 shadow-[var(--shadow-raised)]",
        toast.tone === "success" && "border-border-success-strong",
        toast.tone === "error" && "border-border-danger-strong",
        toast.tone === "info" && "border-border-subtle",
        toast.hidden && "hidden",
      )}
      onMouseEnter={pauseTimer}
      onMouseLeave={resumeTimer}
      onFocusCapture={pauseTimer}
      onBlurCapture={resumeTimer}
      role={toast.tone === "error" ? "alert" : "status"}
    >
      <Icon
        className={cn(
          "mt-0.5 h-4 w-4 shrink-0",
          toast.tone === "success" && "text-status-success",
          toast.tone === "error" && "text-status-danger",
          toast.tone === "info" && "text-accent-primary",
        )}
        aria-hidden
      />
      <div className="min-w-0">
        <p className="truncate text-sm font-medium text-text-primary" title={toast.title}>
          {toast.title}
        </p>
        {toast.description ? (
          <p className="mt-0.5 line-clamp-2 text-xs leading-5 text-text-secondary">{toast.description}</p>
        ) : null}
        {toast.action ? (
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="mt-2 h-11 px-3 text-xs md:h-7 md:px-2"
            onClick={settleUndo}
          >
            {toast.action.label}
          </Button>
        ) : null}
      </div>
      <Button
        type="button"
        variant="ghost"
        size="icon"
        className="h-11 w-11 shrink-0 md:h-8 md:w-8"
        aria-label={dismissLabel}
        onClick={toast.onAutoCommit ? closeKeepingWindow : settleCommit}
      >
        <X className="h-3.5 w-3.5" />
      </Button>
      {/* CSS-driven countdown — no per-frame React updates. */}
      {!reduceMotion && countdownMs > 0 ? (
        <span
          key={countdownKey}
          aria-hidden
          className="toast-countdown-bar pointer-events-none absolute inset-x-0 bottom-0 h-px origin-left bg-accent-primary/40"
          style={{
            animation: `toast-countdown ${countdownMs}ms linear forwards`,
            animationPlayState: countdownPaused ? "paused" : "running",
          }}
        />
      ) : null}
    </motion.div>
  );
}
