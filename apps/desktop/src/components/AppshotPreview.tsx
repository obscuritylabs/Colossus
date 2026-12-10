import { useEffect, useRef, useState } from "react";
import { Button } from "@colossus/ui";
import type { AppshotPreview as Preview } from "../desktop-extras";
import type { RuntimeTarget } from "../types";
import "./desktop-extras.css";

export function AppshotPreview({
  capture,
  busy,
  canAttach,
  uploadTarget,
  remainingAttachmentSlots,
  error,
  onAttach,
  onDiscard,
}: {
  capture: Preview;
  busy: boolean;
  canAttach: boolean;
  uploadTarget: Pick<RuntimeTarget, "label" | "kind"> | undefined;
  remainingAttachmentSlots: number;
  error: string;
  onAttach: (includeText: boolean) => void;
  onDiscard: () => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const [includeText, setIncludeText] = useState(capture.text !== null);
  const fitsDraft = remainingAttachmentSlots >= (includeText ? 2 : 1);
  useEffect(() => {
    const dialog = ref.current;
    if (dialog && !dialog.open) {
      if (typeof dialog.showModal === "function") dialog.showModal();
      else dialog.setAttribute("open", "");
    }
    return () => {
      dialog?.close?.();
    };
  }, []);
  return (
    <dialog
      ref={ref}
      className="appshot-preview"
      aria-labelledby="appshot-heading"
      onCancel={(e) => {
        e.preventDefault();
        if (!busy) onDiscard();
      }}
    >
      <header>
        <div>
          <h3 id="appshot-heading">App Shot</h3>
          <p>
            {capture.windowTitle || "Captured app window"} · {capture.width} ×{" "}
            {capture.height}
          </p>
        </div>
        <Button type="button" disabled={busy} onClick={onDiscard}>
          Discard
        </Button>
      </header>
      <div className="appshot-preview-body">
        <img
          src={capture.imageDataUrl}
          alt={`Captured window: ${capture.windowTitle || "app"}`}
        />
        {capture.text !== null ? (
          <details>
            <summary>View captured text</summary>
            <pre tabIndex={0}>{capture.text}</pre>
          </details>
        ) : (
          <p className="muted">
            This app did not provide visible text. The screenshot is available.
          </p>
        )}
      </div>
      <footer>
        {capture.text !== null && (
          <label>
            <input
              type="checkbox"
              checked={includeText}
              disabled={busy}
              onChange={(e) => setIncludeText(e.target.checked)}
            />{" "}
            Include captured text
          </label>
        )}
        <p>
          {uploadTarget ? (
            <>
              Attach uploads to <strong>{uploadTarget.label}</strong> (
              {uploadTarget.kind === "managed_local" ? "local" : "external"}{" "}
              runtime) and adds the capture to this draft. Send submits the
              draft to the model.
            </>
          ) : (
            "Select a chat runtime to attach this capture."
          )}
        </p>
        {!fitsDraft && (
          <p role="status">
            {remainingAttachmentSlots === 1
              ? "One attachment slot remains. Clear Include captured text to attach the screenshot."
              : "This draft is full. Discard this App Shot and remove an attachment to make room."}
          </p>
        )}
        {error && <p role="alert">{error}</p>}
        <Button
          type="button"
          disabled={!canAttach || busy || !uploadTarget || !fitsDraft}
          onClick={() => onAttach(includeText)}
        >
          {busy ? "Attaching…" : "Attach to current draft"}
        </Button>
      </footer>
    </dialog>
  );
}
