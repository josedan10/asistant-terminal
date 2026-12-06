import { describe, expect, it } from "vitest";
import { parseShared } from "./sharing.ts";

describe("parseShared", () => {
  it("keeps well-formed items and drops anything else", () => {
    expect(
      parseShared({
        items: [
          { source: "terminal · cargo test", chars: 42 },
          { source: 7, chars: 1 },
          { source: "x" },
          "nope",
        ],
      }),
    ).toEqual([{ source: "terminal · cargo test", chars: 42 }]);
  });

  it("is empty for a reply that is not a list", () => {
    expect(parseShared(null)).toEqual([]);
    expect(parseShared({ items: "many" })).toEqual([]);
  });
});
