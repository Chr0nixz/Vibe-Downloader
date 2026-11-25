import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "@/components/ui/tooltip";
import type { IntegrityPassport } from "@/generated/bindings";
import { useTaskDataStore } from "@/stores/task-store";
import type { Task } from "@/types/task";
import { TaskDetails } from "./TaskDetails";

const layout = vi.hoisted(() => ({ compact: false }));
const mocks = vi.hoisted(() => ({
  computeFileHash: vi.fn(),
  finishLiveRecording: vi.fn(),
  getIntegrityPassport: vi.fn(),
  getSegmentSummary: vi.fn(),
  getTaskProxySettings: vi.fn(),
  getTaskRequestProfile: vi.fn().mockResolvedValue({
    taskId: "task",
    userAgent: null,
    referer: null,
    customHeaders: [],
    sensitiveHeaderNames: [],
    sensitiveExpiresAt: null,
    sensitiveExpired: false,
  }),
  updateTaskRequestProfile: vi.fn(),
  getTorrentRuntimeSnapshot: vi.fn(),
  getMediaTaskDetails: vi.fn().mockResolvedValue(null),
  listDashSegmentsPage: vi.fn(),
  listHlsSegmentsPage: vi.fn(),
  listMetalinkMirrors: vi.fn(),
  listSegmentsPage: vi.fn(),
  listSftpKnownHosts: vi.fn(),
  listTaskEventsPage: vi.fn(),
  listTaskRequestsPage: vi.fn(),
  onTaskUpdated: vi.fn(),
  retryTaskWithMirror: vi.fn(),
  updateTaskProxySettings: vi.fn(),
  updateTaskTransferOptions: vi.fn(),
  updateTorrentFileSelection: vi.fn(),
  updateTorrentSeeding: vi.fn(),
  verifyTaskHash: vi.fn(),
  unlisten: vi.fn(),
}));

vi.mock("react-i18next", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react-i18next")>();
  return {
    ...actual,
    useTranslation: () => ({
      t: (key: string) => key,
    }),
  };
});

vi.mock("@/hooks/use-shell-layout", () => ({
  useIsCompactShell: () => layout.compact,
}));

vi.mock("@/lib/tauri", () => ({
  computeFileHash: mocks.computeFileHash,
  finishLiveRecording: mocks.finishLiveRecording,
  getIntegrityPassport: mocks.getIntegrityPassport,
  getSegmentSummary: mocks.getSegmentSummary,
  getTaskProxySettings: mocks.getTaskProxySettings,
  getTaskRequestProfile: mocks.getTaskRequestProfile,
  updateTaskRequestProfile: mocks.updateTaskRequestProfile,
  getTorrentRuntimeSnapshot: mocks.getTorrentRuntimeSnapshot,
  getMediaTaskDetails: mocks.getMediaTaskDetails,
  listDashSegmentsPage: mocks.listDashSegmentsPage,
  listHlsSegmentsPage: mocks.listHlsSegmentsPage,
  listMetalinkMirrors: mocks.listMetalinkMirrors,
  listSegmentsPage: mocks.listSegmentsPage,
  listSftpKnownHosts: mocks.listSftpKnownHosts,
  listTaskEventsPage: mocks.listTaskEventsPage,
  listTaskRequestsPage: mocks.listTaskRequestsPage,
  onTaskUpdated: mocks.onTaskUpdated,
  retryTaskWithMirror: mocks.retryTaskWithMirror,
  updateTaskProxySettings: mocks.updateTaskProxySettings,
  updateTaskTransferOptions: mocks.updateTaskTransferOptions,
  updateTorrentFileSelection: mocks.updateTorrentFileSelection,
  updateTorrentSeeding: mocks.updateTorrentSeeding,
  verifyTaskHash: mocks.verifyTaskHash,
}));

