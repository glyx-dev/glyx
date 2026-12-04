import { test, expect } from 'bun:test';
import { edgeSpeed, scrollTargetsAt, AutoScroller } from './autoScroll.js';

const O = { edge: 40, maxSpeed: 1000, overshoot: 50 };

test('edgeSpeed is 0 in the middle, grows toward an edge, and is signed by the edge', () => {
  expect(edgeSpeed(200, 0, 400, O)).toBe(0);
  expect(edgeSpeed(360, 0, 400, O)).toBe(0);        // exactly at the inner border of the band
  expect(edgeSpeed(380, 0, 400, O)).toBe(500);      // halfway into the end band
  expect(edgeSpeed(400, 0, 400, O)).toBe(1000);     // at the end edge
  expect(edgeSpeed(20, 0, 400, O)).toBe(-500);
  expect(edgeSpeed(0, 0, 400, O)).toBe(-1000);
});

test('past the edge it keeps full speed up to the overshoot and then stops', () => {
  expect(edgeSpeed(430, 0, 400, O)).toBe(1000);
  expect(edgeSpeed(450, 0, 400, O)).toBe(1000);
  expect(edgeSpeed(451, 0, 400, O)).toBe(0);
  expect(edgeSpeed(-50, 0, 400, O)).toBe(-1000);
  expect(edgeSpeed(-51, 0, 400, O)).toBe(0);
});

test('the band is at most a third of a small container, so its middle can still be pointed at', () => {
  // 90 px tall: the band is 30, not 40; the middle 30 px is quiet.
  expect(edgeSpeed(45, 0, 90, O)).toBe(0);
  expect(edgeSpeed(15, 0, 90, O)).toBe(-500);
  expect(edgeSpeed(0, 0, 0, O)).toBe(0);
});

const noop = () => {};
const col = { onScroll: noop };                                    // vertical only (the default)
const row = { onScroll: noop, horizontal: true, vertical: false }; // horizontal only
const both = { onScroll: noop, horizontal: true, vertical: true };

test('a pointer beside a column does not scroll it; one in its edge band does', () => {
  const nodes = [{ id: 1, handlers: col, rect: { x: 100, y: 0, width: 200, height: 400 } }];
  expect(scrollTargetsAt(50, 395, nodes, O)).toEqual([]);          // left of it
  const t = scrollTargetsAt(150, 395, nodes, O);
  expect(t.length).toBe(1);
  expect(t[0].dy).toBeGreaterThan(0);
  expect(t[0].dx).toBe(0);
});

test('a vertical node ignores the horizontal edge and a horizontal node the vertical one', () => {
  const nodes = [
    { id: 1, handlers: col, rect: { x: 0, y: 0, width: 400, height: 400 } },
    { id: 2, handlers: row, rect: { x: 0, y: 0, width: 400, height: 400 } },
  ];
  const right = scrollTargetsAt(395, 200, nodes, O);               // right edge: only the row scrolls
  expect(right.map((t) => t.id)).toEqual([2]);
  const bottom = scrollTargetsAt(200, 395, nodes, O);              // bottom edge: only the column scrolls
  expect(bottom.map((t) => t.id)).toEqual([1]);
});

test('nested on one axis, the innermost wins; on different axes both scroll', () => {
  const board = { id: 1, handlers: row, rect: { x: 0, y: 0, width: 1000, height: 500 } };
  const column = { id: 2, handlers: col, rect: { x: 700, y: 0, width: 280, height: 500 } };
  // Near the bottom of the last column, the board's bottom edge is also near, but the board scrolls sideways only.
  const t = scrollTargetsAt(900, 495, [board, column], O);
  expect(t.map((x) => x.id)).toEqual([2]);
  // At the right edge of the board and inside the column: the board scrolls right, the column's vertical edge is far.
  const r = scrollTargetsAt(995, 250, [board, column], O);
  expect(r.map((x) => x.id)).toEqual([1]);
  // Two vertical nodes, one inside the other: the smaller wins.
  const outer = { id: 3, handlers: col, rect: { x: 0, y: 0, width: 400, height: 400 } };
  const inner = { id: 4, handlers: col, rect: { x: 50, y: 100, width: 300, height: 300 } };
  expect(scrollTargetsAt(200, 395, [outer, inner], O).map((x) => x.id)).toEqual([4]);
});

test('a view that scrolls on both axes can scroll on both at a corner, as one target', () => {
  const nodes = [{ id: 1, handlers: both, rect: { x: 0, y: 0, width: 400, height: 400 } }];
  const t = scrollTargetsAt(398, 398, nodes, O);
  expect(t.length).toBe(1);
  expect(t[0].dx).toBeGreaterThan(0);
  expect(t[0].dy).toBeGreaterThan(0);
});

function harness(rect = { x: 0, y: 0, width: 400, height: 400 }, handlers: any = null) {
  let clock = 0;
  let scrolled = 0;
  const deltas: Array<[number, number]> = [];
  const timers = new Map<number, () => void>();
  let nextTimer = 1;
  const h = handlers ?? { onScroll: (dy: number, dx = 0) => deltas.push([dy, dx]) };
  const scroller = new AutoScroller({
    nodes: () => [{ id: 1, handlers: h, rect }],
    onScrolled: () => { scrolled++; },
    now: () => clock,
    setTimer: (fn) => { const id = nextTimer++; timers.set(id, fn); return id; },
    clearTimer: (id) => { timers.delete(id as number); },
    options: O,
  });
  return { scroller, deltas, timers, advance: (ms: number) => { clock += ms; for (const fn of [...timers.values()]) fn(); }, scrolledCount: () => scrolled };
}

test('no timer runs while the pointer is in the middle', () => {
  const h = harness();
  h.scroller.update(200, 200);
  expect(h.scroller.running).toBe(false);
  expect(h.timers.size).toBe(0);
});

test('in an edge band the timer scrolls by speed times time, and tells the drag after each step', () => {
  const h = harness();
  h.scroller.update(200, 400);                     // at the bottom edge: 1000 px/s
  expect(h.scroller.running).toBe(true);
  h.advance(16);
  h.advance(16);
  expect(h.deltas.length).toBe(2);
  expect(h.deltas[0][0]).toBeCloseTo(16, 5);       // 1000 px/s * 0.016 s
  expect(h.deltas[0][1]).toBeCloseTo(0, 5);
  expect(h.scrolledCount()).toBe(2);
});

test('moving back to the middle stops the timer; so does stop()', () => {
  const h = harness();
  h.scroller.update(200, 400);
  expect(h.timers.size).toBe(1);
  h.scroller.update(200, 200);
  expect(h.scroller.running).toBe(false);
  expect(h.timers.size).toBe(0);
  h.scroller.update(200, 0);
  expect(h.timers.size).toBe(1);
  h.scroller.stop();
  expect(h.timers.size).toBe(0);
  h.advance(100);
  expect(h.deltas.length).toBe(0);
});

test('a long stall is capped, so the list does not jump', () => {
  const h = harness();
  h.scroller.update(200, 400);
  h.advance(2000);
  expect(h.deltas[0][0]).toBeCloseTo(50, 5);       // 0.05 s at most
});

test('updating again while it runs keeps one timer', () => {
  const h = harness();
  h.scroller.update(200, 400);
  h.scroller.update(200, 399);
  h.scroller.update(200, 398);
  expect(h.timers.size).toBe(1);
});
