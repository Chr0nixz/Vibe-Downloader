import { create } from "zustand";

import type { ListTasksCursorInput, ListTasksInput, TaskFilterOptions, TaskStatsSnapshot } from "@/generated/bindings";
import type { Task } from "@/types/task";
import { parseByteCount } from "@/types/task";
import { normalizeTaskProgressPayload, type TaskProgressPayload } from "@/types/task-progress";
import { useSpeedHistoryStore } from "./speed-history-store";
import {
  buildTaskCursorInput,
  buildTaskPageInput,
  compareTasks,
  effectiveListQueryMembership,
  failureKind,
  statusGroupPlaceChanged,
  taskMatchesListQuery,
} from "./task-query";
import { useTaskUIStore } from "./task-ui-store";

/* ── Types ── */

export type NavFilter =
  | "all"
  | "downloading"
  | "queue"
  /** "Needs you": failed and needs-attention together (the sidebar entry). */
  | "issues"
  | "attention"
  | "paused"
  | "completed"
  | "failed"
  | "storage"
  | "recovery"
  | "backup"
  | "settings"
  | "about";

export type TaskSortKey = "updated_at" | "created_at" | "file_size" | "progress" | "speed" | "status" | "queue_order";

/** Status transition detected during a progress patch (PERF-03 toast path). */
export type TaskStatusTransition = {
  taskId: string;
  previousStatus: Task["status"];
  task: Task;
};

export type PatchTasksBatchResult = {
  statusTransitions: TaskStatusTransition[];
};

export type TaskSortDirection = "asc" | "desc";
export type FileTypeFilter = "all" | "archive" | "image" | "video" | "document" | "app" | "other";
export type ResumeFilter = "all" | "resumable" | "single_connection";

export interface TaskStats {
  all: number;
  active: number;
  queued: number;
  attention: number;
  paused: number;
  waitingNetwork: number;
  completed: number;
  failed: number;
  totalSpeed: number;
  totalDownloaded: number;
  totalBytes: number;
  featuredTaskId: string | null;
}

export interface TaskFilters {
  fileType: FileTypeFilter;
  source: string;
  failure: string;
  resume: ResumeFilter;
}

/* ── Helpers ── */

export const EMPTY_TASK_STATS: TaskStats = {
  all: 0,
  active: 0,
  queued: 0,
  attention: 0,
  paused: 0,
  waitingNetwork: 0,
  completed: 0,
  failed: 0,
  totalSpeed: 0,
  totalDownloaded: 0,
  totalBytes: 0,
  featuredTaskId: null,
};

export function indexTasks(tasks: Task[]): Record<string, number> {
  return Object.fromEntries(tasks.map((task, index) => [task.id, index]));
}

export function mapTasksById(tasks: Task[]): Record<string, Task> {
  return Object.fromEntries(tasks.map((task) => [task.id, task]));
}

export function calculateTaskStats(tasks: Task[]): TaskStats {
  const activeTasks: Task[] = [];
  let active = 0;
  let queued = 0;
  let attention = 0;
  let paused = 0;
  let waitingNetwork = 0;
  let completed = 0;
  let failed = 0;
  let totalSpeed = 0;
  let totalDownloaded = 0;
  let totalBytes = 0;
  let fallbackTask: Task | null = null;

  for (const task of tasks) {
    if (task.status === "downloading" || task.status === "retrying") {
      active += 1;
      activeTasks.push(task);
      totalSpeed += task.speedBps;
      totalDownloaded += task.downloadedBytes;
      totalBytes += task.totalSize;
    }
    if (task.status === "queued") {
      queued += 1;
    }
    if (task.status === "needs_attention") {
      attention += 1;
    }
    if (task.status === "paused") {
      paused += 1;
    }
    if (task.status === "waiting_network") {
      waitingNetwork += 1;
    }
    if (task.status === "completed") {
      completed += 1;
    }
    if (task.status === "failed") {
      failed += 1;
    }
    if (
      !fallbackTask &&
      (task.status === "queued" ||
        task.status === "paused" ||
        task.status === "failed" ||
        task.status === "needs_attention" ||
        task.status === "waiting_network")
    ) {
      fallbackTask = task;
    }
  }

  const featuredTask =
    activeTasks.reduce<Task | null>((best, task) => (!best || task.speedBps > best.speedBps ? task : best), null) ??
    fallbackTask;

  return {
    all: tasks.length,
    active,
    queued,
    attention,
    paused,
    waitingNetwork,
    completed,
    failed,
    totalSpeed,
    totalDownloaded,
    totalBytes,
    featuredTaskId: featuredTask?.id ?? null,
  };
}

