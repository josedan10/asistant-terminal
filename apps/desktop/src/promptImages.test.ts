import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

import {
  base64Of,
  composePrompt,
  IMAGE_ONLY_TEXT,
  imageFiles,
  MAX_IMAGE_BYTES,
  MAX_IMAGES,
  readImages,
  saveImages,
} from "./promptImages.ts";

const file = (type: string, name = "a", bytes = "x") => new File([bytes], name, { type });

describe("readImages", () => {
  it("reads allowed types into data: previews", async () => {
    const { images, errors } = await readImages([file("image/png", "shot.png")], MAX_IMAGES);
    expect(errors).toEqual([]);
    expect(images[0]?.dataUrl.startsWith("data:image/png;base64,")).toBe(true);
    expect(images[0]?.name).toBe("shot.png");
  });

  it("refuses other types, oversize files and anything past the cap", async () => {
    const big = file("image/png", "big.png");
    Object.defineProperty(big, "size", { value: MAX_IMAGE_BYTES + 1 });
    const r = await readImages(
      [file("image/svg+xml", "v.svg"), big, file("image/gif"), file("image/webp")],
      1,
    );
    expect(r.images).toHaveLength(1);
    expect(r.errors.join(" ")).toMatch(/v\.svg: only PNG/);
    expect(r.errors.join(" ")).toMatch(/big\.png: larger/);
    expect(r.errors.join(" ")).toMatch(/At most/);
  });
});

describe("imageFiles", () => {
  it("keeps only the image files of a paste or drop", () => {
    const dt = { files: [file("text/plain"), file("image/png")] } as unknown as DataTransfer;
    expect(imageFiles(dt)).toHaveLength(1);
    expect(imageFiles(null)).toEqual([]);
  });
});

describe("composePrompt", () => {
  it("leaves a text-only message alone", () => {
    expect(composePrompt("hello", [])).toBe("hello");
  });
  it("names the files after the text, or after a fixed sentence", () => {
    expect(composePrompt(" look ", ["/w/a.png"])).toBe(
      "look\n\nRead these image files:\n- /w/a.png",
    );
    expect(composePrompt("", ["/w/a.png", "/w/b.png"])).toBe(
      `${IMAGE_ONLY_TEXT}\n\nRead these image files:\n- /w/a.png\n- /w/b.png`,
    );
  });
});

describe("saveImages", () => {
  beforeEach(() => invoke.mockReset());
  const img = {
    id: "1",
    name: "a",
    type: "image/png",
    size: 1,
    dataUrl: "data:image/png;base64,QUJD",
  };

  it("sends the base64 payloads and the folder, and returns the paths", async () => {
    invoke.mockResolvedValue(["/w/.rook/attachments/x.png"]);
    expect(base64Of(img.dataUrl)).toBe("QUJD");
    await expect(saveImages("/w", [img])).resolves.toEqual(["/w/.rook/attachments/x.png"]);
    expect(invoke).toHaveBeenCalledWith("images_save", { cwd: "/w", images: ["QUJD"] });
  });

  it("does not trust a malformed answer", async () => {
    invoke.mockResolvedValue([]);
    await expect(saveImages("/w", [img])).rejects.toThrow(/not saved/);
  });
});
