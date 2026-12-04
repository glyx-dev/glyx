import { test, expect } from 'bun:test';
import { keyboardDragStep, keyboardDragMessages } from './keyboardDrag.js';

test('Space, Enter and the keypad Enter pick an item up; other keys are left alone', () => {
  for (const key of ['Space', ' ', 'Enter', 'NumpadEnter']) {
    const r = keyboardDragStep(null, key, 2, 5);
    expect(r.handled).toBe(true);
    expect(r.action).toEqual({ type: 'lift', state: { from: 2, to: 2 } });
  }
  expect(keyboardDragStep(null, 'ArrowDown', 2, 5).handled).toBe(false);
  expect(keyboardDragStep(null, 'a', 2, 5).handled).toBe(false);
  expect(keyboardDragStep(null, 'Space', 0, 0).handled).toBe(false);          // nothing to pick up
});

test('arrows move the landing place one step, and stop at the ends', () => {
  let s = { from: 1, to: 1 };
  const step = (key: string) => {
    const r = keyboardDragStep(s, key, 1, 4);
    if (r.action.type === 'move') s = r.action.state;
    return r;
  };
  step('ArrowDown'); expect(s.to).toBe(2);
  step('ArrowDown'); expect(s.to).toBe(3);
  const atEnd = step('ArrowDown');
  expect(s.to).toBe(3);
  expect(atEnd.action.type).toBe('none');
  expect(atEnd.handled).toBe(true);
  step('ArrowUp'); step('ArrowUp'); step('ArrowUp');
  expect(s.to).toBe(0);
  expect(step('ArrowUp').action.type).toBe('none');
  expect(s.from).toBe(1);                                                      // where it started never changes
});

test('Home and End jump to the ends', () => {
  const s = { from: 2, to: 2 };
  expect(keyboardDragStep(s, 'Home', 2, 6).action).toEqual({ type: 'move', state: { from: 2, to: 0 } });
  expect(keyboardDragStep(s, 'End', 2, 6).action).toEqual({ type: 'move', state: { from: 2, to: 5 } });
});

test('a horizontal list is moved with Left and Right, and ignores Up and Down', () => {
  const s = { from: 1, to: 1 };
  expect(keyboardDragStep(s, 'ArrowRight', 1, 4, 'horizontal').action).toEqual({ type: 'move', state: { from: 1, to: 2 } });
  expect(keyboardDragStep(s, 'ArrowLeft', 1, 4, 'horizontal').action).toEqual({ type: 'move', state: { from: 1, to: 0 } });
  const down = keyboardDragStep(s, 'ArrowDown', 1, 4, 'horizontal');
  expect(down.handled).toBe(true);                                             // swallowed: it must not scroll the page under a held item
  expect(down.action.type).toBe('none');
});

test('Space or Enter drops where the item was moved to; Escape puts it back', () => {
  const s = { from: 0, to: 3 };
  expect(keyboardDragStep(s, 'Space', 0, 5).action).toEqual({ type: 'drop', from: 0, to: 3 });
  expect(keyboardDragStep(s, 'Enter', 0, 5).action).toEqual({ type: 'drop', from: 0, to: 3 });
  expect(keyboardDragStep(s, 'Escape', 0, 5)).toEqual({ handled: true, action: { type: 'cancel' } });
});

test('Tab cancels the drag without being swallowed, so focus can still move', () => {
  const r = keyboardDragStep({ from: 0, to: 2 }, 'Tab', 0, 5);
  expect(r.handled).toBe(false);
  expect(r.action.type).toBe('cancel');
});

test('a list that shrank under a lifted item cannot move it past the end', () => {
  const r = keyboardDragStep({ from: 4, to: 4 }, 'ArrowDown', 4, 2);
  expect(r.action).toEqual({ type: 'move', state: { from: 4, to: 1 } });
});

test('the messages say the position as a person counts it', () => {
  const m = { label: 'Write the report', position: 3, count: 5 };
  expect(keyboardDragMessages.idle(m)).toBe('Write the report, 3 of 5');
  expect(keyboardDragMessages.lifted(m)).toContain('picked up, position 3 of 5');
  expect(keyboardDragMessages.moved(m)).toBe('Write the report, position 3 of 5');
  expect(keyboardDragMessages.dropped(m)).toBe('Write the report, dropped at position 3 of 5');
  expect(keyboardDragMessages.cancelled(m)).toContain('put back');
});
