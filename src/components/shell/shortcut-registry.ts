import type { TranslationKey } from "@/i18n";
import type { Platform } from "@/lib/platform";
import { NAV_SHORTCUT_DIGITS, NAV_SHORTCUT_LABEL_KEYS } from "./nav-shortcuts";

type Definition = {
  id: string;
  group: "general" | "task" | "bulk" | "navigation";
  label: TranslationKey;
  chords: readonly string[];
  /** Replaces `chords` on macOS, where the system owns a chord or the key differs. */
  macChords?: readonly string[];
};
export const SHORTCUTS = [
  { id: "commandPalette", group: "general", label: "shortcuts.commandPalette", chords: ["mod+k"] },
  { id: "newDownload", group: "general", label: "shortcuts.newDownload", chords: ["mod+n"] },
  { id: "paste", group: "general", label: "contextmenu.list.pasteAndCreate", chords: ["mod+v"] },
  { id: "search", group: "general", label: "shortcuts.search", chords: ["mod+f"] },
  { id: "settings", group: "general", label: "shortcuts.settings", chords: ["mod+,"] },
  { id: "showShortcuts", group: "general", label: "shortcuts.showShortcuts", chords: ["mod+/", "?"] },
  {
    id: "moveFocus",
    group: "task",
    label: "shortcuts.moveFocus",
    chords: ["arrowup", "arrowdown", "mod+arrowup", "mod+arrowdown", "home", "end", "space"],
  },
  { id: "openDetails", group: "task", label: "shortcuts.openDetails", chords: ["enter"] },
  { id: "toggleDetails", group: "task", label: "shortcuts.toggleDetails", chords: ["mod+d"] },
  { id: "toggleTransfer", group: "task", label: "shortcuts.toggleTransfer", chords: ["mod+p"] },
  { id: "recoverTask", group: "task", label: "shortcuts.recoverTask", chords: ["mod+r"] },
  { id: "openFolder", group: "task", label: "shortcuts.openFolder", chords: ["mod+o"] },
  { id: "openFile", group: "task", label: "shortcuts.openFile", chords: ["mod+enter"] },
  // A Mac laptop's delete key reports Backspace; forward delete needs fn.
  {
    id: "deleteTask",
    group: "task",
    label: "shortcuts.deleteTask",
    chords: ["delete"],
    macChords: ["backspace", "delete"],
  },
  {
    id: "deleteFiles",
    group: "task",
    label: "deleteDialog.deleteFilesToo",
    chords: ["shift+delete"],
    macChords: ["shift+backspace", "shift+delete"],
  },
  { id: "undoRemoval", group: "task", label: "shortcuts.undoRemoval", chords: ["mod+z"] },
  { id: "reorderQueue", group: "task", label: "shortcuts.reorderQueue", chords: ["alt+arrowup", "alt+arrowdown"] },
  {
    id: "extendSelection",
    group: "bulk",
    label: "shortcuts.extendSelection",
    chords: ["shift+arrowup", "shift+arrowdown"],
  },
  // ⌘Space is Spotlight and ⌃Space switches input source on macOS by default.
  {
    id: "toggleSelection",
    group: "bulk",
    label: "shortcuts.toggleSelection",
    chords: ["mod+space"],
    macChords: ["shift+space"],
  },
  { id: "selectAll", group: "bulk", label: "shortcuts.selectAll", chords: ["mod+a"] },
  { id: "clearSelection", group: "bulk", label: "shortcuts.clearSelection", chords: ["mod+shift+a"] },
  { id: "pauseAll", group: "bulk", label: "taskList.pauseAll", chords: ["mod+shift+p"] },
  { id: "resumeAll", group: "bulk", label: "taskList.resumeAll", chords: ["mod+shift+r"] },
  ...NAV_SHORTCUT_DIGITS.map((digit) => ({
    id: `nav${digit}`,
    group: "navigation" as const,
    label: NAV_SHORTCUT_LABEL_KEYS[digit],
    chords: [`mod+${digit}`],
  })),
] satisfies Definition[];

type KeyEvent = Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey" | "defaultPrevented"> & {
  isComposing?: boolean;
  nativeEvent?: { isComposing?: boolean };
};
export function matchesChord(event: KeyEvent, chord: string, platform: Platform): boolean {
  if (event.isComposing || event.nativeEvent?.isComposing || event.defaultPrevented) return false;
  const parts = chord.split("+");
  const key = parts[parts.length - 1] === "space" ? " " : parts[parts.length - 1];
  // '?' is produced with Shift on common keyboard layouts.
  return (
    event.key.toLowerCase() === key &&
    event.altKey === parts.includes("alt") &&
    (key === "?" || event.shiftKey === parts.includes("shift")) &&
    event.ctrlKey === (parts.includes("mod") && platform !== "macos") &&
    event.metaKey === (parts.includes("mod") && platform === "macos")
  );
}

/** The chords that apply to one action on this platform. */
export function chordsFor(entry: Definition, platform: Platform): readonly string[] {
  return platform === "macos" && entry.macChords ? entry.macChords : entry.chords;
}

export function matchesAction(event: KeyEvent, action: string, platform: Platform): boolean {
  const entry = SHORTCUTS.find((candidate) => candidate.id === action);
  return entry ? chordsFor(entry, platform).some((chord) => matchesChord(event, chord, platform)) : false;
}

const KEY_LABELS: Record<string, string> = {
  arrowup: "↑",
  arrowdown: "↓",
  enter: "↵",
  space: "Space",
  delete: "Del",
  backspace: "Backspace",
  shift: "Shift",
  alt: "Alt",
};

// macOS writes shortcuts as glyphs with no separator, modifiers in ⌥⇧⌘ order.
const MAC_KEY_LABELS: Record<string, string> = {
  ...KEY_LABELS,
  delete: "⌦",
  backspace: "⌫",
  shift: "⇧",
  alt: "⌥",
  mod: "⌘",
};
const MAC_MODIFIER_ORDER = ["alt", "shift", "mod"];

function chordLabel(chord: string, platform: Platform): string {
  const parts = chord.split("+");
  if (platform === "macos") {
    const key = parts[parts.length - 1] ?? "";
    const modifiers = MAC_MODIFIER_ORDER.filter((modifier) => parts.slice(0, -1).includes(modifier));
    return [...modifiers, key].map((part) => MAC_KEY_LABELS[part] ?? part.toUpperCase()).join("");
  }
  return parts.map((part) => (part === "mod" ? "Ctrl" : (KEY_LABELS[part] ?? part.toUpperCase()))).join("+");
}

export function shortcutLabels(action: string, platform: Platform): string[] {
  const entry = SHORTCUTS.find((candidate) => candidate.id === action);
  return entry ? chordsFor(entry, platform).map((chord) => chordLabel(chord, platform)) : [];
}
