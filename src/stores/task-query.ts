import type { ListTasksCursorInput, ListTasksInput, TaskFailureCategory } from "@/generated/bindings";
import { sanitizeUrlForDisplay } from "@/lib/utils";
import type { Task } from "@/types/task";

import type { FileTypeFilter, NavFilter, TaskFilters, TaskSortDirection, TaskSortKey } from "./task-data-store";

export interface TaskQuerySnapshot {
  nav: NavFilter;
  search: string;
  sortKey: TaskSortKey;
  sortDirection: TaskSortDirection;
  filters: TaskFilters;
  page: number;
  pageSize: number;
}

export function buildTaskPageInput(state: TaskQuerySnapshot, page = state.page): ListTasksInput {
  return {
    nav: state.nav,
    search: state.search,
    sortKey: state.sortKey,
    sortDirection: state.sortDirection,
    fileType: state.filters.fileType,
    source: state.filters.source,
    failure: state.filters.failure,
    resume: state.filters.resume,
    page,
    pageSize: state.pageSize,
  };
}

export function buildTaskCursorInput(state: TaskQuerySnapshot, cursor: string | null = null): ListTasksCursorInput {
  return {
    nav: state.nav,
    search: state.search,
    sortKey: state.sortKey,
    sortDirection: state.sortDirection,
    fileType: state.filters.fileType,
    source: state.filters.source,
    failureCategory: state.filters.failure,
    resume: state.filters.resume,
    cursor,
    pageSize: state.pageSize,
  };
}

export function mergePagedTasks(current: Task[], incoming: Task[]): Task[] {
  const byId = new Map(current.map((task) => [task.id, task] as const));
  const order = current.map((task) => task.id);
  for (const task of incoming) {
    if (!byId.has(task.id)) order.push(task.id);
    byId.set(task.id, task);
  }
  return order.map((id) => byId.get(id)).filter((task): task is Task => Boolean(task));
}

/** Keep in-flight progress when a DB refresh lags behind live events. */
export function mergeTasksFromServer(current: Task[], fresh: Task[]): Task[] {
  const liveById = new Map(
    current
      .filter((task) => task.status === "downloading" || task.status === "retrying")
      .map((task) => [task.id, task] as const),
  );

  return fresh.map((task) => {
    const live = liveById.get(task.id);
    if (!live) return task;
    return {
      ...task,
      downloadedBytes: Math.max(task.downloadedBytes, live.downloadedBytes),
      speedBps: live.speedBps > 0 ? live.speedBps : task.speedBps,
      connectionCount: live.connectionCount > 0 ? live.connectionCount : task.connectionCount,
      status: live.status,
    };
  });
}

export function filterTasks(
  tasks: Task[],
  nav: NavFilter,
  search: string,
  sortKey: TaskSortKey = "updated_at",
  sortDirection: TaskSortDirection = "desc",
  filters: TaskFilters = {
    fileType: "all",
    source: "all",
    failure: "all",
    resume: "all",
  },
): Task[] {
  const snapshot: ListQueryMembership = { nav, search, filters };
  return tasks
    .filter((task) => taskMatchesListQuery(task, snapshot))
    .sort((a, b) => compareTasks(a, b, sortKey, sortDirection));
}

/** Membership fields for ARC-08 view reconcile (mirrors TaskList cursor input). */
export type ListQueryMembership = {
  nav: NavFilter;
  search: string;
  filters: TaskFilters;
};

/**
 * Effective list query as TaskList builds `listTasksCursor` input — the Queue
 * workspace clears facet filters so membership matches server pages. The
 * attention view is an ordinary filtered list now, so it keeps them.
 */
export function effectiveListQueryMembership(
  nav: NavFilter,
  search: string,
  filters: TaskFilters,
): ListQueryMembership {
  if (nav === "queue") {
    return {
      nav,
      search,
      filters: {
        fileType: "all",
        source: "all",
        failure: "all",
        resume: "all",
      },
    };
  }
  return { nav, search, filters };
}

/** Whether a task belongs in the current list query result set. */
export function taskMatchesListQuery(task: Task, snapshot: ListQueryMembership): boolean {
  const { nav, search, filters } = snapshot;
  if (nav === "downloading" && task.status !== "downloading" && task.status !== "retrying") {
    return false;
  }
  if (nav === "paused" && task.status !== "paused") return false;
  if (nav === "queue" && task.status !== "queued") return false;
  if (nav === "attention" && task.status !== "needs_attention") return false;
  if (nav === "issues" && task.status !== "needs_attention" && task.status !== "failed") return false;
  if (nav === "completed" && task.status !== "completed") return false;
  if (nav === "failed" && task.status !== "failed") return false;
  if (nav === "settings" || nav === "about") return false;

  const query = search.trim().toLowerCase();
  if (query) {
    const haystack = [
      task.fileName.toLowerCase(),
      task.sourceKey.toLowerCase(),
      sanitizeUrlForDisplay(task.url).toLowerCase(),
      task.protocol.toLowerCase(),
    ];
    if (!haystack.some((value) => value.includes(query))) return false;
  }

  if (filters.fileType !== "all" && taskFileType(task) !== filters.fileType) {
    return false;
  }
  if (filters.source !== "all" && task.sourceKey !== filters.source) {
    return false;
  }
  if (filters.failure !== "all" && failureKind(task) !== filters.failure) {
    return false;
  }
  if (filters.resume === "resumable" && !task.supportsResume) return false;
  if (filters.resume === "single_connection" && task.supportsResume) return false;
  return true;
}