export function normalizeTaskStatsSnapshot(stats: TaskStats | TaskStatsSnapshot): TaskStats {
  return {
    all: Number(stats.all) || 0,
    active: Number(stats.active) || 0,
    queued: Number(stats.queued) || 0,
    attention: Number(stats.attention) || 0,
    paused: Number(stats.paused) || 0,
    waitingNetwork: Number(stats.waitingNetwork) || 0,
    completed: Number(stats.completed) || 0,
    failed: Number(stats.failed) || 0,
    totalSpeed: parseByteCount(stats.totalSpeed),
    totalDownloaded: parseByteCount(stats.totalDownloaded),
    totalBytes: parseByteCount(stats.totalBytes),
    featuredTaskId: stats.featuredTaskId ?? null,
  };
}

/**
 * PERF-18 (R26-P02): entity cache is bounded. Visible page + pinned IDs are
 * always kept; the rest are evicted oldest-first once the cache grows past
 * ENTITY_CACHE_LIMIT. Active/downloading tasks are pinned because progress
 * patches keep arriving for them; evicting them would just force a re-add on
 * the next tick.
 */
const ENTITY_CACHE_LIMIT = 500;
const ACTIVE_ENTITY_STATUSES = new Set(["downloading", "retrying", "queued"]);

function entityPins(view: { taskIds: string[]; expandedTaskIds: string[] }): Set<string> {
  const pins = new Set(view.taskIds);
  const ui = useTaskUIStore.getState();
  if (ui.selectedId) pins.add(ui.selectedId);
  for (const id of ui.selectedIds) pins.add(id);
  for (const id of view.expandedTaskIds) pins.add(id);
  return pins;
}

function isEntityPinned(task: Task, pins: Set<string>): boolean {
  return pins.has(task.id) || ACTIVE_ENTITY_STATUSES.has(task.status);
}

/** Merge page rows into the entity cache while keeping view order separate. */
function mergeEntities(existing: Record<string, Task>, incoming: Task[]): Record<string, Task> {
  const next = { ...existing };
  for (const task of incoming) {
    const prior = next[task.id];
    const mergedFiles = (task.files?.length ?? 0) > 0 ? task.files : (prior?.files ?? task.files);
    next[task.id] = prior ? { ...prior, ...task, files: mergedFiles } : task;
  }
  return next;
}

/**
 * Evict non-pinned entities beyond the capacity cap. Iteration order of a
 * Record<string, Task> matches insertion order for string keys, so the first
 * entries are the oldest merged entities — evicting them approximates LRU
 * without a separate bookkeeping structure.
 */
function evictEntities(
  taskById: Record<string, Task>,
  view: { taskIds: string[]; expandedTaskIds: string[] },
): Record<string, Task> {
  const ids = Object.keys(taskById);
  if (ids.length <= ENTITY_CACHE_LIMIT) return taskById;
  const pins = entityPins(view);
  const next = { ...taskById };
  let remaining = ids.length;
  for (const id of ids) {
    if (remaining <= ENTITY_CACHE_LIMIT) break;
    const task = next[id];
    if (!task || isEntityPinned(task, pins)) continue;
    delete next[id];
    remaining -= 1;
  }
  return next;
}

/** Drop entities outright (hard delete confirmed by the caller). */
function removeEntities(taskById: Record<string, Task>, ids: readonly string[]): Record<string, Task> {
  if (ids.length === 0) return taskById;
  const next = { ...taskById };
  for (const id of ids) delete next[id];
  return next;
}

function viewFromIds(taskById: Record<string, Task>, taskIds: string[]): Task[] {
  return taskIds.map((id) => taskById[id]).filter((task): task is Task => Boolean(task));
}

/** The status-group order is the only one the client can apply itself: it reads
 * nothing the loaded rows do not carry. The Queue view always sorts by queue order. */
function sortsByStatusGroup(): boolean {
  const ui = useTaskUIStore.getState();
  return ui.sortKey === "status" && ui.nav !== "queue";
}

function currentMembershipSnapshot() {
  const ui = useTaskUIStore.getState();
  return effectiveListQueryMembership(ui.nav, ui.search, ui.filters);
}

