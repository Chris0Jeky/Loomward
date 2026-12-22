/** How the navigation drawer opens and closes. It knows no markup and no style, so another shell can reuse it. */
export class Drawer<Id extends string> {
  /** The group on show, or null. */
  open = $state<Id | null>(null);
  /** Opened by a resting mouse only: it closes when the mouse leaves. A click, a tap or a key keeps it. */
  #passing = false;
  #timer: ReturnType<typeof setTimeout> | undefined;

  constructor(private readonly delay = { first: 130, next: 60, leave: 260 }) {}

  /** A press on a group's button. */
  press(id: Id): void {
    const same = this.open === id && !this.#passing;
    this.show(same ? null : id);
  }
  show(id: Id | null): void {
    clearTimeout(this.#timer);
    this.#passing = false;
    this.open = id;
  }
  close(): void { this.show(null); }

  /** The mouse rests on a group's button. Touch and pen press instead. */
  rest(id: Id, pointer: string): void {
    if (pointer !== 'mouse') return;
    clearTimeout(this.#timer);
    if (this.open === id) return;
    this.#timer = setTimeout(() => { this.#passing = true; this.open = id; }, this.open ? this.delay.next : this.delay.first);
  }
  /** The mouse is over the drawer itself: keep it, whatever was about to happen. */
  hold(): void { clearTimeout(this.#timer); }
  /** Something inside took the focus: the drawer now stays until it is closed on purpose or the focus leaves. */
  keep(): void { clearTimeout(this.#timer); this.#passing = false; }
  /** The mouse left the navigation. */
  leave(pointer: string): void {
    if (pointer !== 'mouse') return;
    clearTimeout(this.#timer);
    if (this.#passing) this.#timer = setTimeout(() => this.close(), this.delay.leave);
  }
}

/** Arrow keys inside a list of controls: the index to focus next, wrapping, or null for any other key. */
export function step(key: string, at: number, length: number): number | null {
  if (at < 0 || !length) return null;
  if (key === 'ArrowDown') return (at + 1) % length;
  if (key === 'ArrowUp') return (at - 1 + length) % length;
  if (key === 'Home') return 0;
  if (key === 'End') return length - 1;
  return null;
}
