import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { CoauthorSettings } from "./CoauthorSettings.tsx";

describe("CoauthorSettings", () => {
  it("shows the setting and reports a change", () => {
    const onChange = vi.fn();
    render(<CoauthorSettings coauthor onChange={onChange} />);
    const box = screen.getByRole("checkbox", { name: "Co-author commits" });
    expect((box as HTMLInputElement).checked).toBe(true);
    fireEvent.click(box);
    expect(onChange).toHaveBeenCalledWith(false);
  });
});
