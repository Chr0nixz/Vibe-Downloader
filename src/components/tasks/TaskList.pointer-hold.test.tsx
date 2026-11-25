import { act, fireEvent, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Task } from "@/types/task";

import { LIST_POINTER_HOLD_IDLE_MS, TaskList } from "./TaskList";

const listTasksCursor = vi.fn();

vi.mock("react-i18next", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react-i18next")>();
  return {
    ...actual,
    useTranslation: () => ({
      t: (key: string) => key,
      i18n: { language: "en" },
    }),
  };
});

vi.mock("motion/react", () => ({
  useReducedMotion: () => true,
}));

vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: () => ({
    getVirtualItems: () => [],
    getTotalSize: () => 0,
    scrollToOffset: vi.fn(),
    scrollToIndex: vi.fn(),
    measure: vi.fn(),
    measureElement: vi.fn(),
  }),
}));

vi.mock("@/lib/tauri", () => ({
  listTasksCursor: (...args: unknown[]) => listTasksCursor(...args),
}));

vi.mock("@/components/tasks/TaskRow", () => ({
  TaskRow: () => null,
}));

vi.mock("@/components/tasks/TaskContextMenu", () => ({
  ListContextMenu: ({ children }: { children: React.ReactNode }) => children,
}));

import { resetListQueryEpochForTests } from "@/lib/list-query-epoch";
import { useTaskDataStore, useTaskUIStore } from "@/stores/task-store";

function sampleTask(id: string, fileName: string): Task {
  return {
    id,
    url: `https://example.com/${id}`,
    finalUrl: `https://example.com/${id}`,
    protocol: "http",
    taskKind: "single_file",
    fileName,
    saveDir: "/tmp",
    tempPath: null,
    finalPath: `/tmp/${fileName}`,
    totalSize: 10,
    downloadedBytes: 0,
    status: "queued",
    etag: null,
    lastModified: null,
    contentType: null,
    supportsResume: true,
    supportsParallel: true,
    supportsMultiFile: false,
    sourceKey: "example.com",
    connectionCount: 0,
    speedBps: 0,
    taskSpeedLimitBps: null,
    priority: "normal",
    queuePosition: "0",
    categoryKey: null,
    obeySchedule: true,
    healthSummary: null,
    errorMessage: null,
    errorCode: null,
    recoveryActions: [],
    retryAfterAt: null,
    failureCategory: null,
    expectedHashSha256: null,
    actualHashSha256: null,
    hashStatus: "not_requested",
    hashError: null,
    hashVerifiedAt: null,
    checksums: [],
    createdAt: "2024-01-01T00:00:00Z",
    updatedAt: "2024-01-01T00:00:00Z",
    files: [],
  };
}

const noop = async () => {};

function renderList() {
  return render(
    <TaskList
      onToggleTransfer={noop}
      onRetry={noop}
      onFinishLiveRecording={noop}
      onOpenFile={noop}
      onOpenFolder={noop}
      onResolveAttention={noop}
      onDelete={noop}
      onNewDownload={noop}
      onBulkPause={noop}
      onBulkResume={noop}
      onBulkRetry={noop}
      onBulkDelete={noop}
      onBulkOpenFolder={noop}
      onBulkExport={noop}
      onOpenOnboarding={noop}
      onUpdateQueueOptions={async () => true}
    />,
  );
}

const PAGE = {
  items: [sampleTask("a", "a.bin"), sampleTask("b", "b.bin")],
  minimumTotal: 2,
  nextCursor: null,
  filterOptions: { sources: [], failureCategories: [] },
};

async function renderLoadedList() {
  const view = renderList();
  await waitFor(() => expect(useTaskDataStore.getState().taskIds).toEqual(["a", "b"]));
  const container = view.container.querySelector(".overflow-y-auto");
  if (!container) throw new Error("no scroll container");
  listTasksCursor.mockClear();
  return container;
}

function markOrderStale() {
  act(() => useTaskDataStore.setState({ listOrderStale: true }));
}

