import { invoke } from "@tauri-apps/api/core";
import { useCallback, useRef, useState } from "react";

/** The image types an agent can read. Anything else is refused before it is read. */
export const IMAGE_TYPES = ["image/png", "image/jpeg", "image/webp", "image/gif"] as const;
export const MAX_IMAGES = 4;
export const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
/** Room kept under the reply limit for the "Read these image files:" note. */
export const NOTE_RESERVE = 2_000;

/** The sentence sent when there are images and no text. Kept in step with `images.rs`. */
export const IMAGE_ONLY_TEXT = "Look at the attached images.";
const NOTE_HEADER = "Read these image files:";

/** An image waiting to be sent. `dataUrl` is the preview (the CSP allows `data:`, not `blob:`). */
export interface PromptImage {
  id: string;
  name: string;
  type: string;
  size: number;
  dataUrl: string;
}

const isAllowed = (type: string) => (IMAGE_TYPES as readonly string[]).includes(type);

/** The files of a paste or drop that are images (of any kind), so unsupported ones get an error. */
export function imageFiles(data: DataTransfer | null): File[] {
  return Array.from(data?.files ?? []).filter((f) => f.type.startsWith("image/"));
}

const readAsDataUrl = (file: File) =>
  new Promise<string>((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result));
    r.onerror = () => reject(new Error(`could not read ${file.name}`));
    r.readAsDataURL(file);
  });

let counter = 0;

/**
 * Read `files` into images, taking at most `room` of them. Returns what was accepted and one
 * message per file that was not.
 */
export async function readImages(
  files: File[],
  room: number,
): Promise<{ images: PromptImage[]; errors: string[] }> {
  const images: PromptImage[] = [];
  const errors: string[] = [];
  for (const file of files) {
    const name = file.name || "image";
    if (!isAllowed(file.type)) errors.push(`${name}: only PNG, JPEG, WebP and GIF images.`);
    else if (file.size > MAX_IMAGE_BYTES)
      errors.push(`${name}: larger than ${MAX_IMAGE_BYTES / 1024 / 1024} MB.`);
    else if (images.length >= room) errors.push(`At most ${MAX_IMAGES} images.`);
    else {
      try {
        const dataUrl = await readAsDataUrl(file);
        counter += 1;
        images.push({ id: `img${counter}`, name, type: file.type, size: file.size, dataUrl });
      } catch (e) {
        errors.push(String(e instanceof Error ? e.message : e));
      }
    }
  }
  return { images, errors: [...new Set(errors)] };
}

/** The base64 payload of a `data:` URL. */
export const base64Of = (dataUrl: string) => dataUrl.slice(dataUrl.indexOf(",") + 1);

/** `text` with the saved files listed after it; the fixed sentence stands in for no text. */
export function composePrompt(text: string, paths: string[]): string {
  if (paths.length === 0) return text;
  const note = `${NOTE_HEADER}\n${paths.map((p) => `- ${p}`).join("\n")}`;
  return `${text.trim() === "" ? IMAGE_ONLY_TEXT : text.trim()}\n\n${note}`;
}

/** Write `images` under `<cwd>/.rook/attachments` and get back their absolute paths. */
export async function saveImages(cwd: string, images: PromptImage[]): Promise<string[]> {
  const paths = await invoke<unknown>("images_save", {
    cwd,
    images: images.map((i) => base64Of(i.dataUrl)),
  });
  if (
    !Array.isArray(paths) ||
    paths.length !== images.length ||
    !paths.every((p) => typeof p === "string")
  )
    throw new Error("the images were not saved");
  return paths as string[];
}

/** The images of one prompt, with the handlers that fill them from paste, drop and file picks. */
export function usePromptImages() {
  const [images, setImages] = useState<PromptImage[]>([]);
  const [error, setError] = useState<string | null>(null);
  const count = useRef(0);

  const add = useCallback(async (files: File[]) => {
    if (files.length === 0) return;
    const r = await readImages(files, MAX_IMAGES - count.current);
    count.current += r.images.length;
    setImages((cur) => [...cur, ...r.images]);
    setError(r.errors.length > 0 ? r.errors.join(" ") : null);
  }, []);
  const remove = useCallback((id: string) => {
    setImages((cur) => {
      const next = cur.filter((i) => i.id !== id);
      count.current = next.length;
      return next;
    });
    setError(null);
  }, []);
  const clear = useCallback(() => {
    count.current = 0;
    setImages([]);
    setError(null);
  }, []);

  /** A paste with an image in it is taken whole; a paste of plain text is left alone. */
  const onPaste = (e: React.ClipboardEvent) => {
    const files = imageFiles(e.clipboardData);
    if (files.length === 0) return;
    e.preventDefault();
    void add(files);
  };
  const onDragOver = (e: React.DragEvent) => {
    if (Array.from(e.dataTransfer?.types ?? []).includes("Files")) e.preventDefault();
  };
  const onDrop = (e: React.DragEvent) => {
    const files = imageFiles(e.dataTransfer);
    if (files.length === 0) return;
    e.preventDefault();
    void add(files);
  };
  return { images, error, add, remove, clear, onPaste, onDragOver, onDrop };
}
