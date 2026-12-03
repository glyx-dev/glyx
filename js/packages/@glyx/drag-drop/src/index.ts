// @glyx-dev/drag-drop — drag-and-drop primitives on native drag events.
//
//   import { Draggable, DropZone, SortableList, Board } from '@glyx-dev/drag-drop';
//   <Draggable data={item}> <Card/> </Draggable>
//   <DropZone onDrop={(data) => move(data)}> <Column/> </DropZone>
//   <SortableList items={items} getKey={...} onReorder={...} renderItem={...} />
//   <Board columns={columns} onMove={...} getKey={...} renderCard={...} />
//
// Drop targets are matched by hit-testing the pointer against each DropZone's
// live (clipped, on-screen) layout when the button goes up. SortableList and
// Board use the same primitives; they add an insertion index, a line where the
// item will land, a dimmed source item and a lifted copy that no longer takes
// layout space.

import React from 'react';
import { View, Text, Pressable, useDraggable, flattenStyle, addKeyListener, removeKeyListener, ScrollView, scrollViewEntries } from '@glyx-dev/react';
import type { GlyxLength, StyleProp } from '@glyx-dev/react';
import { AutoScroller } from './autoScroll.js';
import type { AutoScrollOptions } from './autoScroll.js';
import { keyboardDragStep, keyboardDragMessages } from './keyboardDrag.js';
import type { KeyboardDragState } from './keyboardDrag.js';

export { keyboardDragStep, keyboardDragMessages } from './keyboardDrag.js';
export type { KeyboardDragState, KeyboardDragAction } from './keyboardDrag.js';

export { AutoScroller, edgeSpeed, scrollTargetsAt } from './autoScroll.js';
export type { AutoScrollOptions } from './autoScroll.js';

const { useState, useRef, useCallback, useEffect, useImperativeHandle } = React;

/** Where and what was dropped. */
export interface DropInfo {
  x: number;
  y: number;
  type?: string;
  /** The data carried by the Draggable, so one callback can serve several kinds. */
  data?: unknown;
}

/** Called when a compatible drag enters, moves over, leaves or is dropped on a zone. */
export type DragHandler = (data: unknown, info: DropInfo) => void;

interface DropCallbacks {
  onDrop?: DragHandler;
  onDragEnter?: DragHandler;
  onDragOver?: DragHandler;
  onDragLeave?: DragHandler;
  accepts?: string | string[];
}

interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
  boxX: number;
  boxY: number;
  boxWidth: number;
  boxHeight: number;
}

interface ZoneEntry {
  /** The latest props, without re-registering (and without stale closures). */
  current: DropCallbacks;
  /** Set by DropZone; toggles its `activeStyle`. */
  setActive: (active: boolean) => void;
}

// nodeId → entry. The entry object is stable for the life of the native node.
const dropRegistry = new Map<number, ZoneEntry>();

function layoutOf(nodeId: number): Rect | null {
  if (typeof __glyx_getLayout === 'undefined') return null;
  try { return __glyx_getLayout(nodeId) as Rect; } catch { return null; }
}

function acceptsType(zone: DropCallbacks, type?: string) {
  return !zone.accepts
    || (Array.isArray(zone.accepts) ? zone.accepts.includes(type as string) : zone.accepts === type);
}

function zoneAt(x: number, y: number, type?: string) {
  // Reverse registration order: children and later siblings paint (and
  // hit-test) above earlier ones, so the last compatible zone wins.
  const entries = [...dropRegistry.entries()];
  for (let i = entries.length - 1; i >= 0; i--) {
    const [nodeId, zone] = entries[i];
    if (!acceptsType(zone.current, type)) continue;
    const r = layoutOf(nodeId);
    if (!r) continue;
    // `x/y/width/height` are clipped to the visible part; a zone half-scrolled
    // out of a column must not accept a drop on the hidden part.
    if (x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height) {
      return { nodeId, zone };
    }
  }
  return null;
}

export interface DropZoneProps extends DropCallbacks {
  children?: React.ReactNode;
  style?: StyleProp;
  /** Merged into `style` while a compatible drag is over the zone (highlight). */
  activeStyle?: StyleProp;
  width?: GlyxLength;
  height?: GlyxLength;
  /** The zone's native node id, for measuring it (SortableList's insertion line). */
  onMount?: (nodeId: number) => void;
}

export function DropZone({
  children, onDrop, onDragEnter, onDragOver, onDragLeave, accepts,
  style, activeStyle, width, height, onMount: externalOnMount,
}: DropZoneProps): React.ReactElement {
  const idRef = useRef<number | null>(null);
  const cbRef = useRef<DropCallbacks>({ onDrop, onDragEnter, onDragOver, onDragLeave, accepts });
  cbRef.current = { onDrop, onDragEnter, onDragOver, onDragLeave, accepts };
  // Every mounted DropZone counts as a visible drag target. `active` is set
  // only when a compatible drag enters; cleared on leave/drop, so hover work
  // stays idle when nothing is being dragged.
  const [active, setActive] = useState(false);
  const entryRef = useRef<ZoneEntry>({ current: cbRef.current, setActive: () => {} });
  entryRef.current.current = cbRef.current;
  entryRef.current.setActive = setActive;

  const onMount = useCallback((id: number) => {
    idRef.current = id;
    dropRegistry.set(id, entryRef.current);
    externalOnMount?.(id);
  }, [externalOnMount]);
  useEffect(() => () => { if (idRef.current !== null) dropRegistry.delete(idRef.current); }, []);

  const merged = active && activeStyle
    ? [style, activeStyle]
    : style;

  return React.createElement(
    View,
    { _glyxOnMount: onMount, width, height, style: merged },
    children,
  );
}

