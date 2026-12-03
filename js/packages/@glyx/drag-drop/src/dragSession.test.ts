// A real drag, driven through the same native events the runtime sends (dragStart, dragMove, dragEnd), on the in-memory host of
// @glyx-dev/testing. Layouts are mocked: a node's rectangle is whatever the test says it is.
import { test, expect, afterEach } from 'bun:test';
import React from 'react';
import { render, act, mockBinding, restoreAllBindings, getNodeTree } from '@glyx-dev/testing';
import { dispatchEvents } from '../../react/src/events.js';
import { Draggable, DropZone } from './index.js';

const rects = new Map<number, { x: number; y: number; width: number; height: number }>();

function layoutFor(id: number) {
  const r = rects.get(id);
  return r ? { ...r, boxX: r.x, boxY: r.y, boxWidth: r.width, boxHeight: r.height } : null;
}

function send(events: any[]) {
  mockBinding('__glyx_pollEvents', () => events);
  dispatchEvents();
}

afterEach(() => { restoreAllBindings(); rects.clear(); });

test('a drag enters a zone once, hovers over it on every move (the first included), and drops once', async () => {
  const log: string[] = [];
  let dragId = -1;
  let zoneId = -1;
  mockBinding('__glyx_getLayout', layoutFor);

  await render(
    React.createElement(React.Fragment, null,
      React.createElement(Draggable, { type: 'card', data: 'c1', onMount: (id: number) => { dragId = id; } }),
      React.createElement(DropZone, {
        accepts: 'card',
        onMount: (id: number) => { zoneId = id; },
        onDragEnter: () => log.push('enter'),
        onDragOver: (_d: unknown, i: { x: number; y: number }) => log.push(`over ${i.x},${i.y}`),
        onDragLeave: () => log.push('leave'),
        onDrop: (d: unknown) => log.push(`drop ${String(d)}`),
      }),
    ),
  );
  rects.set(dragId, { x: 0, y: 0, width: 50, height: 50 });
  rects.set(zoneId, { x: 100, y: 0, width: 200, height: 300 });

  await act(async () => send([{ type: 'dragStart', x: 10, y: 10 }]));
  await act(async () => send([{ type: 'dragMove', x: 150, y: 50, dx: 140, dy: 40 }]));
  await act(async () => send([{ type: 'dragMove', x: 150, y: 80, dx: 140, dy: 70 }]));
  await act(async () => send([{ type: 'dragMove', x: 150, y: 120, dx: 140, dy: 110 }]));
  await act(async () => send([{ type: 'dragEnd', x: 150, y: 120 }]));

  // The zone is told it was left once the drop is over (that is what clears its highlight), after `onDrop`.
  expect(log).toEqual(['enter', 'over 150,50', 'over 150,80', 'over 150,120', 'drop c1', 'leave']);
});

test('moving out of the zone leaves it, and a drop outside any zone drops nothing', async () => {
  const log: string[] = [];
  let dragId = -1;
  let zoneId = -1;
  let ended: any = null;
  mockBinding('__glyx_getLayout', layoutFor);

  await render(
    React.createElement(React.Fragment, null,
      React.createElement(Draggable, { type: 'card', data: 'c1', onMount: (id: number) => { dragId = id; }, onDragEnd: (i: any) => { ended = i; } }),
      React.createElement(DropZone, {
        accepts: 'card',
        onMount: (id: number) => { zoneId = id; },
        onDragEnter: () => log.push('enter'),
        onDragOver: () => log.push('over'),
        onDragLeave: () => log.push('leave'),
        onDrop: () => log.push('drop'),
      }),
    ),
  );
  rects.set(dragId, { x: 0, y: 0, width: 50, height: 50 });
  rects.set(zoneId, { x: 100, y: 0, width: 200, height: 300 });

  await act(async () => send([{ type: 'dragStart', x: 10, y: 10 }]));
  await act(async () => send([{ type: 'dragMove', x: 150, y: 50, dx: 140, dy: 40 }]));
  await act(async () => send([{ type: 'dragMove', x: 20, y: 400, dx: 10, dy: 390 }]));
  await act(async () => send([{ type: 'dragEnd', x: 20, y: 400 }]));

  expect(log).toEqual(['enter', 'over', 'leave']);
  expect(ended.dropped).toBe(false);
});

// ── auto-scroll ──────────────────────────────────────────────────────────────

import { registerScrollView, unregisterScrollView } from '@glyx-dev/react';

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

