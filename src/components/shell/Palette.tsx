import type { TFunction } from "i18next";
import {
  Check,
  CircleAlert,
  DatabaseBackup,
  Eye,
  EyeOff,
  File,
  Filter,
  FolderOpen,
  Gauge,
  HardDrive,
  Info,
  LayoutList,
  LifeBuoy,
  ListChecks,
  ListOrdered,
  Moon,
  Pause,
  Play,
  Plus,
  RotateCcw,
  Rows3,
  Search,
  Settings,
  SlidersHorizontal,
  Sun,
  Trash2,
} from "lucide-react";
import { useTheme } from "next-themes";
import { type ComponentType, useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { NAV_SHORTCUT_DIGITS, NAV_SHORTCUT_KEYS } from "@/components/shell/nav-shortcuts";
import { shortcutLabels } from "@/components/shell/shortcut-registry";
import { allowedTransferActions, primaryRecoveryAction, recoveryActionLabel } from "@/components/tasks/row-recovery";
import { recoveryActionIcon, restartCost } from "@/components/tasks/TaskRecoveryActions";
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import type { AppSettings } from "@/generated/bindings";
import { errorMessage } from "@/lib/errors";
import { createLogger } from "@/lib/logger";
import type { Platform } from "@/lib/platform";
import { applyGlobalSpeedLimit } from "@/lib/settings";
import { SPEED_LIMIT_PRESETS, speedLimitPresetLabel } from "@/lib/speed-limit";

const log = createLogger("palette");

import { canSeedMockTasks, seedMockTasks } from "@/lib/tauri";
import { cn, formatSpeed } from "@/lib/utils";
import { useSettingsStore } from "@/stores/settings-store";
import {
  type FileTypeFilter,
  failureKind,
  filterTasks,
  type NavFilter,
  type ResumeFilter,
  type RowDensity,
  type TaskFilters,
  type TaskSortDirection,
  type TaskSortKey,
  useTaskDataStore,
  useTaskUIStore,
} from "@/stores/task-store";
import { useToastStore } from "@/stores/toast-store";
import type { Task } from "@/types/task";

type PaletteGroup = "app" | "task" | "bulk" | "views" | "sort" | "filters" | "speed" | "development";

interface PaletteCommand {
  id: string;
  label: string;
  description: string;
  group: PaletteGroup;
  icon?: ComponentType<{ className?: string }>;
  keywords: string[];
  shortcut?: string;
  enabled: boolean;
  disabledReason?: string;
  active?: boolean;
  featured?: boolean;
  danger?: boolean;
  run: () => void | Promise<void>;
}

const GROUP_ORDER: PaletteGroup[] = ["app", "task", "bulk", "views", "sort", "filters", "speed", "development"];

const DEFAULT_FILTERS = {
  fileType: "all" as FileTypeFilter,
  source: "all",
  failure: "all",
  resume: "all" as ResumeFilter,
};

export function Palette({
  open,
  onOpenChange,
  platform,
  selectedId,
  onNewDownload,
  onStart,
  onPause,
  onDelete,
  onRecover,
  onOpenFile,
  onOpenFolder,
  onBulkPause,
  onBulkResume,
  onBulkRetry,
  onBulkDelete,
  onBulkOpenFolder,
  onSelectAll,
  selectingAll,
  onPauseAll,
  onResumeAll,
  onSetNav,
}: {
  open: boolean;
  onOpenChange: (v: boolean) => void;
  platform: Platform;
  selectedId: string | null;
  onNewDownload: () => void;
  onStart: () => void;
  onPause: () => void;
  onDelete: () => void;
  onRecover: () => void;
  onOpenFile: () => void;
  onOpenFolder: () => void;
  onBulkPause: (tasks: Task[]) => void;
  onBulkResume: (tasks: Task[]) => void;
  onBulkRetry: (tasks: Task[]) => void;
  onBulkDelete: (tasks: Task[]) => void;
  onBulkOpenFolder: (tasks: Task[]) => void;
  onSelectAll: () => void | Promise<void>;
  selectingAll?: boolean;
  onPauseAll: () => void;
  onResumeAll: () => void;
  onSetNav: (nav: NavFilter) => void;
}) {
  const { t } = useTranslation();
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const [runningId, setRunningId] = useState<string | null>(null);

  // ARC-08: palette search/filter runs against the entity cache, not only the
  // current page view, so off-view matches remain discoverable.
  const taskById = useTaskDataStore((s) => s.taskById);
  const entities = useMemo(() => Object.values(taskById), [taskById]);
  // UX-05: pause/resume-all eligibility uses global stats, not the loaded page.
  const globalStats = useTaskDataStore((s) => s.globalTaskStats ?? s.taskStats);
  // PERF-14: no whole-`tasks` subscription here — the array reference changes
  // on every progress tick (250ms), and only the entity cache and global
  // stats are actually consulted below. selectedTask derives from the same
  // entity cache, so removing the subscription keeps selection live.
  const selectedTask = useTaskDataStore((s) => (selectedId ? (s.taskById[selectedId] ?? null) : null));
  const selectedIds = useTaskUIStore((s) => s.selectedIds);
  const nav = useTaskUIStore((s) => s.nav);
  const taskSearch = useTaskUIStore((s) => s.search);
  const sortKey = useTaskUIStore((s) => s.sortKey);
  const sortDirection = useTaskUIStore((s) => s.sortDirection);
  const filters = useTaskUIStore((s) => s.filters);
  const detailOpen = useTaskUIStore((s) => s.detailOpen);
  const setTasks = useTaskDataStore((s) => s.setTasks);
  const setError = useTaskDataStore((s) => s.setError);
  const clearSelectedIds = useTaskUIStore((s) => s.clearSelectedIds);
  const setSort = useTaskUIStore((s) => s.setSort);
  const setFilters = useTaskUIStore((s) => s.setFilters);
  const setDetailOpen = useTaskUIStore((s) => s.setDetailOpen);
  const rowDensity = useTaskUIStore((s) => s.rowDensity);
  const setRowDensity = useTaskUIStore((s) => s.setRowDensity);
  const requestSpeedLimitPanel = useTaskUIStore((s) => s.requestSpeedLimitPanel);

  const settings = useSettingsStore((s) => s.settings);
  const setSettings = useSettingsStore((s) => s.setSettings);
  const addToast = useToastStore((s) => s.addToast);
  // resolvedTheme (not theme) because "system" says nothing about which command
  // would actually change what the user is looking at.
  const { setTheme, resolvedTheme } = useTheme();

  // E-12: useDeferredValue lets the command palette's derived computation run during idle time,
  // not blocking the main list's progress tick rendering (tasks change every 250ms).
  // selectedTasks keeps real-time tasks (the selection set is small and needs real-time feedback).
  const deferredEntities = useDeferredValue(entities);

  const visibleTasks = useMemo(
    () => filterTasks(deferredEntities, nav, taskSearch, sortKey, sortDirection, filters),
    [deferredEntities, filters, nav, sortDirection, sortKey, taskSearch],
  );
  const selectedTasks = useMemo(
    () => selectedIds.map((id) => taskById[id]).filter((task): task is Task => Boolean(task)),
    [selectedIds, taskById],
  );
  const sourceOptions = useMemo(
    () => Array.from(new Set(deferredEntities.map((task) => task.sourceKey))).sort(),
    [deferredEntities],
  );
  const failureOptions = useMemo(
    () => Array.from(new Set(deferredEntities.map(failureKind).filter((kind) => kind !== "none"))).sort(),
    [deferredEntities],
  );

  const commands = useMemo(
    () =>
      buildCommands({
        t,
        platform,
        selectedTask,
        selectedTasks,
        selectedCount: selectedIds.length,
        visibleTasks,
        globalStats,
        nav,
        sortKey,
        sortDirection,
        filters,
        sourceOptions,
        failureOptions,
        detailOpen,
        settings,
        onNewDownload,
        onStart,
        onPause,
        onDelete,
        onRecover,
        onOpenFile,
        onOpenFolder,
        onBulkPause,
        onBulkResume,
        onBulkRetry,
        onBulkDelete,
        onBulkOpenFolder,
        onSelectAll,
        selectingAll,
        onPauseAll,
        onResumeAll,
        onSetNav,
        clearSelectedIds,
        setSort,
        setFilters,
        setDetailOpen,
        setSettings,
        setTasks,
        setError,
        setTheme,
        themeIsDark: resolvedTheme === "dark",
        rowDensity,
        setRowDensity,
        requestSpeedLimitPanel,
      }),
    [
      clearSelectedIds,
      detailOpen,
      failureOptions,
      filters,
      globalStats,
      nav,
      onBulkDelete,
      onBulkOpenFolder,
      onSelectAll,
      onBulkPause,
      onBulkResume,
      onBulkRetry,
      onDelete,
      onNewDownload,
      onOpenFile,
      onOpenFolder,
      onPause,
      onPauseAll,
      onResumeAll,
      onRecover,
      onSetNav,
      onStart,
      platform,
      requestSpeedLimitPanel,
      resolvedTheme,
      rowDensity,
      selectedIds.length,
      selectedTask,
      selectedTasks,
      selectingAll,
      setDetailOpen,
      setError,
      setFilters,
      setRowDensity,
      setSettings,
      setSort,
      setTasks,
      setTheme,
      settings,
      sortDirection,
      sortKey,
      sourceOptions,
      t,
      visibleTasks,
    ],
  );

  const visibleCommands = useMemo(() => {
    const normalized = normalizeSearch(query);
    const base = normalized
      ? commands.filter((command) => commandMatches(command, normalized))
      : // Disabled commands (and their reasons) appear once the user searches
        // for them; the idle list shows only what can run right now.
        commands.filter((command) => command.featured !== false && command.enabled);

    return base.sort((a, b) => GROUP_ORDER.indexOf(a.group) - GROUP_ORDER.indexOf(b.group));
  }, [commands, query]);

  const groupedCommands = useMemo(
    () =>
      GROUP_ORDER.map((group) => ({
        group,
        commands: visibleCommands.filter((command) => command.group === group),
      })).filter((entry) => entry.commands.length > 0),
    [visibleCommands],
  );

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActiveIndex(0);
    requestAnimationFrame(() => inputRef.current?.focus());
  }, [open]);

  useEffect(() => {
    const firstEnabled = visibleCommands.findIndex((command) => command.enabled);
    setActiveIndex(firstEnabled >= 0 ? firstEnabled : 0);
  }, [visibleCommands]);

  useEffect(() => {
    if (listRef.current == null) return;
    const id = commandDomId(visibleCommands[activeIndex]?.id ?? "");
    const element = listRef.current.querySelector<HTMLElement>(`#${CSS.escape(id)}`);
    element?.scrollIntoView({ block: "nearest" });
  }, [activeIndex, visibleCommands]);

  const findEnabledIndex = useCallback(
    (from: number, direction: 1 | -1) => {
      const length = visibleCommands.length;
      if (length === 0) return -1;
      let index = from;
      for (let step = 0; step < length; step++) {
        index = (index + direction + length) % length;
        if (visibleCommands[index]?.enabled) return index;
      }
      return from;
    },
    [visibleCommands],
  );

  async function runCommand(command: PaletteCommand) {
    if (!command.enabled || runningId) return;

    try {
      setRunningId(command.id);
      await command.run();
      onOpenChange(false);
    } catch (err) {
      log.error("command execution failed", command.id, err);
      const message = errorMessage(err);
      setError(message);
      addToast({
        tone: "error",
        title: t("toast.actionFailed"),
        description: message,
      });
    } finally {
      setRunningId(null);
    }
  }

  function onKeyDown(event: React.KeyboardEvent) {
    if (visibleCommands.length === 0) {
      if (event.key === "Escape") onOpenChange(false);
      return;
    }

    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex((index) => findEnabledIndex(index, 1));
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex((index) => findEnabledIndex(index, -1));
      return;
    }
    if (event.key === "Home") {
      event.preventDefault();
      const firstEnabled = visibleCommands.findIndex((c) => c.enabled);
      if (firstEnabled >= 0) setActiveIndex(firstEnabled);
      return;
    }
    if (event.key === "End") {
      event.preventDefault();
      for (let i = visibleCommands.length - 1; i >= 0; i--) {
        if (visibleCommands[i]?.enabled) {
          setActiveIndex(i);
          break;
        }
      }
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      const command = visibleCommands[activeIndex];
      if (command?.enabled) void runCommand(command);
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      onOpenChange(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-2xl">
        <DialogHeader>
          <DialogTitle>{t("palette.title")}</DialogTitle>
          <DialogDescription className="sr-only">{t("palette.description")}</DialogDescription>
        </DialogHeader>
        <DialogBody className="flex flex-col overflow-hidden p-0" onKeyDown={onKeyDown}>
          <div className="shrink-0 border-b border-border-subtle p-3">
            <div className="relative">
              <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-text-muted" />
              <Input
                ref={inputRef}
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder={t("palette.searchPlaceholder")}
                aria-label={t("palette.searchPlaceholder")}
                className="h-9 bg-surface-base pl-9"
                role="combobox"
                aria-expanded={open}
                aria-controls="command-palette-results"
                aria-activedescendant={
                  visibleCommands[activeIndex] ? commandDomId(visibleCommands[activeIndex].id) : undefined
                }
              />
            </div>
          </div>

          <div
            ref={listRef}
            id="command-palette-results"
            role="listbox"
            aria-label={t("palette.resultsAria")}
            className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-2"
          >
            {groupedCommands.length === 0 ? (
              <p className="px-3 py-8 text-center text-sm text-text-muted">{t("palette.noResults")}</p>
            ) : (
              groupedCommands.map((entry) => (
                <div key={entry.group} className="py-1">
                  <p className="px-2 pb-1 text-[11px] font-semibold text-text-muted">
                    {t(`palette.groups.${entry.group}`)}
                  </p>
                  <div className="space-y-1">
                    {entry.commands.map((command) => {
                      const commandIndex = visibleCommands.findIndex((entryCommand) => entryCommand.id === command.id);
                      return (
                        <CommandRow
                          key={command.id}
                          command={command}
                          active={commandIndex === activeIndex}
                          running={runningId === command.id}
                          onMouseEnter={() => setActiveIndex(commandIndex)}
                          onRun={() => void runCommand(command)}
                        />
                      );
                    })}
                  </div>
                </div>
              ))
            )}
          </div>
        </DialogBody>
      </DialogContent>
    </Dialog>
  );
}

