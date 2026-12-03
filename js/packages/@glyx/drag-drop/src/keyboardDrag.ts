// Keyboard reordering for a sortable list, as a small state machine with no React and no native calls in it.
//
//   Space or Enter on a focused item   picks it up
//   Arrow keys (Up/Down, or Left/Right in a horizontal list), Home, End   move the place where it will land
//   Space or Enter                     drops it there
//   Escape                             puts it back
//
// The list shows the same insertion line it shows for the pointer, and says what is happening through the item's accessible label
// (`describeKeyboardDrag`), which the screen reader announces when it changes. Nothing is changed in the app's data until the drop.

export interface KeyboardDragState {
  /** The index the item had when it was picked up. */
  from: number;
  /** The index it will have after the drop (the final index in the shortened array, as `onReorder` takes it). */
  to: number;
}

export type KeyboardDragAction =
  | { type: 'none' }
  | { type: 'lift'; state: KeyboardDragState }
  | { type: 'move'; state: KeyboardDragState }
  | { type: 'drop'; from: number; to: number }
  | { type: 'cancel' };

export interface KeyboardDragResult {
  /** The key was ours: the caller should call `preventDefault` so Pressable does not also treat Enter or Space as a press. */
  handled: boolean;
  action: KeyboardDragAction;
}

const NOT_HANDLED: KeyboardDragResult = { handled: false, action: { type: 'none' } };

/** `Enter`, the numeric keypad's, and the space bar under either name the runtime uses. */
function isActivate(key: string): boolean {
  return key === 'Enter' || key === 'NumpadEnter' || key === ' ' || key === 'Space';
}

/**
 * One key press. `state` is null while nothing is picked up. `index` is the focused item's index, `count` the number of items.
 * In a lifted state a key that means nothing here (Tab, a letter) is not handled, so focus can still move: `cancel` is reported for Tab
 * so the item is put back instead of staying picked up behind the user's back.
 */
export function keyboardDragStep(
  state: KeyboardDragState | null,
  key: string,
  index: number,
  count: number,
  direction: 'vertical' | 'horizontal' = 'vertical',
): KeyboardDragResult {
  const forward = direction === 'horizontal' ? 'ArrowRight' : 'ArrowDown';
  const backward = direction === 'horizontal' ? 'ArrowLeft' : 'ArrowUp';

  if (!state) {
    if (!isActivate(key) || count < 1 || index < 0 || index >= count) return NOT_HANDLED;
    return { handled: true, action: { type: 'lift', state: { from: index, to: index } } };
  }

  const last = count - 1;
  const clamp = (n: number) => Math.max(0, Math.min(last, n));
  const moveTo = (to: number): KeyboardDragResult => {
    const next = clamp(to);
    return { handled: true, action: next === state.to ? { type: 'none' } : { type: 'move', state: { from: state.from, to: next } } };
  };

  if (key === forward) return moveTo(state.to + 1);
  if (key === backward) return moveTo(state.to - 1);
  if (key === 'Home') return moveTo(0);
  if (key === 'End') return moveTo(last);
  if (isActivate(key)) return { handled: true, action: { type: 'drop', from: state.from, to: state.to } };
  if (key === 'Escape' || key === 'Esc') return { handled: true, action: { type: 'cancel' } };
  // The other axis's arrows do nothing in a lone list, but are not left to scroll the page under a held item.
  if (key === 'ArrowUp' || key === 'ArrowDown' || key === 'ArrowLeft' || key === 'ArrowRight') return { handled: true, action: { type: 'none' } };
  if (key === 'Tab') return { handled: false, action: { type: 'cancel' } };
  return NOT_HANDLED;
}

export interface KeyboardDragMessages {
  /** The item's accessible name when nothing is happening to it, e.g. "Write the report". */
  label: string;
  position: number;
  count: number;
}

/** What the screen reader should say about an item in each state. Positions are 1-based, as people count. */
export const keyboardDragMessages = {
  idle: ({ label, position, count }: KeyboardDragMessages) => `${label}, ${position} of ${count}`,
  idleHint: 'Press Space to pick up, then the arrow keys to move it, and Space to drop it.',
  lifted: ({ label, position, count }: KeyboardDragMessages) =>
    `${label}, picked up, position ${position} of ${count}. Arrow keys move it, Space drops it, Escape cancels.`,
  moved: ({ label, position, count }: KeyboardDragMessages) => `${label}, position ${position} of ${count}`,
  dropped: ({ label, position, count }: KeyboardDragMessages) => `${label}, dropped at position ${position} of ${count}`,
  cancelled: ({ label, position, count }: KeyboardDragMessages) => `${label}, put back at position ${position} of ${count}`,
};
