import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { UpdateProgressBar } from "./UpdateProgressBar";

vi.mock("react-i18next", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react-i18next")>();
  return {
    ...actual,
    useTranslation: () => ({
      t: (key: string) => key,
    }),
  };
});

describe("UpdateProgressBar", () => {
  afterEach(() => {
    cleanup();
  });

  it("reports the share downloaded when the total is known", () => {
    render(<UpdateProgressBar progress={{ downloadedBytes: 25, totalBytes: 100 }} />);

    const bar = screen.getByRole("progressbar");
    expect(bar).toHaveAttribute("aria-valuenow", "25");
    expect(bar).toHaveAttribute("aria-valuetext", "25%");
    expect(screen.getByText("25%")).toBeInTheDocument();
    const fill = bar.querySelector("[data-progress-fill]");
    expect(fill).not.toHaveClass("progress-indeterminate");
    expect(fill).toHaveStyle({ transform: "scaleX(0.25)" });
  });

  // Regression: without a Content-Length both copies drew a full bar while
  // announcing aria-valuenow="0".
  it("announces no value and runs indeterminate when the total is unknown", () => {
    render(<UpdateProgressBar progress={{ downloadedBytes: 4096 }} />);

    const bar = screen.getByRole("progressbar");
    expect(bar).not.toHaveAttribute("aria-valuenow");
    expect(bar).not.toHaveAttribute("aria-valuetext");
    expect(bar).toHaveAccessibleName("settings.updateProgressUnknown");
    expect(screen.queryByText(/%$/)).not.toBeInTheDocument();
    const fill = bar.querySelector("[data-progress-fill]");
    expect(fill).toHaveClass("progress-indeterminate");
    expect(fill?.getAttribute("style") ?? "").not.toContain("scaleX");
  });

  it("treats a zero total as unknown rather than complete", () => {
    render(<UpdateProgressBar progress={{ downloadedBytes: 10, totalBytes: 0 }} />);

    expect(screen.getByRole("progressbar")).not.toHaveAttribute("aria-valuenow");
  });
});