test('holding the pointer at a scroll view\'s bottom edge scrolls it, and releasing stops it', async () => {
  const scrolls: number[] = [];
  const SCROLL_ID = 9001;
  let dragId = -1;
  mockBinding('__glyx_getLayout', layoutFor);
  registerScrollView(SCROLL_ID, { onScroll: (dy: number) => scrolls.push(dy) });
  try {
    await render(React.createElement(Draggable, { type: 'card', data: 'c1', onMount: (id: number) => { dragId = id; } }));
    rects.set(dragId, { x: 0, y: 0, width: 50, height: 50 });
    rects.set(SCROLL_ID, { x: 100, y: 0, width: 200, height: 400 });

    await act(async () => send([{ type: 'dragStart', x: 10, y: 10 }]));
    await act(async () => send([{ type: 'dragMove', x: 150, y: 200, dx: 140, dy: 190 }]));   // in the middle: nothing
    await wait(60);
    expect(scrolls.length).toBe(0);

    await act(async () => send([{ type: 'dragMove', x: 150, y: 398, dx: 140, dy: 388 }]));   // at the bottom edge
    await wait(120);
    expect(scrolls.length).toBeGreaterThan(1);
    expect(scrolls.every((d) => d > 0)).toBe(true);

    await act(async () => send([{ type: 'dragEnd', x: 150, y: 398 }]));
    const after = scrolls.length;
    await wait(80);
    expect(scrolls.length).toBe(after);                                                        // the timer is gone
  } finally {
    unregisterScrollView(SCROLL_ID);
  }
});

test('autoScroll={false} leaves the container alone', async () => {
  const scrolls: number[] = [];
  const SCROLL_ID = 9002;
  let dragId = -1;
  mockBinding('__glyx_getLayout', layoutFor);
  registerScrollView(SCROLL_ID, { onScroll: (dy: number) => scrolls.push(dy) });
  try {
    await render(React.createElement(Draggable, { type: 'card', autoScroll: false, onMount: (id: number) => { dragId = id; } }));
    rects.set(dragId, { x: 0, y: 0, width: 50, height: 50 });
    rects.set(SCROLL_ID, { x: 100, y: 0, width: 200, height: 400 });
    await act(async () => send([{ type: 'dragStart', x: 10, y: 10 }]));
    await act(async () => send([{ type: 'dragMove', x: 150, y: 398, dx: 140, dy: 388 }]));
    await wait(100);
    expect(scrolls.length).toBe(0);
    await act(async () => send([{ type: 'dragEnd', x: 150, y: 398 }]));
  } finally {
    unregisterScrollView(SCROLL_ID);
  }
});

// ── keyboard reordering ──────────────────────────────────────────────────────

import { setFocus } from '@glyx-dev/react';
import { SortableList } from './index.js';

async function mountList(onReorder: (from: number, to: number) => void, direction: 'vertical' | 'horizontal' = 'vertical') {
  const ids: number[] = [];
  const labels = ['Alpha', 'Beta', 'Gamma'];
  mockBinding('__glyx_getLayout', layoutFor);
  const view = await render(
    React.createElement(SortableList<string>, {
      items: labels,
      getKey: (s: string) => s,
      getLabel: (s: string) => s,
      direction,
      onReorder: (from: number, to: number) => onReorder(from, to),
      renderItem: (s: string) => React.createElement('text', null, s),
    }),
  );
  return { view, labels };
}

/** The accessible names of the three items, in order, as the native tree has them. */
function spokenLabels(): string[] {
  const out: string[] = [];
  for (const node of getNodeTree().values()) {
    if (node.props && node.props.role === 'listitem') out.push(String(node.props.ariaLabel));
  }
  return out;
}

function itemIds(): number[] {
  const out: number[] = [];
  for (const node of getNodeTree().values()) if (node.props && node.props.role === 'listitem') out.push(node.id);
  return out;
}

const key = (k: string) => send([{ type: 'keyInput', key: k, pressed: true }]);

test('a list item is a labelled, focusable list item, with its position', async () => {
  await mountList(() => {});
  expect(spokenLabels()).toEqual(['Alpha, 1 of 3', 'Beta, 2 of 3', 'Gamma, 3 of 3']);
  // Tab only visits what the runtime calls focusable, and a list item is not that by its role: the flag must be on the node.
  const items = [...getNodeTree().values()].filter((n) => n.props?.role === 'listitem');
  expect(items.length).toBe(3);
  expect(items.every((n) => n.props.focusable === true)).toBe(true);
});

test('Space, Down, Down, Space reorders once, on the drop, and says each step', async () => {
  const calls: Array<[number, number]> = [];
  await mountList((from, to) => calls.push([from, to]));
  const [first] = itemIds();
  rects.set(first, { x: 0, y: 0, width: 100, height: 40 });
  await act(async () => setFocus(first));

  await act(async () => key('Space'));
  expect(spokenLabels()[0]).toContain('Alpha, picked up, position 1 of 3');
  await act(async () => key('ArrowDown'));
  expect(spokenLabels()[0]).toBe('Alpha, position 2 of 3');
  await act(async () => key('ArrowDown'));
  expect(spokenLabels()[0]).toBe('Alpha, position 3 of 3');
  expect(calls).toEqual([]);                                   // nothing changes in the app's data until the drop

  await act(async () => key('Space'));
  expect(calls).toEqual([[0, 2]]);
  expect(spokenLabels()[0]).toBe('Alpha, dropped at position 3 of 3');
});

test('Escape puts the item back and reorders nothing', async () => {
  const calls: Array<[number, number]> = [];
  await mountList((from, to) => calls.push([from, to]));
  const [first] = itemIds();
  await act(async () => setFocus(first));
  await act(async () => key('Space'));
  await act(async () => key('ArrowDown'));
  await act(async () => key('Escape'));
  expect(calls).toEqual([]);
  expect(spokenLabels()[0]).toBe('Alpha, put back at position 1 of 3');
});