export function taskFileType(task: Task): FileTypeFilter {
  const name = task.fileName.toLowerCase();
  const contentType = task.contentType?.toLowerCase() ?? "";
  if (contentType.includes("zip") || /\.(zip|rar|7z|tar|gz|bz2|xz)$/i.test(name)) {
    return "archive";
  }
  if (contentType.startsWith("image/") || /\.(png|jpg|jpeg|gif|webp|avif|svg)$/i.test(name)) {
    return "image";
  }
  if (contentType.startsWith("video/") || /\.(mp4|mkv|mov|webm|avi)$/i.test(name)) {
    return "video";
  }
  if (/\.(pdf|doc|docx|xls|xlsx|ppt|pptx|txt|md)$/i.test(name)) {
    return "document";
  }
  if (/\.(exe|msi|dmg|pkg|deb|rpm|appimage)$/i.test(name)) {
    return "app";
  }
  return "other";
}

export function failureKind(task: Task): TaskFailureCategory | "none" {
  if (task.status !== "failed" && task.status !== "needs_attention") return "none";
  if (task.failureCategory) return task.failureCategory;
  return failureCategoryFromCode(task.errorCode);
}

/** Keep legacy rows and browser fixtures on the same code-based taxonomy as Rust. */
export function failureCategoryFromCode(code: string | null | undefined): TaskFailureCategory {
  if (!code) return "other";
  if (code === "remote_changed") return "remote_changed";
  if (code === "resume_unavailable") return "resume_unavailable";
  if (code === "temp_file_missing" || code === "temp_file_smaller_than_progress") return "temp_file";
  if (code === "disk_write_failed") return "disk_write";
  if (code === "auth_headers_expired" || code === "auth_headers_unavailable") return "auth";
  if (code.startsWith("hls_")) return "hls";
  if (code.startsWith("dash_")) return "dash";
  if (code.startsWith("metalink_")) return "metalink";
  if (code.startsWith("bt_")) return "bt";
  if (code.startsWith("ftp_")) return "ftp";
  if (code.startsWith("sftp_")) return "sftp";
  if (code.startsWith("webdav_")) return "webdav";
  if (code.startsWith("proxy_")) return "proxy";
  if (code.startsWith("schedule_")) return "schedule";
  if (code.startsWith("http_") || code === "server_rate_limited") return "http";
  return "other";
}

/**
 * The default list order: what needs the user, what is moving, what is waiting
 * its turn, what is on hold, what is done. Mirrors STATUS_GROUP_SQL in
 * src-tauri/src/db/task_records.rs.
 */
export function statusGroup(status: Task["status"]): number {
  switch (status) {
    case "needs_attention":
    case "failed":
      return 0;
    case "downloading":
    case "retrying":
    case "waiting_network":
      return 1;
    case "queued":
      return 2;
    case "paused":
      return 3;
    case "completed":
      return 4;
    default:
      return 5;
  }
}

function statusGroupTime(task: Pick<Task, "completedAt" | "createdAt">): string {
  return task.completedAt ?? task.createdAt;
}

/** Whether a task's place in the status-group order differs between two versions of it. */
export function statusGroupPlaceChanged(before: Task, after: Task): boolean {
  return statusGroup(before.status) !== statusGroup(after.status) || statusGroupTime(before) !== statusGroupTime(after);
}

export function compareTasks(a: Task, b: Task, sortKey: TaskSortKey, direction: TaskSortDirection): number {
  if (sortKey === "status") {
    const group = statusGroup(a.status) - statusGroup(b.status);
    if (group !== 0) return direction === "asc" ? group : -group;
    // A group always reads newest first. SQLite compares these as text, so this does too.
    const timeA = statusGroupTime(a);
    const timeB = statusGroupTime(b);
    if (timeA !== timeB) return timeA < timeB ? 1 : -1;
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  }
  const multiplier = direction === "asc" ? 1 : -1;
  let result = 0;
  switch (sortKey) {
    case "created_at":
      result = Date.parse(a.createdAt) - Date.parse(b.createdAt);
      break;
    case "file_size":
      result = a.totalSize - b.totalSize;
      break;
    case "progress":
      result = progressValue(a) - progressValue(b);
      break;
    case "speed":
      result = a.speedBps - b.speedBps;
      break;
    default:
      result = Date.parse(a.updatedAt) - Date.parse(b.updatedAt);
      break;
  }
  return result === 0 ? a.fileName.localeCompare(b.fileName) : result * multiplier;
}

function progressValue(task: Task): number {
  return task.totalSize > 0 ? task.downloadedBytes / task.totalSize : 0;
}