function rebuildViewCollections(
  taskById: Record<string, Task>,
  taskIds: string[],
  extras: Partial<{
    total: number;
    failureOptions: string[];
    viewReloadToken: number;
  }> = {},
) {
  const tasks = viewFromIds(taskById, taskIds);
  return {
    taskById,
    tasks,
    taskIds,
    taskIndexById: indexTasks(tasks),
    taskStats: calculateTaskStats(tasks),
    failureOptions: extras.failureOptions ?? computeFailureOptions(Object.values(taskById)),
    ...(extras.total !== undefined ? { total: extras.total } : {}),
    ...(extras.viewReloadToken !== undefined ? { viewReloadToken: extras.viewReloadToken } : {}),
  };
}

/** E-3: Compute failure category options from the task list (called only on task load/status change, not on progress ticks) */
function computeFailureOptions(tasks: Task[]): string[] {
  return Array.from(new Set(tasks.map(failureKind).filter((kind) => kind !== "none"))).sort();
}

function applyProgressToTask(task: Task, payload: TaskProgressPayload): Task {
  const downloadedBytes = parseByteCount(payload.downloadedBytes);
  const totalSize = parseByteCount(payload.totalSize);
  const speedBps = parseByteCount(payload.speedBps);

  // Zero-delta fast path: if no field actually changed, return the same
  // reference so callers can skip the patch entirely. This prevents
  // patchTasksBatch from allocating new tasks/taskById/taskStats objects
  // when the backend re-sends unchanged progress values.
  if (
    task.downloadedBytes === downloadedBytes &&
    task.totalSize === totalSize &&
    task.speedBps === speedBps &&
    task.connectionCount === payload.connectionCount &&
    task.status === payload.status
  ) {
    return task;
  }

  return {
    ...task,
    downloadedBytes,
    totalSize,
    speedBps,
    connectionCount: payload.connectionCount,
    status: payload.status,
    // Progress payloads carry no completion time, but the status-group order
    // reads it. The task_updated that follows brings the stored value.
    completedAt:
      payload.status === "completed"
        ? (task.completedAt ?? new Date().toISOString())
        : task.status === "completed"
          ? null
          : task.completedAt,
    // ARC-13: progress ticks must not rewrite files[]. Per-file bytes come from
    // task_updated (after engine file_progress sync), not the aggregate payload.
  };
}

/** Map a task status to the stat counter fields it contributes to. */
function statusCounterKeys(
  status: Task["status"],
): Array<"active" | "queued" | "attention" | "paused" | "waitingNetwork" | "completed" | "failed"> {
  const keys: Array<"active" | "queued" | "attention" | "paused" | "waitingNetwork" | "completed" | "failed"> = [];
  if (status === "downloading" || status === "retrying") keys.push("active");
  if (status === "queued") keys.push("queued");
  if (status === "needs_attention") keys.push("attention");
  if (status === "paused") keys.push("paused");
  if (status === "waiting_network") keys.push("waitingNetwork");
  if (status === "completed") keys.push("completed");
  if (status === "failed") keys.push("failed");
  return keys;
}

/* ── Store interface ── */

interface TaskDataStore {
  tasks: Task[];
  taskIds: string[];
  taskById: Record<string, Task>;
  taskIndexById: Record<string, number>;
  taskStats: TaskStats;
  failureOptions: string[];
  globalTaskStats: TaskStats | null;
  total: number;
  page: number;
  pageSize: number;
  nextCursor: string | null;
  hasMore: boolean;
  filterOptions: TaskFilterOptions;
  expandedTaskIds: string[];
  completionFlashIds: string[];
  loading: boolean;
  error: string | null;
  /** ARC-08: bumped when membership/sort requires a safe full list reload. */
  viewReloadToken: number;
  /** A loaded row changed status group. Applied by settleListOrder rather than at
   * once, so TaskList can hold the order while the pointer is over the list. */
  listOrderStale: boolean;
  /**
   * PERF-03 / WCAG 4.1.3: bumped only when a task status changes so live-region
   * subscribers can announce without scanning the full loaded list on progress ticks.
   */
  statusAnnounceEpoch: number;
  lastStatusTransitions: TaskStatusTransition[];
  setTasks: (tasks: Task[]) => void;
  setTaskPage: (tasks: Task[], total: number, page: number, pageSize: number, append?: boolean) => void;
  setTaskCursorPage: (
    tasks: Task[],
    minimumTotal: number,
    nextCursor: string | null,
    filterOptions: TaskFilterOptions,
    append?: boolean,
  ) => void;
  upsertTask: (task: Task) => void;
  upsertTasksBatch: (tasks: Task[]) => void;
  reorderTasksLocally: (orderedIds: string[]) => (() => void) | null;
  patchTask: (payload: TaskProgressPayload | unknown) => PatchTasksBatchResult;
  patchTasksBatch: (payloads: Array<TaskProgressPayload | unknown>) => PatchTasksBatchResult;
  setGlobalTaskStats: (stats: TaskStats | TaskStatsSnapshot | null) => void;
  toggleTaskExpanded: (id: string) => void;
  collapseTask: (id: string) => void;
  markCompletionFlash: (id: string) => void;
  setLoading: (loading: boolean) => void;
  setError: (error: string | null) => void;
  recalculateTaskStats: () => void;
  requestViewReload: () => void;
  /** Re-order the loaded rows in place. Unlike a reload, this keeps every loaded
   * page and the scroll offset. A row that now belongs past the loaded pages stays
   * at the end of them until the next reload. */
  settleListOrder: () => void;
  /** Drop cached entities after a confirmed hard delete so deleted tasks do
   * not linger in `taskById` until the next page load. */
  evictTasks: (ids: readonly string[]) => void;
}