// The hover state lives on the stable entry object above, not on the props, so
// a render of DropZone does not replace it. `Draggable` calls this.
function setZoneActive(zone: ZoneEntry, active: boolean) {
  zone.setActive(active);
}

export interface DragPoint {
  x: number;
  y: number;
}

export interface DragEndInfo extends DropInfo {
  /** False when Escape cancelled the drag or the pointer was released without crossing the movement threshold. */
  dropped: boolean;
}

export interface DraggableProps {
  children?: React.ReactNode;
  /** What a DropZone receives in `onDrop`. */
  data?: unknown;
  /** Matched against a DropZone's `accepts`. */
  type?: string;
  style?: StyleProp;
  width?: GlyxLength;
  height?: GlyxLength;
  /** Ignore presses and drags (the item still renders). */
  disabled?: boolean;
  /** Lift the item with a transform while dragging (default true). Turn off when a parent draws its own drag preview. */
  lift?: boolean;
  /**
   * Scroll the container under the pointer when the pointer nears its edge during a drag (default true). A column scrolls up and down,
   * a board sideways; the innermost scrolling container on each axis wins. Pass options to change the band, the speed or how far past
   * the edge still counts, or `false` to turn it off.
   */
  autoScroll?: boolean | AutoScrollOptions;
  /**
   * Make the item reachable with Tab and let it handle keys, with an accessible name and a hint. The item is then a focusable list item
   * (a focus ring shows while it has the keyboard) that a screen reader announces again whenever `label` changes. SortableList uses
   * this for keyboard reordering.
   */
  keyboard?: { onKeyDown: (e: any) => void; label?: string; hint?: string };
  /** Called once the pointer has moved far enough to count as a drag. */
  onDragStart?: (info: DropInfo) => void;
  onDragMove?: (info: DropInfo) => void;
  /** Called after the drop (or a cancelled drag). */
  onDragEnd?: (info: DragEndInfo) => void;
  /** Called with true when a drag starts and false when it ends. */
  onDragStateChange?: (dragging: boolean) => void;
  /** The native node id, for measuring the dragged item (sortable lists). */
  onMount?: (nodeId: number) => void;
}

// Movement before a press becomes a drag, as in a browser. Without it a click
// on a card would already lift it and a text selection inside it would turn
// into a drag on the first pixel.
const DRAG_THRESHOLD = 4;

