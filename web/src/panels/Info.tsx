import { useEffect, useId, useRef, useState } from 'react';

/** The ⓘ next to a number: one sentence on what it means. */
export function Info({ label, children }: { label: string; children: string }) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLSpanElement>(null);
  const id = useId();
  useEffect(() => {
    if (!open) return;
    const close = (event: Event) => {
      if (event instanceof KeyboardEvent ? event.key === 'Escape' : !root.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener('pointerdown', close);
    document.addEventListener('keydown', close);
    return () => {
      document.removeEventListener('pointerdown', close);
      document.removeEventListener('keydown', close);
    };
  }, [open]);
  return (
    <span className="info" ref={root}>
      <button type="button" aria-label={`Was heißt „${label}“?`} aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)}>
        <svg viewBox="0 0 16 16" aria-hidden="true">
          <circle cx="8" cy="8" r="6.6" />
          <path d="M8 7.2v4M8 4.6v.9" />
        </svg>
      </button>
      {open && (
        <span className="info-text" id={id} role="note">
          {children}
        </span>
      )}
    </span>
  );
}
