import { isTauriRuntime } from "@/lib/runtime";

export async function startWindowDrag(): Promise<void> {
  if (!isTauriRuntime()) return;
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  await getCurrentWindow().startDragging();
}

export async function minimizeWindow(): Promise<void> {
  if (!isTauriRuntime()) return;
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  await getCurrentWindow().minimize();
}

export async function toggleMaximizeWindow(): Promise<void> {
  if (!isTauriRuntime()) return;
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  await getCurrentWindow().toggleMaximize();
}

export async function closeWindow(): Promise<void> {
  if (!isTauriRuntime()) return;
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  await getCurrentWindow().close();
}

/**
 * Report the current window's fullscreen state now and on every resize
 * (entering or leaving fullscreen resizes the window). Resolves to an
 * unsubscribe function; outside Tauri it reports `false` once.
 */
export async function subscribeWindowFullscreen(onChange: (fullscreen: boolean) => void): Promise<() => void> {
  if (!isTauriRuntime()) {
    onChange(false);
    return () => {};
  }
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  const win = getCurrentWindow();
  const report = async () => {
    try {
      onChange(await win.isFullscreen());
    } catch {
      // A failed query keeps the last known state.
    }
  };
  await report();
  return win.onResized(() => {
    void report();
  });
}
