import { beforeEach, describe, expect, it } from "vitest";

import type { Task } from "@/types/task";

import { useTaskDataStore } from "./task-data-store";
import { useTaskUIStore } from "./task-ui-store";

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

const ACTIVE = makeTask({ id: "active", status: "downloading", createdAt: "2026-03-01T00:00:00+00:00" });
const QUEUED = makeTask({ id: "queued", status: "queued", createdAt: "2026-02-01T00:00:00+00:00" });
const DONE = makeTask({
  id: "done",
  status: "completed",
  createdAt: "2026-01-01T00:00:00+00:00",
  completedAt: "2026-01-02T00:00:00+00:00",
});

function loadRows(tasks: Task[]) {
  useTaskDataStore.getState().setTaskCursorPage(tasks, tasks.length, null, { sources: [], failureCategories: [] });
}

function progress(task: Task, status: Task["status"], downloadedBytes = task.downloadedBytes) {
  return {
    taskId: task.id,
    downloadedBytes: String(downloadedBytes),
    totalSize: String(task.totalSize),
    speedBps: "0",
    connectionCount: 0,
    status,
  };
}

const order = () => useTaskDataStore.getState().taskIds;
const stale = () => useTaskDataStore.getState().listOrderStale;

describe("task-data-store list order", () => {
  beforeEach(() => {
    useTaskUIStore.setState({
      nav: "all",
      search: "",
      filters: { fileType: "all", source: "all", failure: "all", resume: "all" },
      sortKey: "status",
      sortDirection: "asc",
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
    loadRows([ACTIVE, QUEUED, DONE]);
  });

  it("keeps a row in place until the order is settled, then moves it to its group", () => {
    useTaskDataStore.getState().patchTasksBatch([progress(ACTIVE, "failed"), progress(DONE, "completed")]);
    useTaskDataStore.getState().patchTasksBatch([progress(QUEUED, "failed")]);

    expect(stale()).toBe(true);
    expect(order()).toEqual(["active", "queued", "done"]);

    useTaskDataStore.getState().settleListOrder();

    expect(stale()).toBe(false);
    // Newest first inside the needs-you group.
    expect(order()).toEqual(["active", "queued", "done"]);
    expect(useTaskDataStore.getState().taskIndexById.queued).toBe(1);

    useTaskDataStore.getState().patchTasksBatch([progress(ACTIVE, "paused")]);
    useTaskDataStore.getState().settleListOrder();
    expect(order()).toEqual(["queued", "active", "done"]);
    expect(useTaskDataStore.getState().tasks.map((task) => task.id)).toEqual(["queued", "active", "done"]);
    expect(useTaskDataStore.getState().taskIndexById.active).toBe(1);
  });

  it("does not disturb the order for progress or a status inside the same group", () => {
    useTaskDataStore.getState().patchTasksBatch([progress(ACTIVE, "downloading", 50)]);
    expect(stale()).toBe(false);

    useTaskDataStore.getState().patchTasksBatch([progress(ACTIVE, "retrying", 60)]);
    expect(stale()).toBe(false);
  });

  it("files a task that just finished at the top of the finished group, and takes it back on restart", () => {
    useTaskDataStore.getState().patchTasksBatch([progress(ACTIVE, "completed", 100)]);
    expect(useTaskDataStore.getState().taskById.active.completedAt).toBeTruthy();

    useTaskDataStore.getState().settleListOrder();
    expect(order()).toEqual(["queued", "active", "done"]);

    // A restart clears the finish time, so the row returns to the active group.
    useTaskDataStore.getState().upsertTask({
      ...useTaskDataStore.getState().taskById.active,
      status: "downloading",
      completedAt: null,
    });
    expect(stale()).toBe(true);
    useTaskDataStore.getState().settleListOrder();
    expect(order()).toEqual(["active", "queued", "done"]);
  });

  it("marks the order stale from full task updates as well", () => {
    useTaskDataStore.getState().upsertTask({ ...DONE, status: "failed", completedAt: null });
    expect(stale()).toBe(true);
    useTaskDataStore.getState().settleListOrder();
    expect(order()).toEqual(["done", "active", "queued"]);

    useTaskDataStore.getState().upsertTasksBatch([{ ...QUEUED, status: "paused" }]);
    expect(stale()).toBe(true);
  });

  it("clears a pending settle when the server returns a fresh first page", () => {
    useTaskDataStore.getState().patchTasksBatch([progress(ACTIVE, "failed")]);
    expect(stale()).toBe(true);

    loadRows([{ ...ACTIVE, status: "failed" }, QUEUED, DONE]);
    expect(stale()).toBe(false);
  });

  it("leaves other sorts to the server, which alone knows their order", () => {
    useTaskUIStore.setState({ sortKey: "updated_at", sortDirection: "desc" });

    useTaskDataStore.getState().patchTasksBatch([progress(ACTIVE, "failed")]);

    expect(stale()).toBe(false);
  });

  it("does not apply the status groups to the Queue view", () => {
    useTaskUIStore.setState({ nav: "queue" });
    loadRows([QUEUED]);

    useTaskDataStore.getState().upsertTask({ ...QUEUED, status: "queued", queuePosition: "9" });

    expect(stale()).toBe(false);
    expect(useTaskDataStore.getState().viewReloadToken).toBe(1);
  });

  it("does not reload for a queue position the current order does not read", () => {
    useTaskDataStore.getState().upsertTask({ ...QUEUED, queuePosition: "9" });
    useTaskDataStore.getState().upsertTasksBatch([{ ...ACTIVE, queuePosition: "9" }]);
    expect(useTaskDataStore.getState().viewReloadToken).toBe(0);

    useTaskUIStore.setState({ sortKey: "updated_at", sortDirection: "desc" });
    useTaskDataStore.getState().upsertTask({ ...QUEUED, queuePosition: "10" });
    expect(useTaskDataStore.getState().viewReloadToken).toBe(1);
  });

  it("opens on the status groups", () => {
    const initial = useTaskUIStore.getInitialState();
    expect(initial.sortKey).toBe("status");
    expect(initial.sortDirection).toBe("asc");
  });
});