function CommandRow({
  command,
  active,
  running,
  onMouseEnter,
  onRun,
}: {
  command: PaletteCommand;
  active: boolean;
  running: boolean;
  onMouseEnter: () => void;
  onRun: () => void;
}) {
  const Icon = command.icon;
  return (
    <button
      type="button"
      id={commandDomId(command.id)}
      role="option"
      aria-selected={active}
      disabled={!command.enabled || running}
      onMouseEnter={onMouseEnter}
      onClick={onRun}
      className={cn(
        "flex w-full items-center gap-3 rounded-md px-2.5 py-2 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-primary",
        active && "bg-surface-raised",
        command.enabled ? "text-text-primary hover:bg-surface-raised" : "cursor-not-allowed text-text-muted",
        command.danger && command.enabled && "text-status-danger",
      )}
    >
      <span
        className={cn(
          "flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-surface-base text-text-muted",
          active && "text-accent-primary",
          command.danger && command.enabled && "text-status-danger",
        )}
      >
        {Icon ? <Icon className="h-4 w-4" /> : null}
      </span>
      <span className="min-w-0 flex-1">
        <span className="flex min-w-0 items-center gap-2">
          <span className="truncate text-sm font-medium" title={command.label}>
            {command.label}
          </span>
          {command.active ? <Check className="h-3.5 w-3.5 shrink-0 text-accent-primary" /> : null}
        </span>
        <span
          className="block truncate text-xs text-text-muted"
          title={command.enabled ? command.description : command.disabledReason}
        >
          {command.enabled ? command.description : command.disabledReason}
        </span>
      </span>
      {command.shortcut ? (
        <kbd className="shrink-0 rounded border border-border-subtle px-1.5 py-0.5 font-mono text-[10px] text-text-muted">
          {command.shortcut}
        </kbd>
      ) : null}
    </button>
  );
}

