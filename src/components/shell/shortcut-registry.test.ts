import { describe, expect, it } from "vitest";
import { chordsFor, matchesAction, SHORTCUTS, shortcutLabels } from "./shortcut-registry";

describe("shortcut registry", () => {
  it("every declared chord matches on Windows and macOS and IDs stay unique", () => {
    expect(new Set(SHORTCUTS.map((entry) => entry.id)).size).toBe(SHORTCUTS.length);
    for (const platform of ["windows", "macos"] as const) {
      for (const action of SHORTCUTS)
        for (const chord of chordsFor(action, platform)) {
          const parts = chord.split("+");
          const key = parts[parts.length - 1] === "space" ? " " : (parts[parts.length - 1] ?? "");
          const event = new KeyboardEvent("keydown", {
            key,
            ctrlKey: platform === "windows" && parts.includes("mod"),
            metaKey: platform === "macos" && parts.includes("mod"),
            shiftKey: parts.includes("shift") || key === "?",
            altKey: parts.includes("alt"),
          });
          expect(matchesAction(event, action.id, platform), `${platform} ${chord}`).toBe(true);
        }
    }
  });
  it("rejects extra modifiers, composition and already-consumed events", () => {
    expect(
      matchesAction(
        new KeyboardEvent("keydown", { key: "p", ctrlKey: true, altKey: true }),
        "toggleTransfer",
        "windows",
      ),
    ).toBe(false);
    expect(matchesAction(new KeyboardEvent("keydown", { key: "Delete", ctrlKey: true }), "deleteTask", "windows")).toBe(
      false,
    );
    expect(
      matchesAction(new KeyboardEvent("keydown", { key: "v", ctrlKey: true, isComposing: true }), "paste", "windows"),
    ).toBe(false);
    const event = new KeyboardEvent("keydown", { key: "a", ctrlKey: true, cancelable: true });
    event.preventDefault();
    expect(matchesAction(event, "selectAll", "windows")).toBe(false);
    expect(shortcutLabels("openFile", "macos")).toEqual(["⌘↵"]);
  });
  it("gives selection toggling a chord macOS does not reserve", () => {
    const shiftSpace = new KeyboardEvent("keydown", { key: " ", shiftKey: true });
    const metaSpace = new KeyboardEvent("keydown", { key: " ", metaKey: true });
    const ctrlSpace = new KeyboardEvent("keydown", { key: " ", ctrlKey: true });
    expect(matchesAction(shiftSpace, "toggleSelection", "macos")).toBe(true);
    expect(matchesAction(metaSpace, "toggleSelection", "macos")).toBe(false);
    expect(matchesAction(ctrlSpace, "toggleSelection", "windows")).toBe(true);
    expect(matchesAction(shiftSpace, "toggleSelection", "windows")).toBe(false);
  });
  it("lets a Mac laptop's delete key delete, without changing other platforms", () => {
    const backspace = new KeyboardEvent("keydown", { key: "Backspace" });
    const shiftBackspace = new KeyboardEvent("keydown", { key: "Backspace", shiftKey: true });
    const forwardDelete = new KeyboardEvent("keydown", { key: "Delete" });
    expect(matchesAction(backspace, "deleteTask", "macos")).toBe(true);
    expect(matchesAction(forwardDelete, "deleteTask", "macos")).toBe(true);
    expect(matchesAction(shiftBackspace, "deleteFiles", "macos")).toBe(true);
    expect(matchesAction(shiftBackspace, "deleteTask", "macos")).toBe(false);
    expect(matchesAction(backspace, "deleteTask", "windows")).toBe(false);
    expect(matchesAction(forwardDelete, "deleteTask", "windows")).toBe(true);
  });
  it("writes macOS shortcuts as glyphs in the platform's modifier order", () => {
    expect(shortcutLabels("deleteTask", "macos")).toEqual(["⌫", "⌦"]);
    expect(shortcutLabels("deleteFiles", "macos")).toEqual(["⇧⌫", "⇧⌦"]);
    expect(shortcutLabels("clearSelection", "macos")).toEqual(["⇧⌘A"]);
    expect(shortcutLabels("toggleSelection", "macos")).toEqual(["⇧Space"]);
    expect(shortcutLabels("reorderQueue", "macos")).toEqual(["⌥↑", "⌥↓"]);
    expect(shortcutLabels("clearSelection", "windows")).toEqual(["Ctrl+Shift+A"]);
    expect(shortcutLabels("deleteFiles", "windows")).toEqual(["Shift+Del"]);
  });
  it("binds undo to the platform's undo chord", () => {
    expect(matchesAction(new KeyboardEvent("keydown", { key: "z", metaKey: true }), "undoRemoval", "macos")).toBe(true);
    expect(matchesAction(new KeyboardEvent("keydown", { key: "z", ctrlKey: true }), "undoRemoval", "windows")).toBe(
      true,
    );
    expect(
      matchesAction(new KeyboardEvent("keydown", { key: "z", metaKey: true, shiftKey: true }), "undoRemoval", "macos"),
    ).toBe(false);
  });
});
