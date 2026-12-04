// Auto-scroll while dragging: when the pointer nears the edge of a scrolling container, the container scrolls, faster the closer the
// pointer is to the edge (or past it), so an item can be carried to a part of a long list or a wide board that is not on screen.
//
// Everything that decides is plain arithmetic on rectangles (`edgeSpeed`, `scrollTargetsAt`) and is tested without a window. The only
// moving part is `AutoScroller`, a timer that exists only while the pointer is in an edge band: a drag that stays in the middle of a
// list costs nothing.

export interface AutoScrollOptions {
  /** Width of the band along each edge in which scrolling starts, in pixels (never more than a third of the container). Default 48. */
  edge?: number;
  /** Speed in pixels per second when the pointer is at the edge or past it. Default 900. */
  maxSpeed?: number;
  /** How far past the edge the pointer may be, in pixels, and still scroll. Default 64. */
  overshoot?: number;
}

const DEFAULTS: Required<AutoScrollOptions> = { edge: 48, maxSpeed: 900, overshoot: 64 };

/** A rectangle on screen (the visible part of a scrolling node, as `__glyx_getLayout` reports it). */
export interface ScreenRect { x: number; y: number; width: number; height: number }

/** What a scrolling node offers: `registerScrollView`'s handlers. */
export interface ScrollTargetHandlers {
  onScroll: (deltaY: number, deltaX?: number) => void;
  horizontal?: boolean;
  vertical?: boolean;
}

export interface ScrollTarget {
  id: number;
  handlers: ScrollTargetHandlers;
  rect: ScreenRect;
  /** Pixels per second, negative toward the start (up, left). */
  dx: number;
  dy: number;
}

/**
 * Speed along one axis, in pixels per second: negative near the start edge, positive near the end edge, 0 in the middle.
 * It grows linearly from 0 at the inner border of the band to `maxSpeed` at the edge, and stays at `maxSpeed` out to `overshoot`
 * past it. Beyond that the pointer is no longer "at" this container and nothing scrolls.
 */
export function edgeSpeed(pos: number, start: number, end: number, opts: AutoScrollOptions = {}): number {
  const o = { ...DEFAULTS, ...opts };
  const size = end - start;
  if (size <= 0) return 0;
  const band = Math.min(o.edge, size / 3);
  if (band <= 0) return 0;
  if (pos < start - o.overshoot || pos > end + o.overshoot) return 0;
  if (pos < start + band) return -o.maxSpeed * Math.min(1, (start + band - pos) / band);
  if (pos > end - band) return o.maxSpeed * Math.min(1, (pos - (end - band)) / band);
  return 0;
}

/**
 * The scrolling nodes the pointer is working right now, with their speeds. A node only scrolls along an axis it scrolls on, and only
 * while the pointer is inside it across that axis (a pointer beside a column does not scroll it). When scrolling nodes are nested on
 * the same axis the innermost (smallest) one wins, as it does for the wheel: a column's own scrollbar before the board that holds it.
 */
export function scrollTargetsAt(
  x: number,
  y: number,
  nodes: ReadonlyArray<{ id: number; handlers: ScrollTargetHandlers; rect: ScreenRect | null }>,
  opts: AutoScrollOptions = {},
): ScrollTarget[] {
  let bestY: ScrollTarget | null = null;
  let bestX: ScrollTarget | null = null;
  for (const n of nodes) {
    const r = n.rect;
    if (!r || r.width <= 0 || r.height <= 0) continue;
    const insideX = x >= r.x && x <= r.x + r.width;
    const insideY = y >= r.y && y <= r.y + r.height;
    const area = r.width * r.height;
    const scrollsY = n.handlers.vertical !== false;
    const scrollsX = n.handlers.horizontal === true;
    if (scrollsY && insideX) {
      const dy = edgeSpeed(y, r.y, r.y + r.height, opts);
      if (dy !== 0 && (!bestY || area < bestY.rect.width * bestY.rect.height)) bestY = { id: n.id, handlers: n.handlers, rect: r, dx: 0, dy };
    }
    if (scrollsX && insideY) {
      const dx = edgeSpeed(x, r.x, r.x + r.width, opts);
      if (dx !== 0 && (!bestX || area < bestX.rect.width * bestX.rect.height)) bestX = { id: n.id, handlers: n.handlers, rect: r, dx, dy: 0 };
    }
  }
  const out: ScrollTarget[] = [];
  if (bestY && bestX && bestY.id === bestX.id) out.push({ ...bestY, dx: bestX.dx });
  else { if (bestY) out.push(bestY); if (bestX) out.push(bestX); }
  return out;
}

/** What the scroller needs from its surroundings; the defaults are the real ones, a test passes its own. */
export interface AutoScrollerDeps {
  /** The scrolling nodes now registered, with their visible rectangles. */
  nodes: () => ReadonlyArray<{ id: number; handlers: ScrollTargetHandlers; rect: ScreenRect | null }>;
  /** Called after a step that scrolled, so the drag can find what is under the pointer now. */
  onScrolled: () => void;
  now?: () => number;
  setTimer?: (fn: () => void, ms: number) => unknown;
  clearTimer?: (handle: unknown) => void;
  options?: AutoScrollOptions;
}

const TICK_MS = 16;

/** Drives the scrolling for one drag: call `update` on every pointer move and `stop` when the drag ends. */
export class AutoScroller {
  private targets: ScrollTarget[] = [];
  private timer: unknown = null;
  private last = 0;
  private readonly now: () => number;
  private readonly setTimer: (fn: () => void, ms: number) => unknown;
  private readonly clearTimer: (handle: unknown) => void;

  constructor(private readonly deps: AutoScrollerDeps) {
    this.now = deps.now ?? (() => (typeof performance !== 'undefined' ? performance.now() : Date.now()));
    this.setTimer = deps.setTimer ?? ((fn, ms) => setInterval(fn, ms));
    this.clearTimer = deps.clearTimer ?? ((h) => clearInterval(h as any));
  }

  /** True while a timer is running (the pointer is in an edge band). */
  get running(): boolean { return this.timer !== null; }

  /** The pointer is at (x, y): work out what, if anything, should scroll, and start or stop the timer to match. */
  update(x: number, y: number): void {
    this.targets = scrollTargetsAt(x, y, this.deps.nodes(), this.deps.options);
    if (this.targets.length === 0) { this.stop(); return; }
    if (this.timer === null) {
      this.last = this.now();
      this.timer = this.setTimer(() => this.tick(), TICK_MS);
    }
  }

  /** One step: scroll every target by its speed times the time since the last step (capped, so a stall does not make a jump). */
  tick(): void {
    const t = this.now();
    const dt = Math.min(0.05, Math.max(0, (t - this.last) / 1000));
    this.last = t;
    if (dt === 0 || this.targets.length === 0) return;
    for (const target of this.targets) {
      target.handlers.onScroll(target.dy * dt, target.dx * dt);
    }
    this.deps.onScrolled();
  }

  stop(): void {
    this.targets = [];
    if (this.timer !== null) { this.clearTimer(this.timer); this.timer = null; }
  }
}
