import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ToastViewport } from "@/components/ui/toast";
import { UNDO_TOAST_TIMEOUT_MS, useToastStore } from "@/stores/toast-store";

vi.mock("react-i18next", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react-i18next")>();
  return {
    ...actual,
    useTranslation: () => ({
      t: (key: string, values?: Record<string, string | number>) =>
        values ? `${key} ${Object.values(values).join(" ")}` : key,
      i18n: { language: "en" },
    }),
  };
});

vi.mock("motion/react", async () => {
  const React = await import("react");
  return {
    AnimatePresence: ({ children }: { children: React.ReactNode }) =>
      React.createElement(React.Fragment, null, children),
    motion: {
      div: (props: React.HTMLAttributes<HTMLDivElement> & { children?: React.ReactNode }) =>
        React.createElement("div", props),
    },
    useReducedMotion: () => true,
  };
});

describe("toast soft-delete lifecycle", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    useToastStore.setState({ toasts: [] });
  });

  afterEach(() => {
    useToastStore.setState({ toasts: [] });
    vi.useRealTimers();
  });

  it("commits on timeout and not before", () => {
    const onAutoCommit = vi.fn();
    const onUndo = vi.fn();

    render(<ToastViewport />);
    act(() => {
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted demo.zip",
        description: "Undo hint",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit,
        action: { label: "toast.undo", onClick: onUndo },
      });
    });

    act(() => {
      vi.advanceTimersByTime(UNDO_TOAST_TIMEOUT_MS - 1);
    });
    expect(onAutoCommit).not.toHaveBeenCalled();
    expect(onUndo).not.toHaveBeenCalled();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(onAutoCommit).toHaveBeenCalledTimes(1);
    expect(onUndo).not.toHaveBeenCalled();
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });

  it("hover pause delays commit so Undo stays available past the default window", () => {
    const onAutoCommit = vi.fn();
    const onUndo = vi.fn();

    render(<ToastViewport />);
    act(() => {
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted demo.zip",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit,
        action: { label: "toast.undo", onClick: onUndo },
      });
    });

    const toast = screen.getByRole("status");
    fireEvent.mouseEnter(toast);

    act(() => {
      vi.advanceTimersByTime(UNDO_TOAST_TIMEOUT_MS + 2_000);
    });
    expect(onAutoCommit).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "toast.undo" }));
    expect(onUndo).toHaveBeenCalledTimes(1);
    expect(onAutoCommit).not.toHaveBeenCalled();
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });

  it("dismiss X hides the notice and commits only when the window ends", () => {
    const onAutoCommit = vi.fn();
    const onUndo = vi.fn();
    const onHide = vi.fn();

    render(<ToastViewport />);
    act(() => {
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted demo.zip",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit,
        onHide,
        action: { label: "toast.undo", onClick: onUndo },
      });
    });

    act(() => {
      vi.advanceTimersByTime(2_000);
    });
    fireEvent.click(screen.getByRole("button", { name: "toast.dismiss" }));
    expect(onHide).toHaveBeenCalledTimes(1);
    expect(onAutoCommit).not.toHaveBeenCalled();
    expect(useToastStore.getState().toasts[0]?.hidden).toBe(true);
    expect(screen.getByText("Deleted demo.zip").closest('[role="status"]')).toHaveClass("hidden");

    act(() => {
      vi.advanceTimersByTime(UNDO_TOAST_TIMEOUT_MS - 2_000 - 1);
    });
    expect(onAutoCommit).not.toHaveBeenCalled();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(onAutoCommit).toHaveBeenCalledTimes(1);
    expect(onUndo).not.toHaveBeenCalled();
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });

  it("a hover-paused toast resumes its window once when X closes it", () => {
    const onAutoCommit = vi.fn();

    render(<ToastViewport />);
    act(() => {
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted demo.zip",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit,
        action: { label: "toast.undo", onClick: vi.fn() },
      });
    });

    const toast = screen.getByRole("status");
    fireEvent.mouseEnter(toast);
    act(() => {
      vi.advanceTimersByTime(UNDO_TOAST_TIMEOUT_MS + 5_000);
    });
    fireEvent.click(screen.getByRole("button", { name: "toast.dismiss", hidden: true }));
    fireEvent.mouseLeave(toast);
    expect(onAutoCommit).not.toHaveBeenCalled();

    act(() => {
      vi.advanceTimersByTime(UNDO_TOAST_TIMEOUT_MS);
    });
    expect(onAutoCommit).toHaveBeenCalledTimes(1);
  });

  it("undoLatest reverses the newest removal, even after its notice was closed", () => {
    const firstUndo = vi.fn();
    const secondUndo = vi.fn();
    const firstCommit = vi.fn();
    const secondCommit = vi.fn();

    render(<ToastViewport />);
    act(() => {
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted first.zip",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit: firstCommit,
        action: { label: "undo-first", onClick: firstUndo },
      });
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted second.zip",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit: secondCommit,
        action: { label: "undo-second", onClick: secondUndo },
      });
    });
    fireEvent.click(screen.getAllByRole("button", { name: "toast.dismiss" })[0]!);

    act(() => {
      expect(useToastStore.getState().undoLatest()).toBe(true);
    });
    expect(secondUndo).toHaveBeenCalledTimes(1);
    expect(firstUndo).not.toHaveBeenCalled();

    act(() => {
      vi.advanceTimersByTime(UNDO_TOAST_TIMEOUT_MS);
    });
    expect(secondCommit).not.toHaveBeenCalled();
    expect(firstCommit).toHaveBeenCalledTimes(1);

    act(() => {
      expect(useToastStore.getState().undoLatest()).toBe(false);
    });
  });

  it("blocks a commit that fires after undo, without the caller keeping its own flag", () => {
    // A toast removed from the store stays mounted for its exit animation with
    // its timer still armed. The late timer calls the callback the toast held.
    const onAutoCommit = vi.fn();
    const onUndo = vi.fn();
    useToastStore.getState().addToast({
      tone: "info",
      title: "Deleted demo.zip",
      durationMs: UNDO_TOAST_TIMEOUT_MS,
      onAutoCommit,
      action: { label: "toast.undo", onClick: onUndo },
    });
    const held = useToastStore.getState().toasts[0]!;

    expect(useToastStore.getState().undoLatest()).toBe(true);
    held.onAutoCommit?.();
    held.action?.onClick();

    expect(onUndo).toHaveBeenCalledTimes(1);
    expect(onAutoCommit).not.toHaveBeenCalled();
  });

  it("blocks an undo that arrives after the commit", () => {
    const onAutoCommit = vi.fn();
    const onUndo = vi.fn();
    useToastStore.getState().addToast({
      tone: "info",
      title: "Deleted demo.zip",
      durationMs: UNDO_TOAST_TIMEOUT_MS,
      onAutoCommit,
      action: { label: "toast.undo", onClick: onUndo },
    });
    const held = useToastStore.getState().toasts[0]!;

    held.onAutoCommit?.();
    held.action?.onClick();

    expect(onAutoCommit).toHaveBeenCalledTimes(1);
    expect(onUndo).not.toHaveBeenCalled();
  });

  it("a keyed replacement commits the removal it replaces and guards the new one separately", () => {
    const firstCommit = vi.fn();
    const secondCommit = vi.fn();
    const secondUndo = vi.fn();
    const add = (onAutoCommit: () => void, onClick: () => void) =>
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted",
        key: "bulk-soft-delete",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit,
        action: { label: "toast.undo", onClick },
      });

    add(firstCommit, vi.fn());
    add(secondCommit, secondUndo);
    expect(firstCommit).toHaveBeenCalledTimes(1);
    expect(useToastStore.getState().toasts).toHaveLength(1);

    // Re-adding the same commit is an update, not a new removal.
    add(secondCommit, secondUndo);
    expect(secondCommit).not.toHaveBeenCalled();

    expect(useToastStore.getState().undoLatest()).toBe(true);
    expect(secondUndo).toHaveBeenCalledTimes(1);
    expect(secondCommit).not.toHaveBeenCalled();
  });

  it("clearAll button commits pending soft-deletes", () => {
    const onAutoCommit = vi.fn();
    const onUndo = vi.fn();

    render(<ToastViewport />);
    act(() => {
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted a.zip",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit,
        action: { label: "toast.undo", onClick: onUndo },
      });
      useToastStore.getState().addToast({
        tone: "info",
        title: "Ordinary notice",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
      });
    });

    fireEvent.click(screen.getByRole("button", { name: "toast.clearAll" }));
    expect(onAutoCommit).toHaveBeenCalledTimes(1);
    expect(onUndo).not.toHaveBeenCalled();
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });

  it("showMore expands without committing Undo toasts", () => {
    const onAutoCommit = vi.fn();

    render(<ToastViewport />);
    act(() => {
      useToastStore.getState().addToast({
        tone: "info",
        title: "Undo toast",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit,
        action: { label: "toast.undo", onClick: vi.fn() },
      });
      for (let i = 0; i < 5; i += 1) {
        useToastStore.getState().addToast({
          tone: "info",
          title: `Notice ${i}`,
          durationMs: UNDO_TOAST_TIMEOUT_MS,
        });
      }
    });

    expect(screen.getByText("Undo toast")).toBeInTheDocument();
    const showMore = screen.getByRole("button", { name: /toast\.showMore/ });
    fireEvent.click(showMore);
    expect(onAutoCommit).not.toHaveBeenCalled();
    expect(screen.getByText("Notice 4")).toBeInTheDocument();
    expect(useToastStore.getState().toasts.length).toBeGreaterThan(4);
  });

  it("keeps multiple Undo toasts independently actionable", () => {
    const firstUndo = vi.fn();
    const secondUndo = vi.fn();
    const firstCommit = vi.fn();
    const secondCommit = vi.fn();

    render(<ToastViewport />);
    act(() => {
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted first.zip",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit: firstCommit,
        action: { label: "undo-first", onClick: firstUndo },
      });
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted second.zip",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit: secondCommit,
        action: { label: "undo-second", onClick: secondUndo },
      });
    });

    fireEvent.click(screen.getByRole("button", { name: "undo-first" }));
    expect(firstUndo).toHaveBeenCalledTimes(1);
    expect(secondUndo).not.toHaveBeenCalled();
    expect(firstCommit).not.toHaveBeenCalled();
    expect(secondCommit).not.toHaveBeenCalled();
  });

  it("Undo settles once and blocks a later commit", () => {
    let settled = false;
    const onAutoCommit = vi.fn(() => {
      if (settled) return;
      settled = true;
    });
    const onUndo = vi.fn(() => {
      if (settled) return;
      settled = true;
    });

    render(<ToastViewport />);
    act(() => {
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted demo.zip",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit,
        action: { label: "toast.undo", onClick: onUndo },
      });
    });

    fireEvent.click(screen.getByRole("button", { name: "toast.undo" }));
    expect(onUndo).toHaveBeenCalledTimes(1);
    expect(onAutoCommit).not.toHaveBeenCalled();

    act(() => {
      vi.advanceTimersByTime(UNDO_TOAST_TIMEOUT_MS + 1_000);
    });
    expect(onAutoCommit).not.toHaveBeenCalled();
  });

  it("evicting a toast past the stack cap still commits it (UX-19)", () => {
    // The 21st toast evicts the oldest one. Pre-UX-19 the eviction was a raw
    // slice() that dropped the evicted toast's onAutoCommit, stranding the
    // soft-deleted task in pendingDeleteIds (hidden and undeletable).
    const commits: Array<ReturnType<typeof vi.fn>> = [];
    render(<ToastViewport />);
    act(() => {
      for (let i = 0; i < 21; i += 1) {
        const onAutoCommit = vi.fn();
        commits.push(onAutoCommit);
        useToastStore.getState().addToast({
          tone: "info",
          title: `Deleted file-${i}.zip`,
          durationMs: UNDO_TOAST_TIMEOUT_MS,
          onAutoCommit,
        });
      }
    });
    // The oldest toast was evicted and must have left through its commit.
    expect(commits[0]).toHaveBeenCalledTimes(1);
    // The remaining 20 stay visible and uncommitted.
    expect(commits[1]).not.toHaveBeenCalled();
    expect(useToastStore.getState().toasts).toHaveLength(20);
  });

  it("an unrelated store update does not restart the dismiss timer (UX-21)", () => {
    // Pre-UX-21 the viewport's inline onDismiss arrow gave ToastItem a new
    // settle identity on every render, so ANY toast update restarted the
    // auto-dismiss window. Here an unrelated toast is added mid-window; the
    // first toast must still commit exactly 7s after IT appeared.
    const onAutoCommit = vi.fn();
    render(<ToastViewport />);
    act(() => {
      useToastStore.getState().addToast({
        tone: "info",
        title: "Deleted demo.zip",
        durationMs: UNDO_TOAST_TIMEOUT_MS,
        onAutoCommit,
      });
    });

    act(() => {
      vi.advanceTimersByTime(3_000);
      useToastStore.getState().addToast({
        tone: "info",
        title: "Unrelated notice",
      });
    });

    // The unrelated toast's own window: 4.8s from now.
    act(() => {
      vi.advanceTimersByTime(UNDO_TOAST_TIMEOUT_MS - 3_000 - 1);
    });
    expect(onAutoCommit).not.toHaveBeenCalled();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(onAutoCommit).toHaveBeenCalledTimes(1);
  });
});
