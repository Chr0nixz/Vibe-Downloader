import { create } from "zustand";

import { isModalFocusActive, subscribeModalFocus } from "@/lib/modal-focus";

export type ToastTone = "success" | "error" | "info";

/** Default auto-dismiss window for informational toasts (ms). */
export const TOAST_TIMEOUT_MS = 4800;
/** Extended window for undo toasts so the Undo action stays reachable (ms). */
export const UNDO_TOAST_TIMEOUT_MS = 7000;

export interface ToastAction {
  label: string;
  onClick: () => void;
}

export interface AppToast {
  id: string;
  tone: ToastTone;
  title: string;
  description?: string;
  action?: ToastAction;
  /** Optional business key for deduplication. When set, addToast will update
   * an existing toast with the same key instead of creating a new one. */
  key?: string;
  /** Optional per-toast duration in ms. When omitted, the default
   * `TOAST_TIMEOUT_MS` is used. Undo toasts should set this so the Undo
   * action stays reachable. */
  durationMs?: number;
  /**
   * Called when the toast's undo window ends without Undo (timeout, clear, or
   * eviction). Soft-delete commits hard delete here so hover-paused toast timers
   * also delay the commit — one lifecycle, not a separate setTimeout.
   */
  onAutoCommit?: () => void;
  /**
   * Set when the user closes an undo toast. Closing only clears the notice: the
   * toast stays mounted so its timer still owns the commit, and the removal can
   * still be undone from the keyboard until the window ends.
   */
  hidden?: boolean;
  /** Called when the user closes an undo toast before its window ends. */
  onHide?: () => void;
}

interface ToastStore {
  toasts: AppToast[];
  addToast: (toast: Omit<AppToast, "id">) => string;
  updateToast: (id: string, patch: Partial<Pick<AppToast, "title" | "description" | "tone">>) => void;
  dismissToast: (id: string) => void;
  hideToast: (id: string) => void;
  /** Undoes the most recent action still inside its undo window. Returns whether there was one. */
  undoLatest: () => boolean;
  clearToasts: () => void;
}

let toastSequence = 0;

/** UX-19: hard cap on the toast stack (and the deferred queue). */
const TOAST_STACK_LIMIT = 20;

/**
 * UX-19: trim the stack to the cap, evicting the oldest entries. An evicted
 * toast still leaves through its onAutoCommit — silently dropping a
 * soft-delete toast would strand the task in pendingDeleteIds forever
 * (hidden from the list and undeletable).
 */
function capToasts(list: AppToast[]): AppToast[] {
  if (list.length <= TOAST_STACK_LIMIT) {
    return list;
  }
  for (const evicted of list.slice(TOAST_STACK_LIMIT)) {
    evicted.onAutoCommit?.();
  }
  return list.slice(0, TOAST_STACK_LIMIT);
}

/** The caller's commit behind each guarded one, so a keyed re-add can tell whether the commit changed. */
const callerAutoCommit = new WeakMap<() => void, () => void>();

/**
 * Makes commit and undo mutually exclusive for an undo toast, whichever runs
 * first. The toast component settles once per mount, but a toast removed from
 * the store stays mounted for its exit animation with its timer still armed, so
 * a commit could fire just after an undo. Guarding here means no caller has to
 * carry its own "settled" flag for that window.
 */
function guardSettlement(toast: Omit<AppToast, "id">): Omit<AppToast, "id"> {
  const { onAutoCommit, action } = toast;
  if (!onAutoCommit) return toast;
  let settled = false;
  const once = (run: () => void) => () => {
    if (settled) return;
    settled = true;
    run();
  };
  const guardedCommit = once(onAutoCommit);
  callerAutoCommit.set(guardedCommit, onAutoCommit);
  return {
    ...toast,
    onAutoCommit: guardedCommit,
    action: action ? { ...action, onClick: once(action.onClick) } : action,
  };
}

/**
 * Toasts created while a modal owned focus. They are kept out of `toasts` so the
 * viewport never renders them behind a scrim, where the user could not read them
 * and the auto-dismiss timer would run out before the dialog closed. Flushed when
 * the last modal unmounts, so the confirmation still arrives — just later.
 */
