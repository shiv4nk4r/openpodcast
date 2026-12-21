import { useEffect, useRef, useState } from "react";

type Step = 1 | 2;

export function DeleteRecordingDialog({
  open,
  recordingName,
  busy = false,
  onClose,
  onConfirm,
}: {
  open: boolean;
  recordingName: string;
  busy?: boolean;
  onClose: () => void;
  onConfirm: () => void | Promise<void>;
}) {
  const [step, setStep] = useState<Step>(1);

  const cancel = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!open) return;
    const previous = document.activeElement;
    setStep(1);
    cancel.current?.focus();
    return () => {
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, [open]);

  if (!open) return null;

  const title =
    step === 1 ? "Delete this recording?" : "Delete permanently?";
  const body =
    step === 1
      ? `“${recordingName}” will be removed from your library. Media files on this machine will be deleted.`
      : "This cannot be undone. The recording and all local files will be gone forever.";

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onClick={() => {
        if (!busy) onClose();
      }}
    >
      <div
        className="modal delete-recording-modal"
        role="alertdialog"
        aria-modal
        aria-labelledby="delete-recording-title"
        aria-describedby="delete-recording-desc"
        onKeyDown={(e) => {
          if (e.key === "Escape" && !busy) onClose();
          if (e.key === "Tab") {
            e.preventDefault();
            const buttons = e.currentTarget.querySelectorAll("button");
            const next = document.activeElement === buttons[0] ? buttons[1] : buttons[0];
            next?.focus();
          }
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <h3 id="delete-recording-title">{title}</h3>
        <p id="delete-recording-desc" className="delete-recording-copy">
          {body}
        </p>
        <div className="delete-recording-actions">
          <button
            type="button"
            ref={cancel}
            className="btn btn-secondary"
            disabled={busy}
            onClick={onClose}
          >
            Cancel
          </button>
          {step === 1 ? (
            <button
              type="button"
              className="btn btn-danger"
              disabled={busy}
              onClick={() => { setStep(2); cancel.current?.focus(); }}
            >
              Yes, delete
            </button>
          ) : (
            <button
              type="button"
              className="btn btn-danger"
              disabled={busy}
              onClick={() => void onConfirm()}
            >
              {busy ? "Deleting…" : "Delete permanently"}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