/* ── Store ── */

export const useTaskDataStore = create<TaskDataStore>((set, get) => ({
  tasks: [],
  taskIds: [],
  taskById: {},
  taskIndexById: {},
  taskStats: { ...EMPTY_TASK_STATS },
  failureOptions: [],
  globalTaskStats: null,
  total: 0,
  page: 0,
  pageSize: 100,
  nextCursor: null,
  hasMore: false,
  filterOptions: {
    sources: [],
    failureCategories: [],
  },
  expandedTaskIds: [],
  completionFlashIds: [],
  loading: true,
  error: null,
  viewReloadToken: 0,
  listOrderStale: false,
  statusAnnounceEpoch: 0,
  lastStatusTransitions: [],

  requestViewReload: () => set((state) => ({ viewReloadToken: state.viewReloadToken + 1 })),

  settleListOrder: () =>
    set((state) => {
      if (!state.listOrderStale) return {};
      if (!sortsByStatusGroup()) return { listOrderStale: false };
      const { sortKey, sortDirection } = useTaskUIStore.getState();
      const tasks = [...state.tasks].sort((a, b) => compareTasks(a, b, sortKey, sortDirection));
      return {
        tasks,
        taskIds: tasks.map((task) => task.id),
        taskIndexById: indexTasks(tasks),
        listOrderStale: false,
      };
    }),

  evictTasks: (ids) =>
    set((state) => {
      const taskById = removeEntities(state.taskById, ids);
      if (taskById === state.taskById) return {};
      return { taskById };
    }),

  setTasks: (tasks) =>
    set((state) => {
      const taskIds = tasks.map((task) => task.id);
      const ids = new Set(taskIds);
      // PERF-18: evict before merging so the pin set reflects the new view.
      const taskById = evictEntities(mergeEntities(state.taskById, tasks), {
        taskIds,
        expandedTaskIds: state.expandedTaskIds,
      });

      useSpeedHistoryStore.getState().pruneToIds(ids);
      pruneUISelectedIds(ids);

      return {
        ...rebuildViewCollections(taskById, taskIds),
        total: tasks.length,
        page: 0,
        nextCursor: null,
        hasMore: false,
        expandedTaskIds: state.expandedTaskIds.filter((id) => ids.has(id)),
        completionFlashIds: state.completionFlashIds.filter((id) => ids.has(id)),
      };
    }),

  setTaskPage: (tasks, total, page, pageSize, append = false) =>
    set((state) => {
      const taskIds = append
        ? [...state.taskIds, ...tasks.map((task) => task.id).filter((id) => !state.taskIndexById[id])]
        : tasks.map((task) => task.id);
      const ids = new Set(taskIds);
      const taskById = evictEntities(mergeEntities(state.taskById, tasks), {
        taskIds,
        expandedTaskIds: state.expandedTaskIds,
      });

      useSpeedHistoryStore.getState().pruneToIds(ids);
      pruneUISelectedIds(ids);

      return {
        ...rebuildViewCollections(taskById, taskIds, { total }),
        page,
        pageSize,
        nextCursor: null,
        hasMore: taskIds.length < total,
        expandedTaskIds: state.expandedTaskIds.filter((id) => ids.has(id)),
        completionFlashIds: state.completionFlashIds.filter((id) => ids.has(id)),
      };
    }),

  setTaskCursorPage: (tasks, minimumTotal, nextCursor, filterOptions, append = false) =>
    set((state) => {
      const incomingIds = tasks.map((task) => task.id);
      const taskIds = append
        ? [...state.taskIds, ...incomingIds.filter((id) => state.taskIndexById[id] === undefined)]
        : incomingIds;
      const ids = new Set(taskIds);
      const taskById = evictEntities(mergeEntities(state.taskById, tasks), {
        taskIds,
        expandedTaskIds: state.expandedTaskIds,
      });

      useSpeedHistoryStore.getState().pruneToIds(ids);

      const knownTotal = Math.max(minimumTotal, taskIds.length + (nextCursor ? 1 : 0));
      pruneUISelectedIds(ids);

      return {
        ...rebuildViewCollections(taskById, taskIds, { total: knownTotal }),
        page: append ? state.page + 1 : 0,
        listOrderStale: append ? state.listOrderStale : false,
        nextCursor,
        hasMore: Boolean(nextCursor),
        filterOptions:
          append && filterOptions.sources.length === 0 && filterOptions.failureCategories.length === 0
            ? state.filterOptions
            : filterOptions,
        expandedTaskIds: state.expandedTaskIds.filter((id) => ids.has(id)),
        completionFlashIds: state.completionFlashIds.filter((id) => ids.has(id)),
      };
    }),

  upsertTask: (task) =>
    set((state) => {
      const membership = currentMembershipSnapshot();
      const matches = taskMatchesListQuery(task, membership);
      const existing = state.taskById[task.id];
      const inView = state.taskIndexById[task.id] !== undefined;
      const mergedFiles = (task.files?.length ?? 0) > 0 ? task.files : (existing?.files ?? task.files);
      const merged = existing ? { ...existing, ...task, files: mergedFiles } : task;
      const taskById = evictEntities(
        { ...state.taskById, [task.id]: merged },
        { taskIds: state.taskIds, expandedTaskIds: state.expandedTaskIds },
      );

      if (
        existing &&
        inView &&
        existing.status === merged.status &&
        existing.downloadedBytes === merged.downloadedBytes &&
        existing.totalSize === merged.totalSize &&
        existing.speedBps === merged.speedBps &&
        existing.connectionCount === merged.connectionCount &&
        existing.updatedAt === merged.updatedAt &&
        existing.completedAt === merged.completedAt &&
        existing.fileName === merged.fileName &&
        existing.saveDir === merged.saveDir &&
        existing.errorMessage === merged.errorMessage &&
        existing.queuePosition === merged.queuePosition &&
        mergedFiles === existing.files &&
        matches
      ) {
        return {};
      }

      let taskIds = state.taskIds;
      let viewReloadToken = state.viewReloadToken;
      let total = state.total;

      if (inView && !matches) {
        taskIds = state.taskIds.filter((id) => id !== task.id);
        total = Math.max(0, state.total - 1);
      } else if (!inView && matches) {
        // Do not invent sort position — ask TaskList to reload via ARC-07.
        viewReloadToken = state.viewReloadToken + 1;
      } else if (inView && matches && existing && existing.queuePosition !== merged.queuePosition) {
        // The status-group order does not read the queue position.
        if (!sortsByStatusGroup()) viewReloadToken = state.viewReloadToken + 1;
      }
      const orderStale =
        inView && matches && existing && sortsByStatusGroup() && statusGroupPlaceChanged(existing, merged);

      const statusChanged =
        !existing ||
        existing.status !== merged.status ||
        existing.failureCategory !== merged.failureCategory ||
        existing.errorCode !== merged.errorCode ||
        existing.errorMessage !== merged.errorMessage;
      const statusTransition =
        existing && existing.status !== merged.status
          ? [{ taskId: task.id, previousStatus: existing.status, task: merged } satisfies TaskStatusTransition]
          : null;

      return {
        ...rebuildViewCollections(taskById, taskIds, {
          total: Math.max(total, taskIds.length),
          failureOptions: statusChanged ? undefined : state.failureOptions,
          viewReloadToken,
        }),
        ...(orderStale ? { listOrderStale: true } : {}),
        ...(statusTransition
          ? {
              statusAnnounceEpoch: state.statusAnnounceEpoch + 1,
              lastStatusTransitions: statusTransition,
            }
          : {}),
      };
    }),

  upsertTasksBatch: (incoming) =>
    set((state) => {
      if (incoming.length === 0) return {};
      const membership = currentMembershipSnapshot();
      const taskById = { ...state.taskById };
      let taskIds = [...state.taskIds];
      let viewReloadToken = state.viewReloadToken;
      let statusChangedAny = false;
      let orderStale = false;
      let totalDelta = 0;
      const statusGroupOrder = sortsByStatusGroup();

      for (const task of incoming) {
        const existing = taskById[task.id];
        const inView = state.taskIndexById[task.id] !== undefined || taskIds.includes(task.id);
        const matches = taskMatchesListQuery(task, membership);
        const mergedFiles = (task.files?.length ?? 0) > 0 ? task.files : (existing?.files ?? task.files);
        const merged = existing ? { ...existing, ...task, files: mergedFiles } : task;
        taskById[task.id] = merged;

        if (
          existing &&
          (existing.status !== merged.status ||
            existing.failureCategory !== merged.failureCategory ||
            existing.errorCode !== merged.errorCode ||
            existing.errorMessage !== merged.errorMessage)
        ) {
          statusChangedAny = true;
        }

        if (inView && !matches) {
          taskIds = taskIds.filter((id) => id !== task.id);
          totalDelta -= 1;
        } else if (!inView && matches) {
          viewReloadToken += 1;
        } else if (inView && matches && existing) {
          if (statusGroupOrder) {
            if (statusGroupPlaceChanged(existing, merged)) orderStale = true;
          } else if (existing.queuePosition !== merged.queuePosition) {
            viewReloadToken += 1;
          }
        }
      }

      // Deduplicate reload bumps from a single batch.
      if (viewReloadToken > state.viewReloadToken) {
        viewReloadToken = state.viewReloadToken + 1;
      }

      const boundedTaskById = evictEntities(taskById, {
        taskIds,
        expandedTaskIds: state.expandedTaskIds,
      });

      return {
        ...rebuildViewCollections(boundedTaskById, taskIds, {
          total: Math.max(0, state.total + totalDelta, taskIds.length),
          failureOptions: statusChangedAny ? undefined : state.failureOptions,
          viewReloadToken,
        }),
        ...(orderStale ? { listOrderStale: true } : {}),
      };
    }),

  // UX-5: Optimistic local reorder of queued tasks. Replaces the affected
  // tasks in-place within the `tasks` array to match `orderedIds`, keeping
  // all non-affected tasks in their current positions. Used by handleReorder
  // to give immediate visual feedback before the backend confirms. Returns a
  // rollback handle that restores the exact pre-reorder snapshot (UX-20), or
  // null when there is nothing to reorder.
  reorderTasksLocally: (orderedIds) => {
    if (orderedIds.length === 0) return null;
    const previousTasks = get().tasks;
    set((state) => {
      const affectedSet = new Set(orderedIds);
      const queue = [...orderedIds];
      const tasks = state.tasks.map((t) => {
        if (affectedSet.has(t.id)) {
          const nextId = queue.shift();
          return nextId ? (state.taskById[nextId] ?? t) : t;
        }
        return t;
      });
      return {
        tasks,
        taskIds: tasks.map((t) => t.id),
        taskIndexById: indexTasks(tasks),
      };
    });
    return () => {
      set({
        tasks: previousTasks,
        taskIds: previousTasks.map((t) => t.id),
        taskIndexById: indexTasks(previousTasks),
      });
    };
  },

  patchTask: (raw) => get().patchTasksBatch([raw]),

  patchTasksBatch: (rawPayloads) => {
    const latestByTaskId = new Map<string, TaskProgressPayload>();
    for (const raw of rawPayloads) {
      const payload = normalizeTaskProgressPayload(raw);
      if (payload) latestByTaskId.set(payload.taskId, payload);
    }
    if (latestByTaskId.size === 0) {
      return { statusTransitions: [] };
    }

    const now = Date.now();
    const speedSamples: Array<{ taskId: string; sample: { at: number; speedBps: number } }> = [];
    const statusTransitions: TaskStatusTransition[] = [];

    set((state) => {
      let tasks = state.tasks;
      let taskById = state.taskById;
      let changed = false;
      let statusChanged = false;
      let orderStale = false;
      const statusGroupOrder = sortsByStatusGroup();

      // Incremental stats deltas
      let dActive = 0;
      let dQueued = 0;
      let dAttention = 0;
      let dPaused = 0;
      let dWaitingNetwork = 0;
      let dCompleted = 0;
      let dFailed = 0;
      let dTotalSpeed = 0;
      let dTotalDownloaded = 0;
      let dTotalBytes = 0;

      for (const payload of latestByTaskId.values()) {
        const index = state.taskIndexById[payload.taskId];
        if (index === undefined) continue;
        const old = state.tasks[index];
        const nextTask = applyProgressToTask(old, payload);
        // Zero-delta fast path: applyProgressToTask returns the same reference
        // when no field actually changed. Skip allocation and stats work.
        if (nextTask === old) continue;
        if (!changed) {
          tasks = [...state.tasks];
          taskById = { ...state.taskById };
          changed = true;
        }
        tasks[index] = nextTask;
        taskById[payload.taskId] = nextTask;
        speedSamples.push({
          taskId: payload.taskId,
          sample: { at: now, speedBps: nextTask.speedBps },
        });

        // Accumulate stats delta
        if (old.status !== nextTask.status) {
          statusChanged = true;
          if (statusGroupOrder && statusGroupPlaceChanged(old, nextTask)) orderStale = true;
          statusTransitions.push({
            taskId: payload.taskId,
            previousStatus: old.status,
            task: nextTask,
          });
          for (const key of statusCounterKeys(old.status)) {
            if (key === "active") dActive -= 1;
            else if (key === "queued") dQueued -= 1;
            else if (key === "attention") dAttention -= 1;
            else if (key === "paused") dPaused -= 1;
            else if (key === "waitingNetwork") dWaitingNetwork -= 1;
            else if (key === "completed") dCompleted -= 1;
            else if (key === "failed") dFailed -= 1;
          }
          for (const key of statusCounterKeys(nextTask.status)) {
            if (key === "active") dActive += 1;
            else if (key === "queued") dQueued += 1;
            else if (key === "attention") dAttention += 1;
            else if (key === "paused") dPaused += 1;
            else if (key === "waitingNetwork") dWaitingNetwork += 1;
            else if (key === "completed") dCompleted += 1;
            else if (key === "failed") dFailed += 1;
          }
        }
        dTotalSpeed += nextTask.speedBps - old.speedBps;
        dTotalDownloaded += nextTask.downloadedBytes - old.downloadedBytes;
        dTotalBytes += nextTask.totalSize - old.totalSize;
      }

      if (!changed) return {};

      const prevStats = state.taskStats;
      // Zero-delta fast path: if individual tasks changed but all aggregate
      // deltas cancelled out (e.g. one task sped up, another slowed down),
      // reuse the same stats reference so combined selectors like
      // `s.globalTaskStats ?? s.taskStats` don't trigger re-renders.
      const statsUnchanged =
        dActive === 0 &&
        dQueued === 0 &&
        dAttention === 0 &&
        dPaused === 0 &&
        dWaitingNetwork === 0 &&
        dCompleted === 0 &&
        dFailed === 0 &&
        dTotalSpeed === 0 &&
        dTotalDownloaded === 0 &&
        dTotalBytes === 0;
      const nextStats: TaskStats = statsUnchanged
        ? prevStats
        : {
            all: prevStats.all,
            active: prevStats.active + dActive,
            queued: prevStats.queued + dQueued,
            attention: prevStats.attention + dAttention,
            paused: prevStats.paused + dPaused,
            waitingNetwork: prevStats.waitingNetwork + dWaitingNetwork,
            completed: prevStats.completed + dCompleted,
            failed: prevStats.failed + dFailed,
            totalSpeed: Math.max(0, prevStats.totalSpeed + dTotalSpeed),
            totalDownloaded: Math.max(0, prevStats.totalDownloaded + dTotalDownloaded),
            totalBytes: Math.max(0, prevStats.totalBytes + dTotalBytes),
            featuredTaskId: prevStats.featuredTaskId,
          };

      // ARC-08: drop view members that no longer match the active query.
      const membership = currentMembershipSnapshot();
      let taskIds = state.taskIds;
      let removed = 0;
      if (statusChanged) {
        const nextIds = taskIds.filter((id) => {
          const task = taskById[id];
          if (!task) return false;
          if (taskMatchesListQuery(task, membership)) return true;
          removed += 1;
          return false;
        });
        if (nextIds.length !== taskIds.length) {
          taskIds = nextIds;
          tasks = viewFromIds(taskById, taskIds);
        }
      }

      return {
        tasks,
        taskById,
        taskStats:
          removed > 0
            ? {
                ...nextStats,
                all: Math.max(0, nextStats.all - removed),
              }
            : nextStats,
        taskIds,
        taskIndexById: removed > 0 ? indexTasks(tasks) : state.taskIndexById,
        total: removed > 0 ? Math.max(0, state.total - removed) : state.total,
        failureOptions: statusChanged ? computeFailureOptions(Object.values(taskById)) : state.failureOptions,
        ...(orderStale ? { listOrderStale: true } : {}),
        ...(statusChanged
          ? {
              statusAnnounceEpoch: state.statusAnnounceEpoch + 1,
              lastStatusTransitions: statusTransitions,
            }
          : {}),
      };
    });

    // Delegate speed history to dedicated store (avoids mutating main store on every frame)
    if (speedSamples.length > 0) {
      useSpeedHistoryStore.getState().appendBatch(speedSamples);
    }

    return { statusTransitions };
  },

  setGlobalTaskStats: (stats) =>
    set({
      globalTaskStats: stats ? normalizeTaskStatsSnapshot(stats) : null,
    }),

  toggleTaskExpanded: (id) =>
    set((state) => ({
      expandedTaskIds: state.expandedTaskIds.includes(id)
        ? state.expandedTaskIds.filter((taskId) => taskId !== id)
        : [...state.expandedTaskIds, id],
    })),

  collapseTask: (id) =>
    set((state) => ({
      expandedTaskIds: state.expandedTaskIds.filter((taskId) => taskId !== id),
    })),

  markCompletionFlash: (id) => {
    set((state) => ({
      completionFlashIds: state.completionFlashIds.includes(id)
        ? state.completionFlashIds
        : [...state.completionFlashIds, id],
    }));
    setTimeout(() => {
      set((state) => ({
        completionFlashIds: state.completionFlashIds.filter((taskId) => taskId !== id),
      }));
    }, 1800);
  },

  setLoading: (loading) => set({ loading }),
  setError: (error) => set({ error }),

  recalculateTaskStats: () => {
    const tasks = get().tasks;
    const newStats = calculateTaskStats(tasks);
    const current = get().taskStats;
    // Shallow equality check to avoid unnecessary re-renders
    if (
      newStats.all === current.all &&
      newStats.active === current.active &&
      newStats.queued === current.queued &&
      newStats.attention === current.attention &&
      newStats.paused === current.paused &&
      newStats.completed === current.completed &&
      newStats.failed === current.failed &&
      newStats.totalSpeed === current.totalSpeed &&
      newStats.totalDownloaded === current.totalDownloaded &&
      newStats.totalBytes === current.totalBytes &&
      newStats.featuredTaskId === current.featuredTaskId
    ) {
      return;
    }
    set({ taskStats: newStats });
  },
}));