function makeTask(id: string, fileName = `${id}.zip`, overrides: Partial<Task> = {}): Task {
  const now = "2026-07-14T00:00:00.000Z";
  return {
    id,
    url: `https://example.com/${fileName}`,
    finalUrl: null,
    protocol: "https",
    taskKind: "single_file",
    fileName,
    saveDir: "D:\\Downloads",
    tempPath: null,
    finalPath: null,
    totalSize: 1024,
    downloadedBytes: 256,
    status: "paused",
    etag: null,
    lastModified: null,
    contentType: "application/zip",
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

function seedTasks(tasks: Task[]) {
  useTaskDataStore.setState({
    tasks,
    taskIds: tasks.map((task) => task.id),
    taskById: Object.fromEntries(tasks.map((task) => [task.id, task])),
    taskIndexById: Object.fromEntries(tasks.map((task, index) => [task.id, index])),
  });
}

function makePassport(taskId: string, overrides: Partial<IntegrityPassport> = {}): IntegrityPassport {
  return {
    taskId,
    fileName: `${taskId}.zip`,
    sourceUrl: "https://example.com/x.zip",
    finalUrl: null,
    protocol: "https",
    taskKind: "single_file",
    status: "completed",
    totalBytes: "1024",
    downloadedBytes: "1024",
    createdAt: "2026-07-14T00:00:00.000Z",
    startedAt: null,
    completedAt: "2026-07-14T01:00:00.000Z",
    resumeCount: 0,
    segmentRetries: 0,
    supportsResume: true,
    remoteValidators: ["range"],
    checksums: [],
    checksumState: "not_provided",
    stagingCleanup: "complete",
    finalPath: "D:\\Downloads\\x.zip",
    ...overrides,
  };
}

function renderDetails(taskId: string, onClose = vi.fn()) {
  const view = render(
    <TooltipProvider>
      <TaskDetails taskId={taskId} open onClose={onClose} onResolveAttention={vi.fn()} />
    </TooltipProvider>,
  );
  return { ...view, onClose };
}

describe("TaskDetails", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    layout.compact = false;
    mocks.listSegmentsPage.mockResolvedValue({ items: [], nextCursor: null });
    mocks.listHlsSegmentsPage.mockResolvedValue({ items: [], nextCursor: null });
    mocks.listDashSegmentsPage.mockResolvedValue({ items: [], nextCursor: null });
    mocks.listTaskEventsPage.mockResolvedValue({ items: [], nextCursor: null });
    mocks.listTaskRequestsPage.mockResolvedValue({ items: [], nextCursor: null });
    mocks.getSegmentSummary.mockResolvedValue({
      total: 0,
      active: 0,
      completed: 0,
      failed: 0,
      downloadedBytes: "0",
      speedBps: "0",
    });
    mocks.listSftpKnownHosts.mockResolvedValue([]);
    mocks.getTaskProxySettings.mockResolvedValue({
      taskId: "task-details",
      mode: "inherit",
      proxyUrl: "",
      proxyUsername: "",
      proxyPasswordSaved: false,
      noProxy: "",
    });
    mocks.finishLiveRecording.mockResolvedValue({});
    mocks.getIntegrityPassport.mockResolvedValue(makePassport("task-details"));
    mocks.onTaskUpdated.mockResolvedValue(mocks.unlisten);
    // ScrollArea (Radix) needs ResizeObserver in jsdom.
    globalThis.ResizeObserver = class {
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;
  });

  it("loads only the data required by the selected detail tab", async () => {
    const user = userEvent.setup();
    const task = makeTask("task-tabs", "tabs.zip");
    seedTasks([task]);
    renderDetails(task.id);

    expect(screen.getByRole("complementary")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "tabs.zip" })).toBeInTheDocument();
    // HTTPS segments are byte ranges, so the overview's chunk map loads them
    // once; the Segments sub-tab reuses them instead of fetching again.
    await waitFor(() => expect(mocks.listSegmentsPage).toHaveBeenCalledTimes(1));
    expect(mocks.listTaskRequestsPage).not.toHaveBeenCalled();

    await user.click(screen.getByRole("tab", { name: "taskDetails.diagnostics" }));
    expect(await screen.findByText("taskDetails.noChunks")).toBeInTheDocument();
    expect(mocks.listSegmentsPage).toHaveBeenCalledTimes(1);

    await user.click(screen.getByRole("tab", { name: "taskDetails.logs" }));
    // The Overview timeline also loads events, so this is the second fetch.
    await waitFor(() => expect(mocks.listTaskEventsPage).toHaveBeenCalledTimes(2));
    expect(screen.getByText("taskDetails.noLogs")).toBeInTheDocument();
  });

  it("allows changing a running task's speed limit and priority", async () => {
    const user = userEvent.setup();
    const task = makeTask("task-live-speed", "live-speed.zip", { status: "downloading" });
    seedTasks([task]);
    mocks.updateTaskTransferOptions.mockResolvedValue({ ...task, taskSpeedLimitBps: "2097152" });
    renderDetails(task.id);

    await user.click(screen.getByRole("button", { name: "taskDetails.advancedSettings" }));

    const speedLimit = document.getElementById("task-speed-limit") as HTMLInputElement;
    expect(speedLimit).toBeEnabled();
    expect(screen.getByRole("combobox", { name: "taskDetails.priority" })).toBeEnabled();
    expect(screen.getByText("taskDetails.transferSettingsRunningHint")).toBeInTheDocument();

    await user.type(speedLimit, "2");
    await user.click(screen.getByRole("button", { name: "taskDetails.saveTransfer" }));
    await waitFor(() => expect(mocks.updateTaskTransferOptions).toHaveBeenCalled());
  });

  it("keeps task state anchored while diagnostics change evidence views", async () => {
    const user = userEvent.setup();
    const task = makeTask("task-diagnostics-context", "context.zip", { status: "paused" });
    seedTasks([task]);
    renderDetails(task.id);

    expect(screen.getByText("task.status.paused")).toBeInTheDocument();
    await user.click(screen.getByRole("tab", { name: "taskDetails.diagnostics" }));

    // One scroll with sections, not tabs inside the tab.
    expect(screen.getByRole("heading", { name: "taskDetails.segments" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "taskDetails.requests" })).toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: "taskDetails.requests" })).not.toBeInTheDocument();
    expect(screen.getByText("task.status.paused")).toBeInTheDocument();
  });

  it("shows the integrity passport with honest checksum copy on completed tasks", async () => {
    const task = makeTask("task-passport", "iso.zip", { status: "completed" });
    mocks.getIntegrityPassport.mockResolvedValue(makePassport(task.id));
    seedTasks([task]);
    renderDetails(task.id);

    await waitFor(() => expect(mocks.getIntegrityPassport).toHaveBeenCalledWith(task.id));
    expect(screen.getByText("taskDetails.passport.title")).toBeInTheDocument();
    // Honesty rule: an unconfigured checksum says so explicitly.
    expect(screen.getByText("taskDetails.passport.checksumState.notProvided")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "taskDetails.passport.copyReport" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "taskDetails.passport.exportJson" })).toBeInTheDocument();
    // No verified hash → the compute action is offered.
    expect(screen.getByRole("button", { name: "taskDetails.passport.computeHash" })).toBeInTheDocument();
  });

  it("hides the passport card for tasks that are not completed", async () => {
    const task = makeTask("task-active", "active.zip", { status: "downloading" });
    seedTasks([task]);
    renderDetails(task.id);

    expect(screen.queryByText("taskDetails.passport.title")).not.toBeInTheDocument();
  });

  it("renders timeline milestones with trigger badges on the overview tab", async () => {
    const task = makeTask("task-timeline", "tl.zip", { status: "downloading" });
    mocks.listTaskEventsPage.mockResolvedValue({
      items: [
        { id: "3", taskId: task.id, eventType: "started", payload: null, createdAt: "2026-07-14T02:00:00.000Z" },
        {
          id: "2",
          taskId: task.id,
          eventType: "bt_metadata_fetching",
          payload: null,
          createdAt: "2026-07-14T01:30:00.000Z",
        },
        { id: "1", taskId: task.id, eventType: "created", payload: null, createdAt: "2026-07-14T01:00:00.000Z" },
      ],
      nextCursor: null,
    });
    seedTasks([task]);
    renderDetails(task.id);

    expect(screen.getByText("taskDetails.timeline.title")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByText("taskEvent.started")).toBeInTheDocument());
    expect(screen.getByText("taskEvent.created")).toBeInTheDocument();
    // Engine chatter stays in the Logs tab.
    expect(screen.queryByText("bt_metadata_fetching")).not.toBeInTheDocument();
    expect(screen.getByText("taskDetails.timeline.trigger.scheduler")).toBeInTheDocument();
    expect(screen.getByText("taskDetails.timeline.trigger.user")).toBeInTheDocument();
  });

  it("loads torrent runtime snapshot only on the overview tab", async () => {
    const user = userEvent.setup();
    const task = makeTask("task-bt", "bt.torrent", { protocol: "bt", status: "downloading" });
    mocks.getTorrentRuntimeSnapshot.mockResolvedValue({
      taskId: task.id,
      metadataStatus: "ready",
      completedPieces: "0",
      verifiedPieces: "0",
      pieceCount: "1",
      pieceBitfieldBase64: null,
      peerCount: "0",
      seedCount: null,
      dhtStatus: null,
      trackers: [],
      uploadBytes: "0",
      uploadSpeedBps: "0",
      ratio: 0,
      seedingEnabled: false,
      seedingState: "disabled",
      seedRatioLimit: null,
      seedTimeLimitSeconds: null,
      lastErrorCode: null,
      lastErrorMessage: null,
      updatedAt: task.updatedAt,
    });
    seedTasks([task]);
    renderDetails(task.id);

    await waitFor(() => expect(mocks.getTorrentRuntimeSnapshot).toHaveBeenCalledTimes(1));

    await user.click(screen.getByRole("tab", { name: "taskDetails.diagnostics" }));
    expect(screen.queryByRole("tab", { name: "taskDetails.segments" })).not.toBeInTheDocument();
    await waitFor(() => expect(mocks.listTaskRequestsPage).toHaveBeenCalled());
    expect(mocks.listSegmentsPage).not.toHaveBeenCalled();
    const callsAfterLeave = mocks.getTorrentRuntimeSnapshot.mock.calls.length;
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(mocks.getTorrentRuntimeSnapshot).toHaveBeenCalledTimes(callsAfterLeave);
  });

  it("keeps BT file selection reachable when metadata has no runtime session", async () => {
    const task = makeTask("task-bt-selection", "magnet-selection", {
      protocol: "magnet",
      url: "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      status: "needs_attention",
      errorCode: "bt_file_selection_required",
      errorMessage: JSON.stringify({
        code: "bt_file_selection_required",
        message: "Choose at least one torrent file before downloading.",
        recoverable: true,
        actions: ["check_url"],
      }),
      recoveryActions: ["check_url"],
      files: [
        {
          id: "bt-file-1",
          taskId: "task-bt-selection",
          relativePath: "docs/readme.txt",
          fileName: "readme.txt",
          saveDir: "D:\\Downloads",
          tempPath: null,
          finalPath: null,
          totalSize: 120,
          downloadedBytes: 0,
          selected: false,
          status: "queued",
          contentType: "text/plain",
        },
        {
          id: "bt-file-2",
          taskId: "task-bt-selection",
          relativePath: "bin/app.exe",
          fileName: "app.exe",
          saveDir: "D:\\Downloads",
          tempPath: null,
          finalPath: null,
          totalSize: 240,
          downloadedBytes: 0,
          selected: false,
          status: "queued",
          contentType: "application/octet-stream",
        },
      ],
    });
    mocks.getTorrentRuntimeSnapshot.mockRejectedValue(new Error("runtime session is not present"));
    seedTasks([task]);
    renderDetails(task.id);

    expect(screen.getByText("docs/readme.txt")).toBeInTheDocument();
    expect(screen.getAllByText("errors.btFileSelectionRequired")).toHaveLength(2);
    expect(screen.getByRole("button", { name: "newDownload.chooseFile" })).toBeInTheDocument();
    expect(screen.getByText("taskDetails.btNoRuntime")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("checkbox", { name: /docs\/readme\.txt/ }));
    fireEvent.click(screen.getByRole("button", { name: "taskDetails.btSaveFiles" }));

    await waitFor(() =>
      expect(mocks.updateTorrentFileSelection).toHaveBeenCalledWith({
        taskId: task.id,
        selectedFilePaths: ["docs/readme.txt"],
      }),
    );
  });

  it("loads HLS segments instead of placeholder task_segments", async () => {
    const user = userEvent.setup();
    const task = makeTask("task-hls", "live.m3u8", {
      protocol: "hls",
      status: "downloading",
      url: "https://cdn.example.com/live.m3u8",
    });
    mocks.listHlsSegmentsPage.mockResolvedValue({
      items: [
        {
          id: "hs-1",
          mediaSequence: "10",
          discontinuitySequence: "0",
          uri: "https://cdn.example.com/seg10.ts",
          durationMs: "4000",
          status: "completed",
          retryCount: 0,
          lastError: null,
          downloadedBytes: "1000",
        },
      ],
      nextCursor: null,
    });
    seedTasks([task]);
    renderDetails(task.id);

    expect(screen.getByRole("button", { name: "actions.finishRecording" })).toBeInTheDocument();
    await user.click(screen.getByRole("tab", { name: "taskDetails.diagnostics" }));
    await waitFor(() => expect(mocks.listHlsSegmentsPage).toHaveBeenCalled());
    expect(mocks.listSegmentsPage).not.toHaveBeenCalled();
    expect(screen.getByText("#10")).toBeInTheDocument();
  });

  it("loads DASH segments instead of placeholder task_segments", async () => {
    const user = userEvent.setup();
    const task = makeTask("task-dash", "movie.mpd", {
      protocol: "dash",
      status: "downloading",
      url: "https://cdn.example.com/movie.mpd",
    });
    mocks.listDashSegmentsPage.mockResolvedValue({
      items: [
        {
          id: "ds-1",
          trackKind: "video",
          segmentIndex: "3",
          uri: "https://cdn.example.com/v3.m4s",
          status: "failed",
          retryCount: 1,
          lastError: "HTTP 404",
          downloadedBytes: "0",
        },
      ],
      nextCursor: null,
    });
    seedTasks([task]);
    renderDetails(task.id);

    await user.click(screen.getByRole("tab", { name: "taskDetails.diagnostics" }));
    await waitFor(() => expect(mocks.listDashSegmentsPage).toHaveBeenCalled());
    expect(mocks.listSegmentsPage).not.toHaveBeenCalled();
    expect(mocks.listHlsSegmentsPage).not.toHaveBeenCalled();
    expect(screen.getByText("video #3")).toBeInTheDocument();
    expect(screen.getByText("HTTP 404")).toBeInTheDocument();
  });

  it("shows Metalink file progress on Overview", async () => {
    const task = makeTask("task-metalink", "pack.meta4", {
      protocol: "metalink",
      status: "downloading",
      url: "https://cdn.example.com/pack.meta4",
      files: [
        {
          id: "file-1",
          taskId: "task-metalink",
          relativePath: "docs/readme.txt",
          fileName: "readme.txt",
          saveDir: "D:\\Downloads",
          tempPath: null,
          finalPath: null,
          totalSize: 200,
          downloadedBytes: 50,
          selected: true,
          status: "downloading",
          contentType: null,
        },
      ],
    });
    mocks.listMetalinkMirrors.mockResolvedValue([]);
    seedTasks([task]);
    renderDetails(task.id);

    await waitFor(() => expect(screen.getByText("docs/readme.txt")).toBeInTheDocument());
    expect(screen.getByText("taskDetails.metalinkFilesHeader")).toBeInTheDocument();
  });

  it("opens a failed task on Overview with its recovery action available", async () => {
    const task = makeTask("task-failed", "failed.zip", {
      status: "failed",
      errorMessage: "network_error: Connection lost",
      recoveryActions: ["retry"],
    });
    seedTasks([task]);
    renderDetails(task.id);

    expect(screen.getByRole("tab", { name: "taskDetails.overview" })).toHaveAttribute("data-state", "active");
    expect(screen.getByRole("button", { name: "recovery.retry" })).toBeInTheDocument();
  });

  it("leads the overview with the diagnosis and the server capabilities", async () => {
    const task = makeTask("task-limited", "limited.iso", {
      status: "downloading",
      healthSummary: "taskDiagnostics.serverLimitDetected",
      supportsParallel: true,
      supportsResume: false,
      speedBps: 1024,
    });
    seedTasks([task]);
    renderDetails(task.id);

    expect(screen.getByText("taskDetails.speed")).toBeInTheDocument();
    const diagnosis = screen.getByText("taskDiagnostics.serverLimitDetected");
    const capabilities = screen.getByRole("list", { name: "taskDetails.capabilitiesAria" });
    // The verdict sits above the progress strip, the capabilities below it.
    const strip = screen.getByRole("progressbar");
    expect(diagnosis.compareDocumentPosition(strip) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(strip.compareDocumentPosition(capabilities) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(within(capabilities).getByText("taskDetails.capability.rangeSupported")).toBeInTheDocument();
    expect(within(capabilities).getByText("taskDetails.capability.notResumable")).toBeInTheDocument();
  });

  it("drops speed, ETA and capabilities once the download is finished", async () => {
    const task = makeTask("task-done", "done.iso", { status: "completed", downloadedBytes: 100, totalSize: 100 });
    seedTasks([task]);
    renderDetails(task.id);

    expect(screen.queryByText("taskDetails.speed")).not.toBeInTheDocument();
    expect(screen.queryByText("taskDetails.eta")).not.toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "taskDetails.capabilitiesAria" })).not.toBeInTheDocument();
  });

  it("shows FTP/SFTP overview panel and loads segment summary", async () => {
    const task = makeTask("task-ftp", "file.bin", {
      protocol: "ftp",
      status: "paused",
      url: "ftp://example.com/file.bin",
      connectionCount: 2,
      supportsResume: true,
      supportsParallel: true,
    });
    mocks.getSegmentSummary.mockResolvedValue({
      total: 4,
      active: 1,
      completed: 2,
      failed: 1,
      downloadedBytes: "100",
      speedBps: "0",
    });
    seedTasks([task]);
    renderDetails(task.id);

    await waitFor(() => expect(mocks.getSegmentSummary).toHaveBeenCalledWith(task.id));
    expect(screen.getByText("taskDetails.ftpSftpRuntime")).toBeInTheDocument();
    expect(screen.getByText("taskDetails.ftpSegmentSummary")).toBeInTheDocument();
  });

  it("translates recorded segment and request errors and keeps the raw envelope as technical detail", async () => {
    const user = userEvent.setup();
    const envelope = JSON.stringify({
      code: "resume_unavailable",
      message: "taskDiagnostics.resumeUnavailable",
      recoverable: true,
      actions: ["restart"],
    });
    const task = makeTask("task-recorded-errors", "driver.exe", { status: "failed" });
    mocks.listSegmentsPage.mockResolvedValue({
      items: [
        {
          id: "seg-err",
          taskId: task.id,
          fileId: null,
          unitKind: "range",
          rangeStart: 0,
          rangeEnd: 999,
          downloadedUntil: 100,
          speedBps: 0,
          status: "failed",
          retryCount: 2,
          lastError: envelope,
        },
      ],
      nextCursor: null,
    });
    mocks.listTaskRequestsPage.mockResolvedValue({
      items: [
        {
          id: "req-err",
          taskId: task.id,
          method: "GET",
          url: "https://example.com/driver.exe",
          statusCode: null,
          rangeHeader: null,
          ifRangeHeader: null,
          contentLength: null,
          durationMs: "40",
          retryCount: 0,
          etag: null,
          errorMessage: envelope,
          createdAt: task.createdAt,
          lastModified: null,
        },
      ],
      nextCursor: null,
    });
    seedTasks([task]);
    renderDetails(task.id);

    await user.click(screen.getByRole("tab", { name: "taskDetails.diagnostics" }));
    await waitFor(() => expect(screen.getAllByText("taskDiagnostics.resumeUnavailable")).toHaveLength(2));
    for (const message of screen.getAllByText("taskDiagnostics.resumeUnavailable")) {
      expect(message.tagName).toBe("P");
    }
    // The raw envelope only lives inside a collapsed disclosure.
    const raw = screen.getAllByText(envelope);
    expect(raw).toHaveLength(2);
    for (const node of raw) expect(node.closest("details")).not.toBeNull();
    // Past failures are not announced as live alerts when the tab opens.
    expect(screen.queryAllByRole("alert")).toHaveLength(0);
  });

  it("hides If-Range for non-HTTP request methods", async () => {
    const user = userEvent.setup();
    const task = makeTask("task-ftp-req", "file.bin", { protocol: "ftp", status: "paused" });
    mocks.listTaskRequestsPage.mockResolvedValue({
      items: [
        {
          id: "req-1",
          taskId: task.id,
          method: "FTP RETR",
          url: "ftp://example.com/file.bin",
          statusCode: 226,
          rangeHeader: "REST 0-99",
          ifRangeHeader: "should-hide",
          contentLength: "100",
          durationMs: "12",
          retryCount: 0,
          etag: "etag-should-hide",
          errorMessage: null,
          createdAt: task.createdAt,
          lastModified: null,
        },
      ],
      nextCursor: null,
    });
    seedTasks([task]);
    renderDetails(task.id);
    await user.click(screen.getByRole("tab", { name: "taskDetails.diagnostics" }));
    await waitFor(() => expect(screen.getByText("FTP RETR")).toBeInTheDocument());
    expect(screen.queryByText("taskDetails.requestIfRange")).not.toBeInTheDocument();
    expect(screen.queryByText(/ETag/)).not.toBeInTheDocument();
  });

  it("loads segments and requests together, and stops polling them when Diagnostics closes", async () => {
    const user = userEvent.setup();
    const task = makeTask("task-req-tab", "requests.zip", { status: "downloading", protocol: "ftp" });
    seedTasks([task]);
    renderDetails(task.id);

    await user.click(screen.getByRole("tab", { name: "taskDetails.diagnostics" }));
    await waitFor(() => expect(mocks.listSegmentsPage).toHaveBeenCalled());
    await waitFor(() => expect(mocks.listTaskRequestsPage).toHaveBeenCalledTimes(1));

    await user.click(screen.getByRole("tab", { name: "taskDetails.logs" }));
    const segmentCalls = mocks.listSegmentsPage.mock.calls.length;
    const requestCalls = mocks.listTaskRequestsPage.mock.calls.length;
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(mocks.listSegmentsPage).toHaveBeenCalledTimes(segmentCalls);
    expect(mocks.listTaskRequestsPage).toHaveBeenCalledTimes(requestCalls);
  });

  it("skips overlapping segments polls while a request is in flight", async () => {
    const user = userEvent.setup();
    let release!: (value: { items: never[]; nextCursor: null }) => void;
    const gate = new Promise<{ items: never[]; nextCursor: null }>((resolve) => {
      release = resolve;
    });
    mocks.listSegmentsPage.mockImplementation(() => gate);

    const task = makeTask("task-inflight", "inflight.zip", { status: "downloading" });
    seedTasks([task]);
    renderDetails(task.id);

    await user.click(screen.getByRole("tab", { name: "taskDetails.diagnostics" }));
    await waitFor(() => expect(mocks.listSegmentsPage).toHaveBeenCalledTimes(1));

    // Interval ticks cannot start a second request while the first is pending.
    await new Promise((resolve) => setTimeout(resolve, 2_100));
    expect(mocks.listSegmentsPage).toHaveBeenCalledTimes(1);

    release({ items: [], nextCursor: null });
    await waitFor(() => expect(mocks.listSegmentsPage).toHaveBeenCalledTimes(1));
  });

  it("resets the selected tab when switching to another task", async () => {
    const user = userEvent.setup();
    const first = makeTask("task-first", "first.zip");
    const second = makeTask("task-second", "second.zip");
    seedTasks([first, second]);
    const view = renderDetails(first.id);

    await user.click(screen.getByRole("tab", { name: "taskDetails.logs" }));
    await waitFor(() =>
      expect(screen.getByRole("tab", { name: "taskDetails.logs" })).toHaveAttribute("data-state", "active"),
    );

    view.rerender(
      <TooltipProvider>
        <TaskDetails taskId={second.id} open onClose={view.onClose} onResolveAttention={vi.fn()} />
      </TooltipProvider>,
    );

    await waitFor(() => expect(screen.getByRole("heading", { name: "second.zip" })).toBeInTheDocument());
    await waitFor(() =>
      expect(screen.getByRole("tab", { name: "taskDetails.overview" })).toHaveAttribute("data-state", "active"),
    );
  });

  it("finishes an idle HLS recording from its waiting state", async () => {
    const task = makeTask("idle-hls", "recording.mp4", { protocol: "hls", status: "waiting_network" });
    seedTasks([task]);
    mocks.finishLiveRecording.mockResolvedValue(task);
    renderDetails(task.id);
    await userEvent.setup().click(screen.getByRole("button", { name: "actions.finishRecording" }));
    expect(mocks.finishLiveRecording).toHaveBeenCalledWith(task.id);
  });

  it("keeps an unlimited completed seed stoppable and explains the waiting completion action", async () => {
    const task = makeTask("completed-seed", "seed.bin", { protocol: "bt", status: "completed" });
    seedTasks([task]);
    mocks.getTorrentRuntimeSnapshot.mockResolvedValue({
      taskId: task.id,
      metadataStatus: "seeding",
      completedPieces: "1",
      verifiedPieces: "1",
      pieceCount: "1",
      pieceBitfieldBase64: null,
      peerCount: "0",
      seedCount: null,
      dhtStatus: null,
      trackers: [],
      uploadBytes: "4096",
      uploadSpeedBps: "0",
      ratio: 1,
      seedingEnabled: true,
      seedingState: "seeding",
      seedRatioLimit: null,
      seedTimeLimitSeconds: null,
      seedingStartedAt: null,
      seedElapsedSeconds: "10",
      seedStopReason: null,
      waitingCompletionAction: true,
      lastErrorCode: null,
      lastErrorMessage: null,
      updatedAt: task.updatedAt,
    });
    mocks.updateTorrentSeeding.mockResolvedValue(task);
    renderDetails(task.id);
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("b6.bt_waiting_action"));
    await userEvent.setup().click(screen.getByRole("button", { name: "b6.bt_stop" }));
    expect(mocks.updateTorrentSeeding).toHaveBeenCalledWith(
      expect.objectContaining({ taskId: task.id, enabled: false, updateLimits: false }),
    );
  });

  it("uses a focus-managed drawer and closes it on compact layouts", async () => {
    const user = userEvent.setup();
    layout.compact = true;
    const task = makeTask("task-drawer", "drawer.zip");
    seedTasks([task]);
    const { onClose } = renderDetails(task.id);

    const drawer = screen.getByRole("dialog", { name: "drawer.zip" });
    expect(drawer).toBeInTheDocument();
    expect(drawer.className).toContain("top-[var(--titlebar-height)]");
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();

    const close = screen.getByRole("button", { name: "taskDetails.close" });
    await waitFor(() => expect(close).toHaveFocus());
    await user.click(close);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows a close button in the wide detail sidebar", async () => {
    const user = userEvent.setup();
    layout.compact = false;
    const task = makeTask("task-wide-close", "wide.zip");
    seedTasks([task]);
    const { onClose } = renderDetails(task.id);

    expect(screen.getByRole("complementary")).toBeInTheDocument();
    const close = screen.getByRole("button", { name: "taskDetails.close" });
    await user.click(close);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("toggles torrent seeding without clearing ratio/time limits", async () => {
    const user = userEvent.setup();
    const task = {
      ...makeTask("task-bt-seed", "seed.torrent"),
      protocol: "bt" as const,
      url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
    };
    seedTasks([task]);
    mocks.getTorrentRuntimeSnapshot.mockResolvedValue({
      taskId: task.id,
      metadataStatus: "ready",
      completedPieces: "1",
      verifiedPieces: "1",
      pieceCount: "2",
      pieceBitfieldBase64: null,
      peerCount: "3",
      seedCount: null,
      dhtStatus: null,
      trackers: [
        {
          url: "udp://tracker.example:6969/announce",
          status: "configured",
          source: "configured",
          updatedAt: task.updatedAt,
          lastError: null,
        },
      ],
      uploadBytes: "0",
      uploadSpeedBps: "0",
      ratio: 0,
      seedingEnabled: false,
      seedingState: "disabled",
      seedRatioLimit: 1.5,
      seedTimeLimitSeconds: "3600",
      lastErrorCode: null,
      lastErrorMessage: null,
      updatedAt: task.updatedAt,
    });
    mocks.updateTorrentSeeding.mockResolvedValue(task);

    renderDetails(task.id);

    await waitFor(() => expect(screen.getByText("taskDetails.btTrackersConfiguredOnly")).toBeInTheDocument());
    expect(screen.getByText("taskDetails.btPeersOnly")).toBeInTheDocument();

    const seedingSwitch = screen.getByRole("switch", { name: "taskDetails.btSeeding" });
    await user.click(seedingSwitch);

    await waitFor(() => expect(mocks.updateTorrentSeeding).toHaveBeenCalled());
    expect(mocks.updateTorrentSeeding).toHaveBeenCalledWith(
      expect.objectContaining({
        taskId: task.id,
        enabled: true,
        updateLimits: false,
      }),
    );
  });

  it("draws the overview progress as a chunk map when the task has byte ranges", async () => {
    const user = userEvent.setup();
    const task = makeTask("task-chunks", "chunks.iso", {
      status: "downloading",
      totalSize: 1000,
      downloadedBytes: 600,
    });
    mocks.listSegmentsPage.mockResolvedValue({
      items: [
        {
          id: "s1",
          taskId: task.id,
          fileId: null,
          unitKind: "range",
          rangeStart: 0,
          rangeEnd: 499,
          downloadedUntil: 500,
          speedBps: 0,
          status: "completed",
          retryCount: 0,
          lastError: null,
        },
        {
          id: "s2",
          taskId: task.id,
          fileId: null,
          unitKind: "range",
          rangeStart: 500,
          rangeEnd: 999,
          downloadedUntil: 600,
          speedBps: 1024,
          status: "downloading",
          retryCount: 1,
          lastError: null,
        },
      ],
      nextCursor: null,
    });
    seedTasks([task]);
    renderDetails(task.id);

    const map = await screen.findByRole("progressbar", { name: "taskDetails.chunkMapAria" });
    expect(map).toHaveAttribute("aria-valuenow", "60");
    expect(map.children).toHaveLength(2);

    await user.click(screen.getByRole("button", { name: "taskDetails.chunkMapViewRanges" }));
    expect(screen.getByRole("tab", { name: "taskDetails.diagnostics" })).toHaveAttribute("data-state", "active");
  });

  it("keeps the plain progress bar when there is only one range", async () => {
    const task = makeTask("task-single", "single.zip", { status: "downloading" });
    seedTasks([task]);
    renderDetails(task.id);

    await waitFor(() => expect(mocks.listSegmentsPage).toHaveBeenCalled());
    expect(screen.queryByRole("progressbar", { name: "taskDetails.chunkMapAria" })).not.toBeInTheDocument();
  });

  it("closes the docked panel on Escape pressed inside it", () => {
    const task = makeTask("task-esc", "esc.zip");
    seedTasks([task]);
    const { onClose } = renderDetails(task.id);

    fireEvent.keyDown(screen.getByRole("heading", { name: "esc.zip" }), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(screen.getByRole("heading", { name: "esc.zip" }), { key: "Enter" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("offers the row's transfer actions in the panel header", async () => {
    const user = userEvent.setup();
    const actions = { onToggleTransfer: vi.fn(), onRetry: vi.fn(), onOpenFile: vi.fn(), onOpenFolder: vi.fn() };
    const paused = makeTask("task-actions", "actions.zip", { status: "paused" });
    seedTasks([paused]);
    const view = render(
      <TooltipProvider>
        <TaskDetails taskId={paused.id} open onClose={vi.fn()} onResolveAttention={vi.fn()} actions={actions} />
      </TooltipProvider>,
    );

    const group = screen.getByRole("group", { name: "taskDetails.actionsAria" });
    await user.click(within(group).getByRole("button", { name: "actions.resume" }));
    expect(actions.onToggleTransfer).toHaveBeenCalledWith(paused);
    await user.click(within(group).getByRole("button", { name: "actions.openFolder" }));
    expect(actions.onOpenFolder).toHaveBeenCalledWith(paused);
    expect(within(group).queryByRole("button", { name: "actions.openFile" })).not.toBeInTheDocument();

    // A failed task with a recovery playbook gets its fixes in the overview,
    // not a Resume that would contradict Restart.
    const failed = makeTask("task-actions", "actions.zip", {
      status: "failed",
      errorMessage: "Remote file changed",
      recoveryActions: ["restart", "open_folder"],
    });
    seedTasks([failed]);
    view.rerender(
      <TooltipProvider>
        <TaskDetails taskId={failed.id} open onClose={vi.fn()} onResolveAttention={vi.fn()} actions={actions} />
      </TooltipProvider>,
    );
    const failedGroup = screen.getByRole("group", { name: "taskDetails.actionsAria" });
    expect(within(failedGroup).queryByRole("button", { name: "actions.resume" })).not.toBeInTheDocument();
    expect(within(failedGroup).queryByRole("button", { name: "actions.retry" })).not.toBeInTheDocument();
  });
});
