import { beforeEach, describe, expect, it } from "vitest";

import { useTaskDataStore, useTaskUIStore } from "@/stores/task-store";
import type { Task } from "@/types/task";

import { applyFullQueueRefresh } from "./use-task-events";

function makeTask(overrides: Partial<Task> = {}): Task {
  const now = "2026-01-01T00:00:00.000Z";
  return {
    id: "task-1",
    url: "https://example.com/file.bin",
    finalUrl: null,
    protocol: "http",
    taskKind: "single_file",
    fileName: "file.bin",
    saveDir: "D:\\Downloads",
    tempPath: null,
    finalPath: null,
    totalSize: 100,
    downloadedBytes: 0,
    status: "completed",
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
    files: [],
    createdAt: now,
    updatedAt: now,
    ...overrides,
  };
}

const FIRST = makeTask({ id: "first", status: "queued", createdAt: "2026-02-01T00:00:00+00:00" });
const SECOND = makeTask({ id: "second", status: "downloading", createdAt: "2026-01-01T00:00:00+00:00" });

function page(items: Task[]) {
  return { items, minimumTotal: items.length, nextCursor: null, filterOptions: { sources: [], failureCategories: [] } };
}

describe("full queue refresh", () => {
  beforeEach(() => {
    useTaskUIStore.setState({
      nav: "all",
      search: "",
      filters: { fileType: "all", source: "all", failure: "all", resume: "all" },
      sortKey: "status",
      sortDirection: "asc",
      listPointerHold: false,
    });
    useTaskDataStore.setState({
      tasks: [],
      taskIds: [],
      taskById: {},
      taskIndexById: {},
      total: 0,
      viewReloadToken: 0,
      listOrderStale: false,
    });
    useTaskDataStore.getState().setTaskCursorPage([FIRST, SECOND], 2, null, { sources: [], failureCategories: [] });
  });

  it("takes the server's order while the pointer is elsewhere", () => {
    applyFullQueueRefresh(page([SECOND, { ...FIRST, status: "paused" }]));

    expect(useTaskDataStore.getState().taskIds).toEqual(["second", "first"]);
    expect(useTaskDataStore.getState().viewReloadToken).toBe(0);
  });

  it("updates rows in place under the pointer and leaves the order for later", () => {
    useTaskUIStore.setState({ listPointerHold: true });

    applyFullQueueRefresh(page([SECOND, { ...FIRST, status: "paused" }]));

    const state = useTaskDataStore.getState();
    expect(state.taskIds).toEqual(["first", "second"]);
    expect(state.taskById.first.status).toBe("paused");
    expect(state.listOrderStale).toBe(true);
    expect(state.viewReloadToken).toBe(1);
  });

  it("does not bring back a status changed while the request was in flight", () => {
    // A live row keeps its status through a refresh, so a snapshot of the store from
    // before the request would restore "downloading" for a task paused since.
    useTaskDataStore.getState().upsertTask({ ...SECOND, status: "paused", speedBps: 0 });

    applyFullQueueRefresh(page([FIRST, { ...SECOND, status: "paused", speedBps: 0 }]));

    expect(useTaskDataStore.getState().taskById.second.status).toBe("paused");
  });
});
