import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TrayMenu } from "./TrayMenu";

const mocks = vi.hoisted(() => ({
  getTaskStats: vi.fn(),
  getSettings: vi.fn(),
  bulkTaskActionGlobal: vi.fn(),
  runTrayMenuAction: vi.fn(),
  applyGlobalSpeedLimit: vi.fn(),
  hide: vi.fn(),
}));

vi.mock("react-i18next", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react-i18next")>();
  return {
    ...actual,
    useTranslation: () => ({
      t: (key: string, options?: { count?: number }) => (options?.count != null ? `${key}:${options.count}` : key),
    }),
  };
});

vi.mock("@/lib/tauri", () => ({
  getTaskStats: mocks.getTaskStats,
  getSettings: mocks.getSettings,
  bulkTaskActionGlobal: mocks.bulkTaskActionGlobal,
  runTrayMenuAction: mocks.runTrayMenuAction,
}));

vi.mock("@/lib/settings", () => ({
  applyGlobalSpeedLimit: mocks.applyGlobalSpeedLimit,
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ hide: mocks.hide }),
}));

function snapshot(overrides: Record<string, string> = {}) {
  return {
    all: "4",
    active: "0",
    queued: "0",
    attention: "0",
    paused: "0",
    waitingNetwork: "0",
    completed: "0",
    failed: "0",
    totalSpeed: "0",
    totalDownloaded: "0",
    totalBytes: "0",
    featuredTaskId: null,
    ...overrides,
  };
}

describe("TrayMenu", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.getSettings.mockResolvedValue({ globalSpeedLimitBps: null });
    mocks.bulkTaskActionGlobal.mockResolvedValue({ succeeded: 1, skipped: 0, failed: 0 });
    mocks.applyGlobalSpeedLimit.mockResolvedValue({ globalSpeedLimitBps: String(5 * 1024 * 1024) });
  });

  it("leads the header with tasks that need the user, failed and waiting together", async () => {
    mocks.getTaskStats.mockResolvedValue(snapshot({ failed: "1", attention: "2", queued: "1" }));
    render(<TrayMenu />);

    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("floatingStatus.needsYou:3"));
    expect(screen.getByRole("status")).toHaveTextContent("statusBar.queuedOnly:1");
  });

  it("only enables the bulk transfer actions that have something to act on", async () => {
    mocks.getTaskStats.mockResolvedValue(snapshot({ paused: "2" }));
    render(<TrayMenu />);

    await waitFor(() => expect(screen.getByRole("menuitem", { name: "taskList.resumeAll" })).toBeEnabled());
    expect(screen.getByRole("menuitem", { name: "taskList.pauseAll" })).toBeDisabled();

    await userEvent.setup().click(screen.getByRole("menuitem", { name: "taskList.resumeAll" }));
    expect(mocks.bulkTaskActionGlobal).toHaveBeenCalledWith("resume");
    await waitFor(() => expect(mocks.hide).toHaveBeenCalled());
  });

  it("marks the current global limit and applies a preset", async () => {
    mocks.getTaskStats.mockResolvedValue(snapshot());
    render(<TrayMenu />);

    const off = await screen.findByRole("menuitemradio", { name: "trayMenu.speedOff" });
    await waitFor(() => expect(off).toBeEnabled());
    expect(off).toHaveAttribute("aria-checked", "true");

    const presets = screen.getAllByRole("menuitemradio");
    await userEvent.setup().click(presets[2]);
    expect(mocks.applyGlobalSpeedLimit).toHaveBeenCalledWith(5 * 1024 * 1024);
  });

  it("keeps the menu open and says so when an action fails", async () => {
    mocks.getTaskStats.mockResolvedValue(snapshot({ active: "1" }));
    mocks.bulkTaskActionGlobal.mockRejectedValue(new Error("boom"));
    render(<TrayMenu />);

    const pause = screen.getByRole("menuitem", { name: "taskList.pauseAll" });
    await waitFor(() => expect(pause).toBeEnabled());
    await userEvent.setup().click(pause);

    expect(await screen.findByRole("alert")).toHaveTextContent("toast.actionFailed");
    expect(mocks.hide).not.toHaveBeenCalled();
  });
});
