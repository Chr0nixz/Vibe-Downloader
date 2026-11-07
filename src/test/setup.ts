import "@testing-library/jest-dom";

// Node 25+ defines its own `localStorage` and `sessionStorage` globals, which
// read as `undefined` unless Node runs with `--localstorage-file`. Vitest's
// jsdom environment only replaces pre-existing globals from a fixed allowlist
// that does not include storage, so on those Node versions tests saw Node's
// empty getters instead of jsdom's Storage. Point both back at the jsdom
// window, with the same get/override semantics Vitest uses for other globals.
// The getter is never read first: touching Node's version prints a warning.
const jsdomWindow = (globalThis as { jsdom?: { window: Window } }).jsdom?.window;
if (jsdomWindow) {
  for (const key of ["localStorage", "sessionStorage"] as const) {
    let override: Storage | undefined;
    Object.defineProperty(globalThis, key, {
      configurable: true,
      get: () => override ?? jsdomWindow[key],
      set: (value: Storage) => {
        override = value;
      },
    });
  }
}
