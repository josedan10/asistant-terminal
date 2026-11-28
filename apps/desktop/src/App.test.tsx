import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { App } from "./App.tsx";

describe("App", () => {
  it("renders the Rook Mission Control placeholder", () => {
    render(<App />);
    expect(screen.getByRole("heading", { name: "Rook Mission Control" })).toBeTruthy();
  });
});