test('dropping where it started reorders nothing', async () => {
  const calls: Array<[number, number]> = [];
  await mountList((from, to) => calls.push([from, to]));
  const [first] = itemIds();
  await act(async () => setFocus(first));
  await act(async () => key('Space'));
  await act(async () => key('ArrowDown'));
  await act(async () => key('ArrowUp'));
  await act(async () => key('Space'));
  expect(calls).toEqual([]);
});

test('a horizontal list moves with Left and Right', async () => {
  const calls: Array<[number, number]> = [];
  await mountList((from, to) => calls.push([from, to]), 'horizontal');
  const ids = itemIds();
  await act(async () => setFocus(ids[2]));
  await act(async () => key('Space'));
  await act(async () => key('ArrowLeft'));
  await act(async () => key('Space'));
  expect(calls).toEqual([[2, 1]]);
});

test('keyboard drag reports lift, move, drop and cancel to the app, in order', async () => {
  const events: string[] = [];
  const reorders: Array<[number, number]> = [];
  mockBinding('__glyx_getLayout', layoutFor);
  await render(
    React.createElement(SortableList<string>, {
      items: ['Alpha', 'Beta', 'Gamma'],
      getKey: (s: string) => s,
      getLabel: (s: string) => s,
      onReorder: (from: number, to: number) => reorders.push([from, to]),
      onKeyboardDrag: (e) => events.push(`${e.type} ${e.item} ${e.from}>${e.to}${e.type === 'drop' ? (e.moved ? ' moved' : ' stayed') : ''}`),
      renderItem: (s: string) => React.createElement('text', null, s),
    }),
  );
  const [first] = itemIds();
  await act(async () => setFocus(first));

  // Picked up, moved twice, put back with Escape: nothing reordered.
  await act(async () => key('Space'));
  await act(async () => key('ArrowDown'));
  await act(async () => key('ArrowDown'));
  await act(async () => key('Escape'));
  // Picked up, moved once, dropped: reordered once.
  await act(async () => key('Space'));
  await act(async () => key('ArrowDown'));
  await act(async () => key('Space'));
  // Picked up and dropped where it was: reported, not reordered.
  await act(async () => key('Space'));
  await act(async () => key('Space'));

  expect(events).toEqual([
    'lift Alpha 0>0', 'move Alpha 0>1', 'move Alpha 0>2', 'cancel Alpha 0>0',
    'lift Alpha 0>0', 'move Alpha 0>1', 'drop Alpha 0>1 moved',
    'lift Alpha 0>0', 'drop Alpha 0>0 stayed',
  ]);
  expect(reorders).toEqual([[0, 1]]);
});

// ── Escape ───────────────────────────────────────────────────────────────────

test('Escape ends the drag at once: onDragEnd({ dropped: false }) fires then, not when the button is released, and only once', async () => {
  const log: string[] = [];
  let dragId = -1;
  let zoneId = -1;
  mockBinding('__glyx_getLayout', layoutFor);
  await render(
    React.createElement(React.Fragment, null,
      React.createElement(Draggable, {
        type: 'card', data: 'c1',
        onMount: (id: number) => { dragId = id; },
        onDragStart: () => log.push('start'),
        onDragStateChange: (on: boolean) => log.push(on ? 'state-on' : 'state-off'),
        onDragEnd: (i: { dropped: boolean }) => log.push(`end dropped=${i.dropped}`),
      }),
      React.createElement(DropZone, { accepts: 'card', onMount: (id: number) => { zoneId = id; }, onDrop: () => log.push('DROP') }),
    ),
  );
  rects.set(dragId, { x: 0, y: 0, width: 50, height: 50 });
  rects.set(zoneId, { x: 100, y: 0, width: 200, height: 300 });

  await act(async () => send([{ type: 'dragStart', x: 10, y: 10 }]));
  await act(async () => send([{ type: 'dragMove', x: 150, y: 100, dx: 140, dy: 90 }]));
  await act(async () => key('Escape'));
  // The drag is over now, with the button still down.
  expect(log).toEqual(['start', 'state-on', 'state-off', 'end dropped=false']);

  // More movement and then the release change nothing: no drop, no second end.
  await act(async () => send([{ type: 'dragMove', x: 160, y: 120, dx: 150, dy: 110 }]));
  await act(async () => send([{ type: 'dragEnd', x: 160, y: 120 }]));
  expect(log).toEqual(['start', 'state-on', 'state-off', 'end dropped=false']);

  // And the next drag works as usual.
  log.length = 0;
  await act(async () => send([{ type: 'dragStart', x: 10, y: 10 }]));
  await act(async () => send([{ type: 'dragMove', x: 150, y: 100, dx: 140, dy: 90 }]));
  await act(async () => send([{ type: 'dragEnd', x: 150, y: 100 }]));
  expect(log).toEqual(['start', 'state-on', 'DROP', 'state-off', 'end dropped=true']);
});