/* ── Cross-store helper ── */

/** Prune selectedIds in the UI store when task set changes. */
function pruneUISelectedIds(activeTaskIds: Set<string>) {
  const uiState = useTaskUIStore.getState();
  const filtered = uiState.selectedIds.filter((id: string) => activeTaskIds.has(id));
  if (filtered.length !== uiState.selectedIds.length) {
    useTaskUIStore.setState({ selectedIds: filtered });
  }
}

/* ── Query input helpers (read from both stores) ── */

export function taskPageInput(page = useTaskDataStore.getState().page): ListTasksInput {
  const data = useTaskDataStore.getState();
  const ui = useTaskUIStore.getState();
  return buildTaskPageInput(
    {
      nav: ui.nav,
      search: ui.search,
      sortKey: ui.sortKey,
      sortDirection: ui.sortDirection,
      filters: ui.filters,
      page,
      pageSize: data.pageSize,
    },
    page,
  );
}

export function taskCursorInput(
  cursor: string | null = null,
  overrides?: { nav?: NavFilter; search?: string },
): ListTasksCursorInput {
  const data = useTaskDataStore.getState();
  const ui = useTaskUIStore.getState();
  const membership = effectiveListQueryMembership(overrides?.nav ?? ui.nav, overrides?.search ?? ui.search, ui.filters);
  let sortKey = ui.sortKey;
  let sortDirection = ui.sortDirection;
  if (membership.nav === "queue") {
    sortKey = "queue_order";
    sortDirection = "asc";
  }
  return buildTaskCursorInput(
    {
      nav: membership.nav,
      search: membership.search,
      sortKey,
      sortDirection,
      filters: membership.filters,
      page: data.page,
      pageSize: data.pageSize,
    },
    cursor,
  );
}