export function Draggable({
  children, data, type, style, width, height, disabled = false, lift = true, autoScroll = true, keyboard,
  onDragStart, onDragMove, onDragEnd, onDragStateChange, onMount: externalOnMount,
}: DraggableProps): React.ReactElement {
  const [offset, setOffset] = useState<{ dx: number; dy: number } | null>(null);
  const nodeIdRef = useRef<number | null>(null);
  const startRef = useRef<DragPoint | null>(null);
  const activeRef = useRef(false);
  const cancelledRef = useRef(false);
  // Escape ends the drag at once and tells the app so; the button is usually still down, and its release must not tell it a second time.
  const endReportedRef = useRef(false);
  const lastPointRef = useRef<DragPoint>({ x: 0, y: 0 });
  const hoveredRef = useRef<{ nodeId: number; zone: ZoneEntry } | null>(null);
  const dataRef = useRef(data);
  dataRef.current = data;
  const typeRef = useRef(type);
  typeRef.current = type;
  const disabledRef = useRef(disabled);
  disabledRef.current = disabled;
  const callbacksRef = useRef({ onDragStart, onDragMove, onDragEnd, onDragStateChange });
  callbacksRef.current = { onDragStart, onDragMove, onDragEnd, onDragStateChange };
  const autoScrollRef = useRef(autoScroll);
  autoScrollRef.current = autoScroll;
  const scrollerRef = useRef<AutoScroller | null>(null);

  const leaveHovered = () => {
    const hovered = hoveredRef.current;
    if (!hovered) return;
    setZoneActive(hovered.zone, false);
    const p = lastPointRef.current;
    hovered.zone.current.onDragLeave?.(dataRef.current, { x: p.x, y: p.y, type: typeRef.current, data: dataRef.current });
    hoveredRef.current = null;
  };

  const findHover = (x: number, y: number) => {
    lastPointRef.current = { x, y };
    const found = zoneAt(x, y, typeRef.current);
    const hovered = hoveredRef.current;
    const info = { x, y, type: typeRef.current, data: dataRef.current };
    if (found && found.nodeId === hovered?.nodeId) {
      // Still inside the same zone: every move is a dragover (a SortableList moves its insertion line on it).
      found.zone.current.onDragOver?.(dataRef.current, info);
      return found;
    }
    if (!found && !hovered) return found;
    leaveHovered();
    if (found) {
      hoveredRef.current = found;
      setZoneActive(found.zone, true);
      found.zone.current.onDragEnter?.(dataRef.current, info);
      found.zone.current.onDragOver?.(dataRef.current, info);
    }
    return found;
  };

  // Scrolls a container while the pointer is held near its edge; it runs a timer only then (see autoScroll.ts). After each step the
  // content under the pointer has changed, so the hovered zone is looked up again.
  const getScroller = () => {
    if (!scrollerRef.current) {
      const opts = autoScrollRef.current;
      scrollerRef.current = new AutoScroller({
        nodes: () => scrollViewEntries().map(([id, handlers]) => ({ id, handlers, rect: layoutOf(id) })),
        onScrolled: () => { const p = lastPointRef.current; findHover(p.x, p.y); },
        options: typeof opts === 'object' ? opts : undefined,
      });
    }
    return scrollerRef.current;
  };
  const stopScrolling = () => { scrollerRef.current?.stop(); scrollerRef.current = null; };

  const reset = () => {
    stopScrolling();
    activeRef.current = false;
    startRef.current = null;
    cancelledRef.current = false;
    endReportedRef.current = false;
    setOffset(null);
    leaveHovered();
  };

  const finish = (x: number, y: number) => {
    const wasActive = activeRef.current;
    const cancelled = cancelledRef.current;
    const alreadyReported = endReportedRef.current;
    let dropped = false;
    if (wasActive && !cancelled) {
      const found = zoneAt(x, y, typeRef.current);
      if (found) {
        found.zone.current.onDrop?.(dataRef.current, { x, y, type: typeRef.current, data: dataRef.current });
        dropped = true;
      }
    }
    reset();
    if (wasActive && !alreadyReported) {
      callbacksRef.current.onDragStateChange?.(false);
      callbacksRef.current.onDragEnd?.({ x, y, type: typeRef.current, data: dataRef.current, dropped });
    }
  };

  const dragMount = useDraggable({
    onDragStart: ({ x, y }: DragPoint) => {
      if (disabledRef.current) return;
      startRef.current = { x, y };
      activeRef.current = false;
      cancelledRef.current = false;
    },
    onDragMove: ({ x, y }: DragPoint) => {
      if (disabledRef.current || cancelledRef.current) return;
      const start = startRef.current;
      if (!start) return;
      const dx = x - start.x;
      const dy = y - start.y;
      if (!activeRef.current) {
        if (Math.hypot(dx, dy) < DRAG_THRESHOLD) return;
        activeRef.current = true;
        setOffset({ dx, dy });
        callbacksRef.current.onDragStart?.({ x, y, type: typeRef.current, data: dataRef.current });
        callbacksRef.current.onDragStateChange?.(true);
      } else {
        setOffset({ dx, dy });
      }
      findHover(x, y);
      if (autoScrollRef.current !== false) getScroller().update(x, y);
      callbacksRef.current.onDragMove?.({ x, y, type: typeRef.current, data: dataRef.current });
    },
    onDragEnd: ({ x, y }: DragPoint) => finish(x, y),
  });

  const onMount = useCallback((id: number) => {
    nodeIdRef.current = id;
    dragMount(id);
    externalOnMount?.(id);
  }, [dragMount, externalOnMount]);

  // Escape cancels: nothing is dropped and the item snaps back. The native
  // button may stay down; Draggable ignores moves until dragEnd resets it.
  useEffect(() => {
    if (!offset) return;
    const onKey = (ev: any) => {
      if (ev?.key !== 'Escape' && ev?.key !== 'Esc') return false;
      if (!activeRef.current) return false;
      cancelledRef.current = true;
      stopScrolling();
      setOffset(null);
      leaveHovered();
      // The drag is over now, not when the button comes up: a parent that draws something for the drag (the Board's floating card) removes
      // it in `onDragEnd`, so it must hear it here.
      endReportedRef.current = true;
      const p = lastPointRef.current;
      callbacksRef.current.onDragStateChange?.(false);
      callbacksRef.current.onDragEnd?.({ x: p.x, y: p.y, type: typeRef.current, data: dataRef.current, dropped: false });
      return true;
    };
    addKeyListener(onKey);
    return () => removeKeyListener(onKey);
  }, [offset]);

  // A Draggable that goes away mid-drag must not leave a timer scrolling.
  useEffect(() => () => { stopScrolling(); }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const base = flattenStyle(style) ?? {};
  const dragStyle = offset && lift
    ? {
        ...base,
        transform: `translate(${offset.dx}px, ${offset.dy}px)${base.transform ? ` ${base.transform}` : ''}`,
        opacity: 0.92,
        zIndex: 9999,
      }
    : style;

  if (keyboard) {
    // A Pressable gives the item a place in the Tab order, key events and the focus ring; `feedback: false` keeps it from dimming the card
    // on hover or press, and the drag itself still goes through the native drag hook above.
    return React.createElement(
      Pressable,
      {
        _glyxOnMount: onMount,
        feedback: false,
        disabled,
        width,
        height,
        style: dragStyle,
        role: 'listitem',
        // A list item is not focusable by role alone (only buttons, inputs and the like are): without this Tab skips the item and the
        // keyboard path cannot be reached.
        focusable: true,
        ariaLabel: keyboard.label,
        accessibilityHint: keyboard.hint,
        accessibilityLiveRegion: 'polite',
        onKeyDown: keyboard.onKeyDown,
      },
      children,
    );
  }

  return React.createElement(
    View,
    { _glyxOnMount: onMount, pressable: true, width, height, style: dragStyle },
    children,
  );
}

// ── Sortable lists ────────────────────────────────────────────────────────────

/** The marker SortableList/Board put on a Draggable's data. */
export interface SortableDragData<T = unknown> {
  __glyxSortable: true;
  listId: string;
  index: number;
  item: T;
}

function sortableData(data: unknown): data is SortableDragData {
  return Boolean(data && typeof data === 'object' && (data as any).__glyxSortable === true);
}

/** Insertion boundary (0…items.length) from a pointer and the item rects, top-to-bottom or left-to-right. */
export function insertionIndex(
  rects: ReadonlyArray<{ boxX: number; boxY: number; boxWidth: number; boxHeight: number }>,
  x: number,
  y: number,
  direction: 'vertical' | 'horizontal' = 'vertical',
): number {
  for (let i = 0; i < rects.length; i++) {
    const r = rects[i];
    const mid = direction === 'horizontal'
      ? r.boxX + r.boxWidth / 2
      : r.boxY + r.boxHeight / 2;
    const pointer = direction === 'horizontal' ? x : y;
    if (pointer < mid) return i;
  }
  return rects.length;
}

/**
 * `insertionIndex` for a long list without measuring every item: the items are in order, so the boundary is found by bisection, asking for
 * `log2(count)` rectangles (each one a native call) instead of all of them. `rectAt` returns null for an item that is not on screen; as soon
 * as one is met the search falls back to the plain scan, which skips such items as `rects()` always did.
 */
export function insertionIndexLazy(
  count: number,
  rectAt: (index: number) => { boxX: number; boxY: number; boxWidth: number; boxHeight: number } | null,
  x: number,
  y: number,
  direction: 'vertical' | 'horizontal' = 'vertical',
): number {
  const pointer = direction === 'horizontal' ? x : y;
  const mid = (r: { boxX: number; boxY: number; boxWidth: number; boxHeight: number }) =>
    direction === 'horizontal' ? r.boxX + r.boxWidth / 2 : r.boxY + r.boxHeight / 2;
  // The first index whose midpoint is below the pointer, among 0..count (count meaning "after the last").
  let lo = 0;
  let hi = count;
  while (lo < hi) {
    const m = (lo + hi) >> 1;
    const r = rectAt(m);
    if (!r) {
      const rects: { boxX: number; boxY: number; boxWidth: number; boxHeight: number }[] = [];
      for (let i = 0; i < count; i++) { const ri = rectAt(i); if (ri) rects.push(ri); }
      return insertionIndex(rects, x, y, direction);
    }
    if (pointer < mid(r)) hi = m; else lo = m + 1;
  }
  return lo;
}

/** The final index after removing `from` and inserting at boundary `insertAt` in the same list. */
export function dropIndex(from: number, insertAt: number, length: number): number {
  const before = Math.max(0, Math.min(length, insertAt));
  return from < before ? before - 1 : before;
}

/** A new array with `from` moved to final index `to`; returns a copy when unchanged. */
export function moveItem<T>(items: readonly T[], from: number, to: number): T[] {
  const next = items.slice();
  if (from < 0 || from >= next.length) return next;
  const clamped = Math.max(0, Math.min(next.length - 1, to));
  if (clamped === from) return next;
  const [item] = next.splice(from, 1);
  next.splice(clamped, 0, item);
  return next;
}

/**
 * What `SortableList.onKeyboardDrag` hears as an item is moved with the keyboard. `from` is where the item started, `to` where it would
 * land now (the final index, as `onReorder` takes it).
 *
 *  - `lift`: picked up (Space or Enter). `to === from`.
 *  - `move`: the landing place changed (arrow keys, Home, End). Nothing has changed in the app's data yet.
 *  - `drop`: put down. `moved` is false when it was dropped where it started; `onReorder` has been called when it is true.
 *  - `cancel`: put back (Escape or Tab). Nothing changed.
 */
export interface KeyboardDragEvent<T = unknown> {
  type: 'lift' | 'move' | 'drop' | 'cancel';
  item: T;
  from: number;
  to: number;
  /** `drop` only: whether the item ended up somewhere else (so `onReorder` was called). */
  moved?: boolean;
}

export interface SortableRenderState {
  dragging: boolean;
}

export interface SortableListProps<T> {
  items: readonly T[];
  getKey: (item: T, index: number) => string | number;
  renderItem: (item: T, index: number, state: SortableRenderState) => React.ReactNode;
  /** Reorder within this list. `to` is the final index in the shortened array. */
  onReorder?: (from: number, to: number, item: T) => void;
  /** An item dragged in from another list. `to` is its index in this list. */
  onTransfer?: (item: unknown, from: { listId?: string; index: number }, to: number) => void;
  /** A plain Draggable dropped on the list (data that is not from a SortableList). */
  onDrop?: DragHandler;
  /** Stable id used to tell a move inside the list from a transfer. */
  listId?: string;
  /** `type` of the Draggables and what the list accepts. Default `sortable-item`. */
  type?: string;
  accepts?: string | string[];
  direction?: 'vertical' | 'horizontal';
  gap?: number;
  style?: StyleProp;
  /** Merged into `style` while a compatible drag is over the list. */
  activeStyle?: StyleProp;
  itemStyle?: StyleProp;
  /** Shown in place of the items when `items` is empty. */
  empty?: React.ReactNode;
  /** Minimum height of the drop area, so an empty column can still receive a card. */
  minHeight?: GlyxLength;
  disabled?: boolean;
  /** Hide the insertion line (the active style still shows the target). */
  showIndicator?: boolean;
  /** Lift the item itself while dragging (default true). Board turns this off and draws one preview above the columns. */
  lift?: boolean;
  /** Scroll the container under the pointer when a drag nears its edge (default true); see `Draggable`. */
  autoScroll?: boolean | AutoScrollOptions;
  /**
   * Reorder with the keyboard (default true): Tab to an item, Space to pick it up, the arrow keys to move it, Space to drop it, Escape to
   * put it back. The insertion line shows where it will land and the screen reader is told each step. `onReorder` is called once, on the drop.
   */
  keyboard?: boolean;
  /** The accessible name of an item, for the screen reader and the keyboard messages. Default "Item 3". */
  getLabel?: (item: T, index: number) => string;
  /**
   * Called as an item is picked up, moved, dropped or put back with the keyboard (see `KeyboardDragEvent`). The pointer has its own
   * `onDragStart`, `onDragMove` and `onDragEnd`; `onReorder` is called for a drop from either.
   */
  onKeyboardDrag?: (event: KeyboardDragEvent<T>) => void;
  /** An item started dragging from this list, with the pointer position. */
  onDragStart?: (item: T, index: number, info: DropInfo) => void;
  /** The pointer moved while an item from this list is dragged. */
  onDragMove?: (item: T, index: number, info: DropInfo) => void;
  /** The drag ended (or Escape cancelled it); `dropped` says whether a zone took it. */
  onDragEnd?: (item: T, index: number, info: DragEndInfo) => void;
}

let sortableSeq = 0;

export function SortableList<T>({
  items, getKey, renderItem, onReorder, onTransfer, onDrop,
  listId: listIdProp, type = 'sortable-item', accepts,
  direction = 'vertical', gap = 8, style, activeStyle, itemStyle,
  empty = null, minHeight, disabled = false, showIndicator = true, lift = true, autoScroll = true,
  keyboard = true, getLabel, onKeyboardDrag,
  onDragStart, onDragMove, onDragEnd,
}: SortableListProps<T>): React.ReactElement {
  const listId = useRef(listIdProp ?? `sortable-${++sortableSeq}`).current;
  const [draggingKey, setDraggingKey] = useState<string | null>(null);
  const [indicator, setIndicator] = useState<{ top?: number; left?: number; width?: number; height?: number } | null>(null);
  const listNodeId = useRef<number | null>(null);
  const itemNodes = useRef<Map<string, number>>(new Map());
  const itemsRef = useRef(items);
  itemsRef.current = items;
  const getKeyRef = useRef(getKey);
  getKeyRef.current = getKey;
  const directionRef = useRef(direction);
  directionRef.current = direction;
  const gapRef = useRef(gap);
  gapRef.current = gap;
  const showIndicatorRef = useRef(showIndicator);
  showIndicatorRef.current = showIndicator;
  // Keyboard reordering: the item picked up (by key) and where it will land, and the last thing said about an item once it was put down.
  const [kb, setKb] = useState<(KeyboardDragState & { key: string; moved: boolean }) | null>(null);
  const [kbNote, setKbNote] = useState<{ key: string; text: string } | null>(null);
  const kbRef = useRef(kb);
  kbRef.current = kb;
  const onReorderRef = useRef(onReorder);
  onReorderRef.current = onReorder;
  const onKeyboardDragRef = useRef(onKeyboardDrag);
  onKeyboardDragRef.current = onKeyboardDrag;

  const keyFor = useCallback((item: T, index: number) => String(getKeyRef.current(item, index)), []);

  // Clear registrations for items no longer rendered. (Draggable has no
  // unmount hook; dropping by key here is enough because ids are never reused.)
  useEffect(() => {
    const live = new Set(items.map((item, i) => keyFor(item, i)));
    for (const key of [...itemNodes.current.keys()]) if (!live.has(key)) itemNodes.current.delete(key);
    // An item picked up by keyboard that is no longer in the list (removed while held) is simply let go.
    if (kbRef.current && !live.has(kbRef.current.key)) { setKb(null); setDraggingKey(null); setIndicator(null); lastAt.current = null; }
  }, [items, keyFor]);

  const rects = useCallback(() => {
    const out: Rect[] = [];
    for (let i = 0; i < itemsRef.current.length; i++) {
      const id = itemNodes.current.get(keyFor(itemsRef.current[i], i));
      if (id == null) continue;
      const r = layoutOf(id);
      if (r) out.push(r);
    }
    return out;
  }, [keyFor]);

  // Where the indicator was last put (the boundary and the list's length). A pointer that moves within the same gap changes nothing on
  // screen, so it must not cost a render of the whole list (every `renderItem`), nor the measuring of every item, on each of its moves.
  const lastAt = useRef<{ at: number; n: number } | null>(null);

  const updateIndicator = useCallback((x: number, y: number) => {
    if (!showIndicatorRef.current) { setIndicator(null); return; }
    const listIdNode = listNodeId.current;
    const list = listIdNode != null ? layoutOf(listIdNode) : null;
    const n = itemsRef.current.length;
    const rectAt = (i: number) => {
      const id = itemNodes.current.get(keyFor(itemsRef.current[i], i));
      return id == null ? null : layoutOf(id);
    };
    if (!list || n === 0) { lastAt.current = null; setIndicator(null); return; }
    const at = insertionIndexLazy(n, rectAt, x, y, directionRef.current);
    placeIndicator(at);
  }, [rects]);

  // The insertion line at boundary `at` (0 = before the first item, n = after the last): by pointer, or by the keyboard's target.
  function placeIndicator(at: number) {
    const listIdNode = listNodeId.current;
    const list = listIdNode != null ? layoutOf(listIdNode) : null;
    const n = itemsRef.current.length;
    if (!list || n === 0) { lastAt.current = null; setIndicator(null); return; }
    if (lastAt.current && lastAt.current.at === at && lastAt.current.n === n) return;
    lastAt.current = { at, n };
    const rectAt = (i: number) => {
      const id = itemNodes.current.get(keyFor(itemsRef.current[i], i));
      return id == null ? null : layoutOf(id);
    };
    // Only the neighbours of the boundary are needed to place the line.
    const before = at > 0 ? rectAt(at - 1) : null;
    const after = at < n ? rectAt(at) : null;
    const horizontal = directionRef.current === 'horizontal';
    const edge = after ?? before;
    if (!edge) { setIndicator(null); return; }
    if (horizontal) {
      const left = (after ? edge.boxX - gapRef.current / 2 : edge.boxX + edge.boxWidth + gapRef.current / 2) - list.boxX;
      setIndicator({ left, top: 0, width: 2, height: list.boxHeight });
    } else {
      const top = (after ? edge.boxY - gapRef.current / 2 : edge.boxY + edge.boxHeight + gapRef.current / 2) - list.boxY;
      setIndicator({ top, left: 0, width: list.boxWidth, height: 2 });
    }
  }

  const handleDrop = useCallback((data: unknown, info: DropInfo) => {
    setIndicator(null);
    lastAt.current = null;
    if (!sortableData(data)) { onDrop?.(data, info); return; }
    const rs = rects();
    const at = insertionIndex(rs, info.x, info.y, directionRef.current);
    if (data.listId === listId) {
      const to = dropIndex(data.index, at, itemsRef.current.length);
      if (to !== data.index) onReorder?.(data.index, to, data.item as T);
    } else {
      onTransfer?.(data.item, { listId: data.listId, index: data.index }, at);
    }
  }, [listId, onDrop, onReorder, onTransfer, rects]);

  const onItemDrag = useCallback((key: string, active: boolean) => {
    setDraggingKey(active ? key : null);
    if (active) { setKb(null); setKbNote(null); }   // a pointer drag starting ends a keyboard one
    if (!active) { setIndicator(null); lastAt.current = null; }
  }, []);

  // One key on an item. The state machine decides (keyboardDrag.ts); this applies it: the line, the dimmed item, the message, the drop.
  const handleItemKey = (e: any, item: T, index: number, key: string) => {
    const cur = kbRef.current && kbRef.current.key === key ? kbRef.current : null;
    const n = itemsRef.current.length;
    const result = keyboardDragStep(cur ? { from: cur.from, to: cur.to } : null, String(e?.key), index, n, directionRef.current);
    if (result.handled) e?.preventDefault?.();
    const a = result.action;
    const label = getLabel?.(item, index) ?? `Item ${index + 1}`;
    switch (a.type) {
      case 'lift':
        setKb({ key, from: a.state.from, to: a.state.to, moved: false });
        setKbNote(null);
        setDraggingKey(key);
        onKeyboardDragRef.current?.({ type: 'lift', item, from: a.state.from, to: a.state.to });
        break;
      case 'move':
        setKb({ key, from: a.state.from, to: a.state.to, moved: true });
        // The boundary the item will land at: after the item it moves past going down, before it going up.
        placeIndicator(a.state.to > a.state.from ? a.state.to + 1 : a.state.to);
        onKeyboardDragRef.current?.({ type: 'move', item, from: a.state.from, to: a.state.to });
        break;
      case 'drop':
        setKb(null);
        setDraggingKey(null);
        setIndicator(null);
        lastAt.current = null;
        if (a.to !== a.from) onReorderRef.current?.(a.from, a.to, item);
        setKbNote({ key, text: keyboardDragMessages.dropped({ label, position: a.to + 1, count: n }) });
        onKeyboardDragRef.current?.({ type: 'drop', item, from: a.from, to: a.to, moved: a.to !== a.from });
        break;
      case 'cancel':
        if (kbRef.current) {
          const from = kbRef.current.from;
          setKb(null);
          setDraggingKey(null);
          setIndicator(null);
          lastAt.current = null;
          setKbNote({ key, text: keyboardDragMessages.cancelled({ label, position: from + 1, count: n }) });
          onKeyboardDragRef.current?.({ type: 'cancel', item, from, to: from });
        }
        break;
      default:
        break;
    }
  };

  const children = items.length === 0 && empty
    ? empty
    : items.map((item, index) => {
        const key = keyFor(item, index);
        const data: SortableDragData<T> = { __glyxSortable: true, listId, index, item };
        const label = getLabel?.(item, index) ?? `Item ${index + 1}`;
        const here = kb && kb.key === key ? kb : null;
        const spoken = here
          ? (here.moved ? keyboardDragMessages.moved : keyboardDragMessages.lifted)({ label, position: here.to + 1, count: items.length })
          : kbNote && kbNote.key === key
            ? kbNote.text
            : keyboardDragMessages.idle({ label, position: index + 1, count: items.length });
        return React.createElement(
          Draggable,
          {
            key,
            type,
            data,
            disabled,
            lift,
            autoScroll,
            keyboard: keyboard && !disabled
              ? { onKeyDown: (e: any) => handleItemKey(e, item, index, key), label: spoken, hint: keyboardDragMessages.idleHint }
              : undefined,
            style: [{ marginBottom: direction === 'vertical' ? gap : 0, marginRight: direction === 'horizontal' ? gap : 0 }, itemStyle],
            onMount: (id: number) => itemNodes.current.set(key, id),
            onDragStart: (info: DropInfo) => onDragStart?.(item, index, info),
            onDragMove: (info: DropInfo) => onDragMove?.(item, index, info),
            onDragEnd: (info: DragEndInfo) => onDragEnd?.(item, index, info),
            onDragStateChange: (active: boolean) => onItemDrag(key, active),
          },
          renderItem(item, index, { dragging: draggingKey === key }),
        );
      });

  const baseStyle = {
    position: 'relative' as const,
    flexDirection: direction === 'horizontal' ? ('row' as const) : ('column' as const),
    minHeight,
    ...flattenStyle(style),
  };

  return React.createElement(
    DropZone,
    {
      accepts: accepts ?? type,
      style: baseStyle,
      activeStyle,
      onMount: (id: number) => { listNodeId.current = id; },
      onDragEnter: (_data: unknown, info: DropInfo) => { if (sortableData(_data)) updateIndicator(info.x, info.y); },
      onDragOver:  (_data: unknown, info: DropInfo) => { if (sortableData(_data)) updateIndicator(info.x, info.y); },
      onDragLeave: () => { lastAt.current = null; setIndicator(null); },
      onDrop: handleDrop,
    },
    children,
    indicator && showIndicator
      ? React.createElement(View, {
          pointerEvents: 'none',
          style: {
            position: 'absolute',
            ...indicator,
            backgroundColor: '#5c6bc0',
            borderRadius: 1,
            zIndex: 1000,
          },
        })
      : null,
  );
}

// ── Board ─────────────────────────────────────────────────────────────────────

export interface BoardColumn<T> {
  /** Stable id; also the SortableList id used for moves between columns. */
  id: string;
  title?: React.ReactNode;
  items: readonly T[];
  /** Accent for the column's top border. */
  color?: string;
}

export interface BoardMove<T> {
  item: T;
  from: { column: string; index: number };
  to: { column: string; index: number };
}

export interface BoardRenderState {
  columnId: string;
  index: number;
  dragging: boolean;
}

export interface BoardProps<T> {
  columns: readonly BoardColumn<T>[];
  getKey: (item: T, index: number) => string | number;
  renderCard: (item: T, state: BoardRenderState) => React.ReactNode;
  /** Move one card, within a column or across columns. Apply it to your own state. */
  onMove?: (move: BoardMove<T>) => void;
  /** Fixed column width (default 280). */
  columnWidth?: number;
  /** Space between columns, and between cards in a column (default 12 / 8). */
  gap?: number;
  cardGap?: number;
  style?: StyleProp;
  columnStyle?: StyleProp;
  cardStyle?: StyleProp;
  /** Added under each column's cards; e.g. an "Add card" button. */
  renderColumnFooter?: (column: BoardColumn<T>) => React.ReactNode;
  /** Shown in place of the cards of an empty column. */
  renderEmpty?: (column: BoardColumn<T>) => React.ReactNode;
  /** Draws the card that follows the pointer above the columns. Defaults to `renderCard` with `dragging: false`. */
  renderDragPreview?: (item: T, state: BoardRenderState) => React.ReactNode;
  disabled?: boolean;
  /** Hide the insertion line while dragging. */
  showIndicator?: boolean;
  /** Horizontal scrolling for many columns (default true); needs a bounded width. */
  scrollable?: boolean;
  /** Scroll the board sideways, and a long column up and down, when a drag nears an edge (default true); see `Draggable`. */
  autoScroll?: boolean | AutoScrollOptions;
  /** Reorder cards inside a column with the keyboard (default true); see `SortableList`. Moving a card to another column is by pointer. */
  keyboard?: boolean;
  /** The accessible name of a card, for the screen reader. Default "Item 3". */
  getCardLabel?: (item: T, column: BoardColumn<T>) => string;
  /** A card picked up, moved, dropped or put back with the keyboard, with the column it is in (see `KeyboardDragEvent`). */
  onCardKeyboardDrag?: (event: KeyboardDragEvent<T> & { column: string }) => void;
  height?: GlyxLength;
}

export function Board<T>({
  columns, getKey, renderCard, onMove,
  columnWidth = 280, gap = 12, cardGap = 8,
  style, columnStyle, cardStyle,
  renderColumnFooter, renderEmpty, renderDragPreview, disabled = false, showIndicator = true,
  scrollable = true, autoScroll = true, keyboard = true, getCardLabel, onCardKeyboardDrag, height,
}: BoardProps<T>): React.ReactElement {
  const boardNodeId = useRef<number | null>(null);
  const overlayRef = useRef<DragOverlayHandle | null>(null);
  const [drag, setDrag] = useState<{ item: T; columnId: string; index: number; x: number; y: number } | null>(null);

  const move = (item: T, fromColumn: string, fromIndex: number, toColumn: string, toIndex: number) => {
    if (fromColumn === toColumn && fromIndex === toIndex) return;
    onMove?.({ item, from: { column: fromColumn, index: fromIndex }, to: { column: toColumn, index: toIndex } });
  };

  const cols = columns.map((column) => {
    const list = React.createElement(
      SortableList<T>,
      {
        key: column.id,
        listId: column.id,
        items: column.items,
        getKey,
        disabled,
        lift: false,
        autoScroll,
        keyboard,
        getLabel: getCardLabel ? (item: T) => getCardLabel(item, column) : undefined,
        onKeyboardDrag: onCardKeyboardDrag ? (e: KeyboardDragEvent<T>) => onCardKeyboardDrag({ ...e, column: column.id }) : undefined,
        gap: cardGap,
        showIndicator,
        minHeight: 120,
        style: { flexGrow: 1 },
        itemStyle: cardStyle,
        empty: renderEmpty?.(column) ?? null,
        renderItem: (item: T, index: number, state: SortableRenderState) =>
          renderCard(item, { columnId: column.id, index, dragging: state.dragging }),
        onDragStart: (item: T, index: number, info: DropInfo) => {
          setDrag({ item, columnId: column.id, index, x: info.x, y: info.y });
          overlayRef.current?.move(info.x, info.y);
        },
        onDragMove: (_item: T, _index: number, info: DropInfo) => {
          overlayRef.current?.move(info.x, info.y);
        },
        onDragEnd: () => setDrag(null),
        onReorder: (from: number, to: number, item: T) => move(item, column.id, from, column.id, to),
        onTransfer: (item: unknown, from: { listId?: string; index: number }, to: number) => {
          if (from.listId) move(item as T, from.listId, from.index, column.id, to);
        },
      },
    );

    return React.createElement(
      View,
      {
        key: column.id,
        style: [
          {
            width: columnWidth,
            flexShrink: 0,
            height: '100%',
            backgroundColor: '#171722',
            borderRadius: 10,
            borderWidth: 1,
            borderColor: '#2a2a3a',
            borderTopWidth: 3,
            borderTopColor: column.color ?? '#5c6bc0',
            padding: 10,
            gap: 8,
          },
          columnStyle,
        ],
      },
      React.createElement(
        View,
        { style: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingHorizontal: 2 } },
        typeof column.title === 'string'
          ? React.createElement(Text, { style: { fontSize: 14, fontWeight: 'bold', color: '#e6e6f0' } }, column.title)
          : column.title,
        React.createElement(Text, { style: { fontSize: 12, color: '#8c8caa' } }, String(column.items.length)),
      ),
      // A vertical ScrollView gives a long column its own scrollbar; drag
      // hit-testing uses the visible (clipped) rect, so a card below the fold
      // cannot be dropped on while it is out of view.
      React.createElement(
        ScrollView,
        { style: { flexGrow: 1, flexShrink: 1 }, showScrollbar: true },
        list,
      ),
      renderColumnFooter?.(column) ?? null,
    );
  });

  const row = React.createElement(
    View,
    {
      style: [
        {
          flexDirection: 'row',
          alignItems: 'stretch',
          gap,
          height: height ?? '100%',
          ...(scrollable ? { minWidth: columns.length * (columnWidth + gap) } : null),
        },
        style,
      ],
    },
    cols,
  );

  const content = scrollable
    ? React.createElement(ScrollView, { horizontal: true, style: { flex: 1 }, height }, row)
    : row;

  return React.createElement(
    View,
    {
      _glyxOnMount: (id: number) => { boardNodeId.current = id; },
      style: { flex: 1, position: 'relative', height },
    },
    content,
    drag
      ? React.createElement(BoardDragOverlay, {
          ref: overlayRef,
          item: drag.item,
          columnId: drag.columnId,
          index: drag.index,
          width: Math.max(80, columnWidth - 20),
          originRef: boardNodeId,
          initial: { x: drag.x, y: drag.y },
          render: (item: unknown, state: BoardRenderState) =>
            (renderDragPreview ?? renderCard)(item as T, state),
        })
      : null,
  );
}

