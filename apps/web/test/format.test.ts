import { describe, expect, it } from "vitest";
import { clean, duration, money } from "../site/format.js";

describe("format", () => {
  it("replaces control and bidi characters so text cannot pretend to be something else", () => {
    expect(clean("ok\u001b[2Jdone\u0007")).toBe("ok [2Jdone");
    expect(clean("a\u202eevil")).toBe("a evil");
    expect(clean("line1\nline2")).toBe("line1 line2");
    expect(clean(undefined)).toBe("");
  });

  it("formats durations and money", () => {
    expect(duration(5_000)).toBe("5s");
    expect(duration(-10)).toBe("0s");
    expect(duration(125_000)).toBe("2m");
    expect(duration(3_900_000)).toBe("1h 5m");
    expect(money(1.5)).toBe("$1.50");
  });
});
