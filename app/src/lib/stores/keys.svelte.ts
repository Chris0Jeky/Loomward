const KEY = 'loomward.single-keys';

function initial(): boolean {
  try { return localStorage.getItem(KEY) !== 'off'; } catch { return true; /* storage may be blocked; the default applies */ }
}

/** Shortcuts that are one plain key. They can be turned off (WCAG 2.1.4): speech input and a slip of the hand press them too. */
class SingleKeys {
  on = $state(initial());
  set(on: boolean): void {
    this.on = on;
    try { localStorage.setItem(KEY, on ? 'on' : 'off'); } catch { /* per-viewer convenience only */ }
  }
  /** The plain key this event is a shortcut for, or null: turned off, a held modifier, someone typing, or a dialog on top. */
  of(e: KeyboardEvent): string | null {
    if (!this.on || e.defaultPrevented || e.repeat || e.ctrlKey || e.metaKey || e.altKey || e.key.length !== 1) return null;
    const at = e.target instanceof Element ? e.target : null;
    if (at?.closest('input, textarea, select, [contenteditable]') || document.querySelector('dialog[open], [aria-modal="true"]')) return null;
    return e.key.toLowerCase();
  }
}
export const singleKeys = new SingleKeys();
