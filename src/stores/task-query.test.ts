import { describe, expect, it } from "vitest";

import type { Task } from "@/types/task";

import {
  buildTaskCursorInput,
  failureCategoryFromCode,
  failureKind,
  filterTasks,
  mergeTasksFromServer,
  statusGroupPlaceChanged,
  type TaskQuerySnapshot,
  taskFileType,
} from "./task-query";
import { normalizeTaskStatsSnapshot } from "./task-store";

const baseQuery: TaskQuerySnapshot = {
  nav: "all",
  search: "",
  sortKey: "updated_at",
  sortDirection: "desc",
  filters: {
    fileType: "all",
    source: "all",
    failure: "all",
    resume: "all",
  },
  page: 0,
  pageSize: 50,
};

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
    status: "queued",
    etag: null,
    lastModified: null,
    contentType: null,
    supportsResume: true,
    supportsParallel: true,
    supportsMultiFile: false,
    sourceKey: "manual",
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

describe("task query helpers", () => {
  it("builds cursor input with the backend failureCategory field", () => {
    expect(
      buildTaskCursorInput({
        ...baseQuery,
        filters: { ...baseQuery.filters, failure: "http" },
      }),
    ).toMatchObject({
      failureCategory: "http",
      cursor: null,
      pageSize: 50,
    });
  });

  it("preserves live progress when refreshed task rows lag behind events", () => {
    const current = [
      makeTask({
        id: "task-1",
        status: "downloading",
        downloadedBytes: 72,
        speedBps: 2048,
        connectionCount: 4,
      }),
    ];
    const fresh = [
      makeTask({
        id: "task-1",
        status: "queued",
        downloadedBytes: 16,
        speedBps: 0,
        connectionCount: 0,
      }),
    ];

    expect(mergeTasksFromServer(current, fresh)[0]).toMatchObject({
      status: "downloading",
      downloadedBytes: 72,
      speedBps: 2048,
      connectionCount: 4,
    });
  });

  it("filters by nav, search, source, failure, and resume state", () => {
    const tasks = [
      makeTask({
        id: "task-http",
        fileName: "movie.mp4",
        sourceKey: "browser",
        status: "failed",
        failureCategory: "http",
        supportsResume: false,
        updatedAt: "2026-01-03T00:00:00.000Z",
      }),
      makeTask({
        id: "task-disk",
        fileName: "archive.zip",
        status: "failed",
        failureCategory: "disk_write",
        updatedAt: "2026-01-02T00:00:00.000Z",
      }),
      makeTask({
        id: "task-active",
        fileName: "movie-active.mp4",
        sourceKey: "browser",
        status: "downloading",
        updatedAt: "2026-01-04T00:00:00.000Z",
      }),
    ];

    expect(
      filterTasks(tasks, "failed", "movie", "updated_at", "desc", {
        fileType: "video",
        source: "browser",
        failure: "http",
        resume: "single_connection",
      }).map((task) => task.id),
    ).toEqual(["task-http"]);
  });

  describe("status group order", () => {
    const ids = (tasks: Task[], direction: "asc" | "desc" = "asc") =>
      filterTasks(tasks, "all", "", "status", direction).map((task) => task.id);

    it("puts what needs the user first and what is done last", () => {
      const tasks = (
        [
          "completed",
          "paused",
          "queued",
          "waiting_network",
          "retrying",
          "downloading",
          "failed",
          "needs_attention",
        ] as const
      ).map((status) => makeTask({ id: status, status }));

      expect(ids(tasks).slice(0, 2).sort()).toEqual(["failed", "needs_attention"]);
      expect(ids(tasks).slice(2, 5).sort()).toEqual(["downloading", "retrying", "waiting_network"]);
      expect(ids(tasks).slice(5)).toEqual(["queued", "paused", "completed"]);
    });

    it("reads newest first inside a group, by finish time once a task is done", () => {
      const tasks = [
        makeTask({ id: "older", status: "downloading", createdAt: "2026-01-01T00:00:00+00:00" }),
        makeTask({ id: "newer", status: "downloading", createdAt: "2026-02-01T00:00:00+00:00" }),
        makeTask({
          id: "finished-last",
          status: "completed",
          createdAt: "2025-01-01T00:00:00+00:00",
          completedAt: "2026-03-01T00:00:00+00:00",
        }),
        makeTask({
          id: "finished-first",
          status: "completed",
          createdAt: "2026-02-15T00:00:00+00:00",
          completedAt: "2026-02-20T00:00:00+00:00",
        }),
      ];

      expect(ids(tasks)).toEqual(["newer", "older", "finished-last", "finished-first"]);
      // Descending flips the groups, not the order inside them.
      expect(ids(tasks, "desc")).toEqual(["finished-last", "finished-first", "newer", "older"]);
    });

    it("does not move a row when only its update time changes", () => {
      const first = makeTask({ id: "a", status: "downloading", updatedAt: "2026-01-01T00:00:00+00:00" });
      const second = makeTask({ id: "b", status: "downloading", updatedAt: "2026-01-01T00:00:00+00:00" });
      const bumped = { ...second, updatedAt: "2026-06-01T00:00:00+00:00" };

      expect(ids([first, second])).toEqual(["a", "b"]);
      expect(ids([first, bumped])).toEqual(["a", "b"]);
      expect(statusGroupPlaceChanged(second, bumped)).toBe(false);
      expect(statusGroupPlaceChanged(second, { ...second, status: "paused" })).toBe(true);
      expect(statusGroupPlaceChanged(second, { ...second, status: "retrying" })).toBe(false);
    });
  });

  it("keeps queued, attention, and failed workspaces distinct", () => {
    const tasks = [
      makeTask({ id: "queued", status: "queued" }),
      makeTask({ id: "attention", status: "needs_attention" }),
      makeTask({ id: "failed", status: "failed" }),
    ];

    expect(filterTasks(tasks, "queue", "").map((task) => task.id)).toEqual(["queued"]);
    expect(filterTasks(tasks, "attention", "").map((task) => task.id)).toEqual(["attention"]);
    expect(filterTasks(tasks, "failed", "").map((task) => task.id)).toEqual(["failed"]);
  });

  it("classifies file and failure kinds from task metadata", () => {
    expect(taskFileType(makeTask({ fileName: "photo.webp" }))).toBe("image");
    expect(
      failureKind(
        makeTask({
          status: "failed",
          errorCode: "disk_write_failed",
        }),
      ),
    ).toBe("disk_write");
  });

  it("uses stable error codes for legacy failure classification", () => {
    expect(failureCategoryFromCode("task_credentials_invalid")).toBe("other");
    expect(failureCategoryFromCode("auth_headers_expired")).toBe("auth");
    expect(failureCategoryFromCode("http_not_found")).toBe("http");
    expect(failureCategoryFromCode("bt_runtime_failed")).toBe("bt");
    expect(failureCategoryFromCode("unrecognized_code")).toBe("other");
    expect(
      failureKind(
        makeTask({
          status: "failed",
          errorCode: "disk_write_failed",
          errorMessage: "写入失败",
        }),
      ),
    ).toBe("disk_write");
    expect(
      failureKind(
        makeTask({
          status: "failed",
          errorCode: null,
          errorMessage: "Remote file changed",
        }),
      ),
    ).toBe("other");
  });

  it("normalizes backend task stats snapshots for global counters", () => {
    expect(
      normalizeTaskStatsSnapshot({
        all: "120",
        active: "2",
        queued: "4",
        attention: "3",
        paused: "5",
        waitingNetwork: "1",
        completed: "100",
        failed: "9",
        totalSpeed: "4096",
        totalDownloaded: "2048",
        totalBytes: "8192",
        featuredTaskId: "task-fast",
      }),
    ).toMatchObject({
      all: 120,
      active: 2,
      queued: 4,
      attention: 3,
      totalSpeed: 4096,
      totalDownloaded: 2048,
      totalBytes: 8192,
      featuredTaskId: "task-fast",
    });
  });
});