let deferredToasts: AppToast[] = [];

function flushDeferredToasts() {
  if (deferredToasts.length === 0) return;
  const ready = deferredToasts;
  deferredToasts = [];
  const current = useToastStore.getState().toasts;
  useToastStore.setState({ toasts: capToasts([...ready.reverse(), ...current]) });
}

subscribeModalFocus(() => {
  if (!isModalFocusActive()) flushDeferredToasts();
});

export const useToastStore = create<ToastStore>((set, get) => ({
  toasts: [],
  addToast: (input) => {
    // If a toast with the same business key already exists, update it instead
    // of creating a duplicate. This prevents toast spam during bulk operations.
    if (input.key) {
      const existing = get().toasts.find((t) => t.key === input.key) ?? deferredToasts.find((t) => t.key === input.key);
      if (existing) {
        // Replacing a soft-delete toast must still commit the previous action
        // so pending deletes are not left without a commit path. The same
        // commit re-added keeps its guard, and with it its settled state.
        const sameCommit =
          existing.onAutoCommit !== undefined && callerAutoCommit.get(existing.onAutoCommit) === input.onAutoCommit;
        if (existing.onAutoCommit && !sameCommit) existing.onAutoCommit();
        const toast = sameCommit
          ? { ...input, onAutoCommit: existing.onAutoCommit, action: existing.action }
          : guardSettlement(input);
        // A replacement is new news, so it is shown even if the previous one was closed.
        const patchIn = (list: AppToast[]) =>
          list.map((t) => (t.id === existing.id ? { ...t, ...toast, hidden: toast.hidden ?? false } : t));
        if (deferredToasts.some((t) => t.id === existing.id)) {
          deferredToasts = patchIn(deferredToasts);
        } else {
          set((state) => ({ toasts: patchIn(state.toasts) }));
        }
        return existing.id;
      }
    }
    const id = `toast-${Date.now()}-${toastSequence++}`;
    const created: AppToast = { ...guardSettlement(input), id };
    // Errors are not deferred: they may explain why a control inside the open
    // dialog is not responding, so hiding them would strand the user.
    if (created.tone !== "error" && isModalFocusActive()) {
      deferredToasts = capToasts([created, ...deferredToasts]);
      return id;
    }
    set({ toasts: capToasts([created, ...get().toasts]) });
    return id;
  },
  updateToast: (id, patch) => {
    deferredToasts = deferredToasts.map((toast) => (toast.id === id ? { ...toast, ...patch } : toast));
    set((state) => ({
      toasts: state.toasts.map((toast) => (toast.id === id ? { ...toast, ...patch } : toast)),
    }));
  },
  dismissToast: (id) => {
    deferredToasts = deferredToasts.filter((toast) => toast.id !== id);
    set((state) => ({
      toasts: state.toasts.filter((toast) => toast.id !== id),
    }));
  },
  hideToast: (id) => {
    set((state) => ({
      toasts: state.toasts.map((toast) => (toast.id === id ? { ...toast, hidden: true } : toast)),
    }));
  },
  undoLatest: () => {
    // The stack is newest-first, so the first undoable toast is the last removal.
    const target = get().toasts.find((toast) => toast.onAutoCommit && toast.action);
    if (!target) return false;
    // Undo first: the removed toast stays mounted for its exit animation with
    // its timer still armed, and guardSettlement turns that late commit into a
    // no-op only once the undo has run.
    target.action?.onClick();
    set((state) => ({ toasts: state.toasts.filter((toast) => toast.id !== target.id) }));
    return true;
  },
  clearToasts: () => {
    // Dismissing the stack accepts pending soft-deletes (same as X / timeout).
    for (const toast of get().toasts) {
      toast.onAutoCommit?.();
    }
    for (const toast of deferredToasts) {
      toast.onAutoCommit?.();
    }
    deferredToasts = [];
    set({ toasts: [] });
  },
}));
