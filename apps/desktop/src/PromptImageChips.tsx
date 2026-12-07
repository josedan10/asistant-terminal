import { IMAGE_TYPES, MAX_IMAGES, type PromptImage } from "./promptImages.ts";

/** Thumbnails of the attached images, each removable, and the button that picks files. */
export function PromptImageChips({
  images,
  error,
  disabled,
  onAdd,
  onRemove,
}: {
  images: PromptImage[];
  error: string | null;
  disabled?: boolean;
  onAdd: (files: File[]) => void;
  onRemove: (id: string) => void;
}) {
  return (
    <div className="flex flex-col gap-1">
      <ul aria-label="attached images" className="flex flex-wrap items-center gap-2">
        {images.map((img) => (
          <li
            key={img.id}
            className="flex items-center gap-1 border border-neutral-600 px-1 py-0.5 text-xs"
          >
            <img src={img.dataUrl} alt={img.name} className="h-8 w-8 object-cover" />
            <span className="max-w-24 truncate">{img.name}</span>
            <button
              type="button"
              aria-label={`Remove ${img.name}`}
              disabled={disabled}
              onClick={() => onRemove(img.id)}
              className="px-1 hover:text-white"
            >
              ×
            </button>
          </li>
        ))}
        <li>
          <label className="cursor-pointer text-xs underline">
            Attach image
            <input
              type="file"
              accept={IMAGE_TYPES.join(",")}
              multiple
              hidden
              disabled={disabled || images.length >= MAX_IMAGES}
              onChange={(e) => {
                onAdd(Array.from(e.target.files ?? []));
                e.target.value = "";
              }}
            />
          </label>
        </li>
      </ul>
      {error && (
        <p role="alert" className="text-xs text-hud-red">
          {error}
        </p>
      )}
    </div>
  );
}