describe("TaskList pointer hold", () => {
  beforeEach(() => {
    resetListQueryEpochForTests();
    listTasksCursor.mockReset();
    listTasksCursor.mockResolvedValue(PAGE);
    useTaskDataStore.setState({
      tasks: [],
      taskIds: [],
      taskById: {},
      taskIndexById: {},
      nextCursor: null,
      hasMore: false,
      loading: false,
      error: null,
      total: 0,
      viewReloadToken: 0,
      listOrderStale: false,
      filterOptions: { sources: [], failureCategories: [] },
    });
    useTaskUIStore.setState({
      nav: "all",
      search: "",
      selectedId: null,
      selectedIds: [],
      sortKey: "status",
      sortDirection: "asc",
      listPointerHold: false,
      filters: { fileType: "all", source: "all", failure: "all", resume: "all" },
      pendingDeleteIds: [],
    });
  });

  afterEach(() => {
    resetListQueryEpochForTests();
  });

  it("settles a changed order at once while the pointer is elsewhere", async () => {
    await renderLoadedList();

    markOrderStale();

    await waitFor(() => expect(useTaskDataStore.getState().listOrderStale).toBe(false));
  });

  it("holds a changed order while the pointer is over the list and settles when it leaves", async () => {
    const container = await renderLoadedList();

    fireEvent.pointerEnter(container);
    expect(useTaskUIStore.getState().listPointerHold).toBe(true);
    markOrderStale();
    await act(async () => {});
    expect(useTaskDataStore.getState().listOrderStale).toBe(true);

    fireEvent.pointerLeave(container);
    expect(useTaskUIStore.getState().listPointerHold).toBe(false);
    await waitFor(() => expect(useTaskDataStore.getState().listOrderStale).toBe(false));
  });

  it("holds a background reload until the pointer leaves", async () => {
    const container = await renderLoadedList();

    fireEvent.pointerEnter(container);
    act(() => useTaskDataStore.getState().requestViewReload());
    await act(async () => {});
    expect(listTasksCursor).not.toHaveBeenCalled();

    fireEvent.pointerLeave(container);
    await waitFor(() => expect(listTasksCursor).toHaveBeenCalledTimes(1));
  });

  it("releases the hold once the pointer has rested, so a parked pointer does not freeze the list", async () => {
    const container = await renderLoadedList();

    vi.useFakeTimers();
    try {
      fireEvent.pointerEnter(container);
      markOrderStale();
      act(() => useTaskDataStore.getState().requestViewReload());

      // Moving again before the rest ends re-arms the hold.
      act(() => {
        vi.advanceTimersByTime(LIST_POINTER_HOLD_IDLE_MS - 1);
      });
      fireEvent.pointerMove(container);
      act(() => {
        vi.advanceTimersByTime(LIST_POINTER_HOLD_IDLE_MS - 1);
      });
      expect(useTaskUIStore.getState().listPointerHold).toBe(true);
      expect(useTaskDataStore.getState().listOrderStale).toBe(true);
      expect(listTasksCursor).not.toHaveBeenCalled();

      act(() => {
        vi.advanceTimersByTime(1);
      });
      expect(useTaskUIStore.getState().listPointerHold).toBe(false);
      expect(useTaskDataStore.getState().listOrderStale).toBe(false);
      expect(listTasksCursor).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not re-hold from a timer left over after the pointer left", async () => {
    const container = await renderLoadedList();

    vi.useFakeTimers();
    try {
      fireEvent.pointerEnter(container);
      fireEvent.pointerLeave(container);
      fireEvent.pointerEnter(container);
      // The first enter's timer was cancelled by the leave; only the second counts.
      act(() => {
        vi.advanceTimersByTime(LIST_POINTER_HOLD_IDLE_MS - 1);
      });
      expect(useTaskUIStore.getState().listPointerHold).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("runs a held reload as soon as the hold is released, for a row the user is waiting on", async () => {
    const container = await renderLoadedList();

    fireEvent.pointerEnter(container);
    act(() => {
      useTaskUIStore.getState().setListPointerHold(false);
      useTaskDataStore.getState().requestViewReload();
    });

    await waitFor(() => expect(listTasksCursor).toHaveBeenCalledTimes(1));
  });

  it("never holds back a query the user just changed", async () => {
    const container = await renderLoadedList();

    fireEvent.pointerEnter(container);
    act(() => useTaskUIStore.getState().setSort("created_at", "desc"));

    await waitFor(() => expect(listTasksCursor).toHaveBeenCalledTimes(1));
    expect(listTasksCursor.mock.calls[0][0]).toMatchObject({ sortKey: "created_at" });
  });

  it("drops the hold when the list goes away under a still pointer, or the window loses focus", async () => {
    const container = await renderLoadedList();

    fireEvent.pointerEnter(container);
    act(() => useTaskUIStore.getState().setNav("settings"));
    expect(useTaskUIStore.getState().listPointerHold).toBe(false);

    act(() => useTaskUIStore.getState().setNav("all"));
    await waitFor(() => expect(useTaskDataStore.getState().taskIds).toEqual(["a", "b"]));
    const nextContainer = document.querySelector(".overflow-y-auto");
    if (!nextContainer) throw new Error("no scroll container");
    fireEvent.pointerMove(nextContainer);
    expect(useTaskUIStore.getState().listPointerHold).toBe(true);

    act(() => {
      window.dispatchEvent(new Event("blur"));
    });
    expect(useTaskUIStore.getState().listPointerHold).toBe(false);
  });
});