function buildCommands({
  t,
  platform,
  selectedTask,
  selectedTasks,
  selectedCount,
  visibleTasks,
  globalStats,
  nav,
  sortKey,
  sortDirection,
  filters,
  sourceOptions,
  failureOptions,
  detailOpen,
  settings,
  onNewDownload,
  onStart,
  onPause,
  onDelete,
  onRecover,
  onOpenFile,
  onOpenFolder,
  onBulkPause,
  onBulkResume,
  onBulkRetry,
  onBulkDelete,
  onBulkOpenFolder,
  onSelectAll,
  selectingAll,
  onPauseAll,
  onResumeAll,
  onSetNav,
  clearSelectedIds,
  setSort,
  setFilters,
  setDetailOpen,
  setSettings,
  setTasks,
  setError,
  setTheme,
  themeIsDark,
  rowDensity,
  setRowDensity,
  requestSpeedLimitPanel,
}: {
  t: TFunction;
  platform: Platform;
  selectedTask: Task | null;
  selectedTasks: Task[];
  selectedCount: number;
  visibleTasks: Task[];
  globalStats: { active: number; queued: number; paused: number; waitingNetwork: number; failed: number };
  nav: NavFilter;
  sortKey: TaskSortKey;
  sortDirection: TaskSortDirection;
  filters: TaskFilters;
  sourceOptions: string[];
  failureOptions: string[];
  detailOpen: boolean;
  settings: AppSettings | null;
  onNewDownload: () => void;
  onStart: () => void;
  onPause: () => void;
  onDelete: () => void;
  onRecover: () => void;
  onOpenFile: () => void;
  onOpenFolder: () => void;
  onBulkPause: (tasks: Task[]) => void;
  onBulkResume: (tasks: Task[]) => void;
  onBulkRetry: (tasks: Task[]) => void;
  onBulkDelete: (tasks: Task[]) => void;
  onBulkOpenFolder: (tasks: Task[]) => void;
  onSelectAll: () => void | Promise<void>;
  selectingAll?: boolean;
  onPauseAll: () => void;
  onResumeAll: () => void;
  onSetNav: (nav: NavFilter) => void;
  clearSelectedIds: () => void;
  setSort: (key: TaskSortKey, direction?: TaskSortDirection) => void;
  setFilters: (filters: Partial<TaskFilters>) => void;
  setDetailOpen: (open: boolean) => void;
  setSettings: (settings: AppSettings) => void;
  setTasks: (tasks: Task[]) => void;
  setError: (error: string | null) => void;
  setTheme: (theme: string) => void;
  themeIsDark: boolean;
  rowDensity: RowDensity;
  setRowDensity: (density: RowDensity) => void;
  requestSpeedLimitPanel: () => void;
}): PaletteCommand[] {
  const noTask = t("palette.disabled.noTask");
  const noSelection = t("palette.disabled.noSelection");
  const noVisibleTasks = t("palette.disabled.noVisibleTasks");
  const settingsUnavailable = t("palette.disabled.settingsUnavailable");
  const selectedName = selectedTask?.fileName ?? "";
  const currentLimit = Number(settings?.globalSpeedLimitBps ?? 0);

  const selectedActions = selectedTask ? allowedTransferActions(selectedTask) : [];
  const canStart = selectedActions.includes("resume");
  const canPause = selectedActions.includes("pause");
  // Same fix as the row banner and Mod+R: a restart-only failure offers
  // Restart here instead of a disabled "Retry" that never named the way out.
  const recoverAction = selectedTask ? primaryRecoveryAction(selectedTask) : null;
  const canOpenFile = selectedTask?.status === "completed";
  const hasSelectedTasks = selectedTasks.length > 0;
  const canBulkPause = selectedTasks.some((task) => allowedTransferActions(task).includes("pause"));
  const canBulkResume = selectedTasks.some((task) => allowedTransferActions(task).includes("resume"));
  const canBulkRetry = selectedTasks.some((task) => allowedTransferActions(task).includes("retry"));
  // UX-05: gate on DB-wide stats, not the loaded page subset.
  const canPauseAll = globalStats.active + globalStats.queued > 0;
  const canResumeAll = globalStats.paused + globalStats.waitingNetwork > 0;
  const filtersActive =
    filters.fileType !== DEFAULT_FILTERS.fileType ||
    filters.source !== DEFAULT_FILTERS.source ||
    filters.failure !== DEFAULT_FILTERS.failure ||
    filters.resume !== DEFAULT_FILTERS.resume;

  const commands: PaletteCommand[] = [];
  const push = (command: PaletteCommand) => commands.push(command);
  const keyword = (...items: string[]) => items;

  push({
    id: "app.new-download",
    label: t("palette.newDownload"),
    description: t("palette.descriptions.newDownload"),
    group: "app",
    icon: Plus,
    keywords: keyword("new", "download", "add", "url", "新建", "下载", "添加"),
    shortcut: shortcutLabels("newDownload", platform)[0],
    enabled: true,
    featured: true,
    run: onNewDownload,
  });
  push({
    id: "app.storage",
    label: t("nav.storage"),
    description: t("storageCenter.subtitle"),
    group: "app",
    icon: HardDrive,
    keywords: keyword("storage", "disk", "cleanup", "temp", "staging", "存储", "清理", "磁盘"),
    enabled: true,
    active: nav === "storage",
    featured: true,
    run: () => onSetNav("storage"),
  });
  push({
    id: "app.recovery",
    label: t("recoveryCenter.title"),
    description: t("recoveryCenter.subtitle"),
    group: "app",
    icon: LifeBuoy,
    keywords: keyword("recovery", "failed", "attention", "retry", "恢复", "失败", "重试"),
    enabled: true,
    active: nav === "recovery",
    featured: true,
    run: () => onSetNav("recovery"),
  });
  push({
    id: "app.backup",
    label: t("nav.backup"),
    description: t("backupCenter.subtitle"),
    group: "app",
    icon: DatabaseBackup,
    keywords: keyword("backup", "restore", "migrate", "export", "备份", "恢复", "迁移", "导出"),
    enabled: true,
    active: nav === "backup",
    featured: true,
    run: () => onSetNav("backup"),
  });
  push({
    id: "app.settings",
    label: t("palette.commands.openSettings"),
    description: t("palette.descriptions.openSettings"),
    group: "app",
    icon: Settings,
    keywords: keyword("settings", "preferences", "配置", "设置"),
    shortcut: shortcutLabels("settings", platform)[0],
    enabled: true,
    active: nav === "settings",
    featured: true,
    run: () => onSetNav("settings"),
  });
  push({
    id: "app.about",
    label: t("palette.commands.openAbout"),
    description: t("palette.descriptions.openAbout"),
    group: "app",
    icon: Info,
    keywords: keyword("about", "version", "info", "关于", "版本", "信息"),
    enabled: true,
    active: nav === "about",
    featured: false,
    run: () => onSetNav("about"),
  });
  // One toggle instead of a dark/light pair: listing both meant one entry was
  // always a no-op, and users could not tell which was live.
  push(
    themeIsDark
      ? {
          id: "app.theme.light",
          label: t("palette.commands.themeLight"),
          description: t("palette.descriptions.themeLight"),
          group: "app",
          icon: Sun,
          keywords: keyword("light", "theme", "浅色", "亮色", "模式"),
          enabled: true,
          run: () => setTheme("light"),
        }
      : {
          id: "app.theme.dark",
          label: t("palette.commands.themeDark"),
          description: t("palette.descriptions.themeDark"),
          group: "app",
          icon: Moon,
          keywords: keyword("dark", "theme", "深色", "暗夜", "模式"),
          enabled: true,
          run: () => setTheme("dark"),
        },
  );

  push({
    id: "task.start",
    label: t("palette.start"),
    description: t("palette.descriptions.task", { name: selectedName }),
    group: "task",
    icon: Play,
    keywords: keyword("start", "resume", "continue", "开始", "继续"),
    enabled: canStart,
    disabledReason: selectedTask ? t("palette.disabled.cannotStart") : noTask,
    featured: true,
    run: onStart,
  });
  push({
    id: "task.pause",
    label: t("palette.pause"),
    description: t("palette.descriptions.task", { name: selectedName }),
    group: "task",
    icon: Pause,
    keywords: keyword("pause", "stop", "暂停"),
    enabled: canPause,
    disabledReason: selectedTask ? t("palette.disabled.cannotPause") : noTask,
    featured: true,
    run: onPause,
  });
  push({
    id: "task.recover",
    label:
      recoverAction === null || recoverAction === "retry"
        ? t("palette.retry")
        : recoverAction === "restart"
          ? t("palette.restart")
          : t("palette.recoverWith", {
              action: selectedTask ? recoveryActionLabel(selectedTask, recoverAction, t) : "",
            }),
    description:
      recoverAction === "restart" && selectedTask
        ? (restartCost(selectedTask, t) ?? t("palette.descriptions.task", { name: selectedName }))
        : t("palette.descriptions.task", { name: selectedName }),
    group: "task",
    icon: recoverAction ? recoveryActionIcon(recoverAction) : RotateCcw,
    keywords: keyword("retry", "again", "restart", "recover", "fix", "重试", "重新开始", "恢复"),
    shortcut: shortcutLabels("recoverTask", platform)[0],
    enabled: recoverAction !== null,
    disabledReason: selectedTask ? t("palette.disabled.cannotRetry") : noTask,
    featured: true,
    danger: recoverAction === "restart",
    run: onRecover,
  });
  push({
    id: "task.open-file",
    label: t("palette.openFile"),
    description: t("palette.descriptions.task", { name: selectedName }),
    group: "task",
    icon: File,
    keywords: keyword("open", "file", "打开", "文件"),
    shortcut: shortcutLabels("openFile", platform)[0],
    enabled: canOpenFile,
    disabledReason: selectedTask ? t("palette.disabled.completedOnly") : noTask,
    featured: true,
    run: onOpenFile,
  });
  push({
    id: "task.open-folder",
    label: t("palette.openFolder"),
    description: t("palette.descriptions.task", { name: selectedName }),
    group: "task",
    icon: FolderOpen,
    keywords: keyword("open", "folder", "directory", "打开", "文件夹", "目录"),
    shortcut: shortcutLabels("openFolder", platform)[0],
    enabled: !!selectedTask,
    disabledReason: noTask,
    featured: true,
    run: onOpenFolder,
  });
  push({
    id: "task.toggle-details",
    label: detailOpen ? t("palette.commands.hideDetails") : t("palette.commands.showDetails"),
    description: t("palette.descriptions.task", { name: selectedName }),
    group: "task",
    icon: detailOpen ? EyeOff : Eye,
    keywords: keyword("details", "drawer", "inspect", "详情", "详细"),
    shortcut: shortcutLabels("toggleDetails", platform)[0],
    enabled: !!selectedTask,
    disabledReason: noTask,
    featured: true,
    run: () => setDetailOpen(!detailOpen),
  });
  push({
    id: "task.delete",
    label: t("palette.delete"),
    description: t("palette.descriptions.task", { name: selectedName }),
    group: "task",
    icon: Trash2,
    keywords: keyword("delete", "remove", "删除", "移除"),
    shortcut: shortcutLabels("deleteTask", platform)[0],
    enabled: !!selectedTask,
    disabledReason: noTask,
    danger: true,
    featured: true,
    run: onDelete,
  });

  push({
    id: "bulk.select-visible",
    label: t("palette.commands.selectVisible", { count: visibleTasks.length }),
    description: t("palette.descriptions.selectVisible"),
    group: "bulk",
    icon: ListChecks,
    keywords: keyword("select", "matching", "current", "选择", "当前结果"),
    shortcut: shortcutLabels("selectAll", platform)[0],
    enabled: visibleTasks.length > 0 && !selectingAll,
    disabledReason: selectingAll ? t("taskList.loadingMore") : noVisibleTasks,
    featured: true,
    run: onSelectAll,
  });
  push({
    id: "bulk.clear-selection",
    label: t("palette.commands.clearSelection", { count: selectedCount }),
    description: t("palette.descriptions.clearSelection"),
    group: "bulk",
    icon: ListChecks,
    keywords: keyword("clear", "selection", "unselect", "清除", "取消选择"),
    shortcut: shortcutLabels("clearSelection", platform)[0],
    enabled: selectedCount > 0,
    disabledReason: noSelection,
    featured: true,
    run: clearSelectedIds,
  });
  push({
    id: "bulk.pause",
    label: t("palette.commands.bulkPause", { count: selectedTasks.length }),
    description: t("palette.descriptions.bulk", { count: selectedTasks.length }),
    group: "bulk",
    icon: Pause,
    keywords: keyword("bulk", "pause", "selected", "批量", "暂停", "选中"),
    enabled: canBulkPause,
    disabledReason: hasSelectedTasks ? t("palette.disabled.noPausableSelection") : noSelection,
    featured: true,
    run: () => onBulkPause(selectedTasks),
  });
  push({
    id: "bulk.resume",
    label: t("palette.commands.bulkResume", { count: selectedTasks.length }),
    description: t("palette.descriptions.bulk", { count: selectedTasks.length }),
    group: "bulk",
    icon: Play,
    keywords: keyword("bulk", "resume", "start", "selected", "批量", "继续"),
    enabled: canBulkResume,
    disabledReason: hasSelectedTasks ? t("palette.disabled.noResumableSelection") : noSelection,
    featured: true,
    run: () => onBulkResume(selectedTasks),
  });
  push({
    id: "bulk.retry",
    label: t("palette.commands.bulkRetry", { count: selectedTasks.length }),
    description: t("palette.descriptions.bulk", { count: selectedTasks.length }),
    group: "bulk",
    icon: RotateCcw,
    keywords: keyword("bulk", "retry", "selected", "批量", "重试"),
    enabled: canBulkRetry,
    disabledReason: hasSelectedTasks ? t("palette.disabled.noRetryableSelection") : noSelection,
    featured: true,
    run: () => onBulkRetry(selectedTasks),
  });
  push({
    id: "bulk.open-folder",
    label: t("palette.commands.bulkOpenFolder"),
    description: t("palette.descriptions.bulkOpenFolder"),
    group: "bulk",
    icon: FolderOpen,
    keywords: keyword("bulk", "open", "folder", "selected", "批量", "文件夹"),
    enabled: hasSelectedTasks,
    disabledReason: noSelection,
    featured: true,
    run: () => onBulkOpenFolder(selectedTasks),
  });
  push({
    id: "bulk.delete",
    label: t("palette.commands.bulkDelete", { count: selectedTasks.length }),
    description: t("palette.descriptions.bulk", { count: selectedTasks.length }),
    group: "bulk",
    icon: Trash2,
    keywords: keyword("bulk", "delete", "remove", "selected", "批量", "删除"),
    enabled: hasSelectedTasks,
    disabledReason: noSelection,
    featured: true,
    danger: true,
    run: () => onBulkDelete(selectedTasks),
  });

  // Global transfer controls live in the palette (not always-on chrome).
  push({
    id: "bulk.pause-all",
    label: t("palette.commands.pauseAll"),
    description: t("palette.descriptions.pauseAll"),
    group: "bulk",
    icon: Pause,
    keywords: keyword("pause", "all", "global", "全部", "暂停"),
    enabled: canPauseAll,
    disabledReason: t("palette.disabled.noPauseableTasks"),
    run: () => onPauseAll(),
  });
  push({
    id: "bulk.resume-all",
    label: t("palette.commands.resumeAll"),
    description: t("palette.descriptions.resumeAll"),
    group: "bulk",
    icon: Play,
    keywords: keyword("resume", "start", "all", "global", "全部", "继续", "开始"),
    enabled: canResumeAll,
    disabledReason: t("palette.disabled.noResumableTasks"),
    run: () => onResumeAll(),
  });

  // One entry per view, in shortcut order (1–7). Workspaces such as Storage
  // and Settings live in the App group only; listing them twice made the
  // palette read as two navigation systems.
  const viewDetails: Partial<
    Record<NavFilter, { description: string; icon: ComponentType<{ className?: string }>; keywords: string[] }>
  > = {
    all: {
      description: t("palette.descriptions.allTasks"),
      icon: ListChecks,
      keywords: keyword("all", "tasks", "home", "全部", "任务", "主页"),
    },
    queue: {
      description: t("queueCenter.subtitle"),
      icon: ListOrdered,
      keywords: keyword("queue", "schedule", "order", "waiting", "队列", "调度", "顺序"),
    },
    issues: {
      description: t("palette.descriptions.issues"),
      icon: CircleAlert,
      keywords: keyword("attention", "failed", "decision", "blocked", "error", "needs", "待处理", "失败", "需要处理"),
    },
    downloading: {
      description: t("palette.descriptions.downloading"),
      icon: ListChecks,
      keywords: keyword("active", "running", "下载中"),
    },
    completed: {
      description: t("palette.descriptions.completed"),
      icon: ListChecks,
      keywords: keyword("done", "finished", "已完成"),
    },
    paused: {
      description: t("palette.descriptions.paused"),
      icon: ListChecks,
      keywords: keyword("stopped", "已暂停"),
    },
  };
  NAV_SHORTCUT_DIGITS.forEach((digit) => {
    const nextNav = NAV_SHORTCUT_KEYS[digit];
    const details = viewDetails[nextNav];
    push({
      id: `view.${nextNav}`,
      label: t(`nav.${nextNav}`),
      description: details?.description ?? t("palette.descriptions.view"),
      group: "views",
      icon: details?.icon ?? ListChecks,
      keywords: [...keyword("view", "filter", nextNav, "视图", "导航"), ...(details?.keywords ?? [])],
      shortcut: shortcutLabels(`nav${digit}`, platform)[0],
      enabled: true,
      active: nav === nextNav || (nextNav === "issues" && (nav === "attention" || nav === "failed")),
      featured: true,
      run: () => onSetNav(nextNav),
    });
  });

  // Density lives in the tool panel, which collapses below `md`; the palette is
  // the only route to it on a narrow window.
  (
    [
      { density: "comfortable", icon: LayoutList },
      { density: "compact", icon: Rows3 },
    ] as const
  ).forEach(({ density, icon }) => {
    push({
      id: `density.${density}`,
      label: t(`taskList.density${density === "compact" ? "Compact" : "Comfortable"}`),
      description: t(
        density === "compact" ? "palette.descriptions.densityCompact" : "palette.descriptions.densityComfortable",
      ),
      group: "views",
      icon,
      keywords: keyword("density", "compact", "comfortable", "row", "行高", "密度", "紧凑", "宽松"),
      enabled: true,
      active: rowDensity === density,
      run: () => setRowDensity(density),
    });
  });

  const sortCommands: Array<{
    id: string;
    label: string;
    key: TaskSortKey;
    direction: TaskSortDirection;
    keywords: string[];
  }> = [
    {
      id: "status",
      label: t("taskList.sortStatusAsc"),
      key: "status",
      direction: "asc",
      keywords: keyword("sort", "status", "排序", "状态"),
    },
    {
      id: "updated",
      label: t("taskList.sortUpdatedDesc"),
      key: "updated_at",
      direction: "desc",
      keywords: keyword("sort", "updated", "recent", "排序", "更新"),
    },
    {
      id: "created",
      label: t("taskList.sortCreatedDesc"),
      key: "created_at",
      direction: "desc",
      keywords: keyword("sort", "created", "newest", "排序", "创建"),
    },
    {
      id: "size",
      label: t("taskList.sortSizeDesc"),
      key: "file_size",
      direction: "desc",
      keywords: keyword("sort", "size", "large", "排序", "大小"),
    },
    {
      id: "progress",
      label: t("taskList.sortProgressDesc"),
      key: "progress",
      direction: "desc",
      keywords: keyword("sort", "progress", "排序", "进度"),
    },
    {
      id: "speed",
      label: t("taskList.sortSpeedDesc"),
      key: "speed",
      direction: "desc",
      keywords: keyword("sort", "speed", "排序", "速度"),
    },
  ];
  sortCommands.forEach((sort) => {
    push({
      id: `sort.${sort.id}`,
      label: sort.label,
      description: t("palette.descriptions.sort"),
      group: "sort",
      icon: SlidersHorizontal,
      keywords: sort.keywords,
      enabled: true,
      active: sortKey === sort.key && sortDirection === sort.direction,
      featured: false,
      run: () => setSort(sort.key, sort.direction),
    });
  });

  push({
    id: "filters.reset",
    label: t("palette.commands.resetFilters"),
    description: t("palette.descriptions.resetFilters"),
    group: "filters",
    icon: Filter,
    keywords: keyword("filter", "reset", "clear", "筛选", "重置", "清除"),
    enabled: filtersActive,
    disabledReason: t("palette.disabled.filtersAlreadyClear"),
    featured: false,
    run: () => setFilters(DEFAULT_FILTERS),
  });

  const fileTypeFilters: Array<[FileTypeFilter, string]> = [
    ["all", t("taskList.allFileTypes")],
    ["archive", t("taskList.fileTypeArchive")],
    ["image", t("taskList.fileTypeImage")],
    ["video", t("taskList.fileTypeVideo")],
    ["document", t("taskList.fileTypeDocument")],
    ["app", t("taskList.fileTypeApp")],
    ["other", t("taskList.fileTypeOther")],
  ];
  fileTypeFilters.forEach(([value, label]) => {
    push({
      id: `filter.file-type.${value}`,
      label: t("palette.commands.filterBy", { label }),
      description: t("taskList.fileType"),
      group: "filters",
      icon: Filter,
      keywords: keyword("filter", "type", value, label, "筛选", "类型"),
      enabled: true,
      active: filters.fileType === value,
      featured: false,
      run: () => setFilters({ fileType: value }),
    });
  });

  const resumeFilters: Array<[ResumeFilter, string]> = [
    ["all", t("taskList.allResume")],
    ["resumable", t("taskList.resumable")],
    ["single_connection", t("taskList.singleConnection")],
  ];
  resumeFilters.forEach(([value, label]) => {
    push({
      id: `filter.resume.${value}`,
      label: t("palette.commands.filterBy", { label }),
      description: t("taskList.resume"),
      group: "filters",
      icon: Filter,
      keywords: keyword("filter", "resume", value, label, "筛选", "续传"),
      enabled: true,
      active: filters.resume === value,
      featured: false,
      run: () => setFilters({ resume: value }),
    });
  });

  [
    ["all", t("taskList.allFailures")],
    ...failureOptions.map(
      (failure) => [failure, t(`taskList.failure_${failure}`, { defaultValue: failure })] as [string, string],
    ),
  ].forEach(([value, label]) => {
    push({
      id: `filter.failure.${value}`,
      label: t("palette.commands.filterBy", { label }),
      description: t("taskList.failure"),
      group: "filters",
      icon: Filter,
      keywords: keyword("filter", "failure", value, label, "筛选", "失败"),
      enabled: true,
      active: filters.failure === value,
      featured: false,
      run: () => setFilters({ failure: value }),
    });
  });

  [["all", t("taskList.allSources")], ...sourceOptions.map((source) => [source, source] as [string, string])].forEach(
    ([value, label]) => {
      push({
        id: `filter.source.${value}`,
        label: t("palette.commands.filterBy", { label }),
        description: t("taskList.source"),
        group: "filters",
        icon: Filter,
        keywords: keyword("filter", "source", "host", value, label, "筛选", "来源"),
        enabled: true,
        active: filters.source === value,
        featured: false,
        run: () => setFilters({ source: value }),
      });
    },
  );

  SPEED_LIMIT_PRESETS.forEach((preset) => {
    const active = preset.value === null ? currentLimit <= 0 : currentLimit === preset.value;
    push({
      id: `speed.${preset.id}`,
      label:
        preset.value === null
          ? t("speedLimit.unlimited")
          : t("palette.commands.setSpeedLimit", { speed: speedLimitPresetLabel(preset.value) }),
      description:
        preset.value === null
          ? t("palette.descriptions.speedUnlimited")
          : t("palette.descriptions.speed", { speed: formatSpeed(preset.value) }),
      group: "speed",
      icon: Gauge,
      keywords: keyword(
        "speed",
        "limit",
        "throttle",
        speedLimitPresetLabel(preset.value),
        t("palette.keywords.speedLimit"),
        t("palette.keywords.speed"),
      ),
      enabled: !!settings,
      disabledReason: settingsUnavailable,
      active,
      featured: preset.value === null || preset.value === 1024 * 1024,
      run: async () => {
        if (!settings) return;
        setSettings(await applyGlobalSpeedLimit(preset.value));
      },
    });
  });

  push({
    id: "speed.custom",
    label: t("palette.commands.setCustomSpeedLimit"),
    description: t("palette.descriptions.speedCustom"),
    group: "speed",
    icon: SlidersHorizontal,
    keywords: keyword("speed", "limit", "custom", "throttle", "自定义", "限速", t("palette.keywords.speedLimit")),
    enabled: !!settings,
    disabledReason: settingsUnavailable,
    // Featured: below `md` the tool panel that hosts the throttle is collapsed, so
    // this has to be findable without typing a query first.
    run: () => requestSpeedLimitPanel(),
  });

  if (canSeedMockTasks) {
    push({
      id: "development.reset-mock-tasks",
      label: t("palette.resetMockTasks"),
      description: t("palette.descriptions.resetMockTasks"),
      group: "development",
      icon: RotateCcw,
      keywords: keyword("debug", "mock", "seed", "reset", "开发", "模拟"),
      enabled: true,
      featured: false,
      run: async () => {
        setTasks(await seedMockTasks());
        setError(null);
      },
    });
  }

  return commands;
}

function normalizeSearch(value: string): string {
  return value.trim().toLowerCase();
}

function commandMatches(command: PaletteCommand, query: string): boolean {
  return [command.label, command.description, command.group, ...command.keywords]
    .join(" ")
    .toLowerCase()
    .includes(query);
}

function commandDomId(id: string): string {
  return `palette-command-${id.replace(/[^a-z0-9_-]/gi, "-")}`;
}