// ── The board's drag preview ─────────────────────────────────────────────────

interface DragOverlayHandle {
  move(x: number, y: number): void;
}

interface DragOverlayProps {
  item: unknown;
  columnId: string;
  index: number;
  width: number;
  originRef: React.MutableRefObject<number | null>;
  initial: { x: number; y: number };
  render: (item: unknown, state: BoardRenderState) => React.ReactNode;
}

// One card above every column, outside their ScrollViews. The source card stays
// in place (dimmed) as the placeholder; this layer follows the pointer. It has
// its own position state, so a pointer move re-renders one small node rather
// than the whole board.
const BoardDragOverlay = React.forwardRef<DragOverlayHandle, DragOverlayProps>(
  function BoardDragOverlay({ item, columnId, index, width, originRef, initial, render }, ref) {
    const [pos, setPos] = useState<{ x: number; y: number } | null>(null);

    const move = useCallback((x: number, y: number) => {
      const origin = originRef.current != null ? layoutOf(originRef.current) : null;
      const ox = origin?.boxX ?? 0;
      const oy = origin?.boxY ?? 0;
      setPos({ x: x - ox - width / 2, y: y - oy - 26 });
    }, [originRef, width]);

    useImperativeHandle(ref, () => ({ move }), [move]);
    useEffect(() => { move(initial.x, initial.y); }, [move, initial.x, initial.y]);

    return React.createElement(
      View,
      {
        pointerEvents: 'none',
        style: {
          position: 'absolute',
          left: pos?.x ?? -10000,
          top: pos?.y ?? -10000,
          width,
          zIndex: 10000,
          opacity: 0.97,
          boxShadow: '0 14px 34px rgba(0,0,0,0.45)',
        },
      },
      render(item, { columnId, index, dragging: false }),
    );
  },
);
