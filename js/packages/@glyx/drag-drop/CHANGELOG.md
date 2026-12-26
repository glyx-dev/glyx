# Changelog

## [Unreleased]

## [0.2.3] - 2026-12-26

- No changes in this package; released alongside Glyx 0.2.3.

## [0.2.2] - 2026-12-04

- No changes in this package; released alongside Glyx 0.2.2.

## [0.2.1] - 2026-12-04

### Added
- **`onKeyboardDrag` on `SortableList` (and `onCardKeyboardDrag` on `Board`, with the column): hear a keyboard drag.** Called with `{ type: 'lift' | 'move' | 'drop' | 'cancel', item, from, to, moved? }`. The pointer already had `onDragStart`, `onDragMove` and `onDragEnd`; a keyboard pick-up, move or cancel had no hook, only the drop (through `onReorder`). There is still no hook for auto-scroll steps. 1 test.
- **Auto-scroll while dragging.** When the pointer nears the edge of a scrolling container (a band of 48 px, or a third of a small one), the container scrolls, faster the closer the pointer is to the edge and at full speed (900 px/s) at it or up to 64 px past it. A column scrolls up and down, a board sideways, and where scrolling containers are nested on one axis the innermost wins. After each step the item under the pointer is looked up again, so the insertion line follows the content. A timer runs only while the pointer is in a band. `autoScroll` on `Draggable`, `SortableList` and `Board` (default on; `false` or `{ edge, maxSpeed, overshoot }`); `edgeSpeed`, `scrollTargetsAt` and `AutoScroller` are exported. Needs the new `scrollViewEntries()` from `@glyx-dev/react`. 12 tests on the arithmetic and the timer, 2 through a real drag.
- **Keyboard reordering for `SortableList` and `Board` columns.** Tab to an item, Space or Enter picks it up, the arrow keys (Left and Right in a horizontal list), Home and End move it, Space or Enter drops it, Escape puts it back. The insertion line shows the target, `onReorder` is called once on the drop, and each item's accessible name tells the screen reader the position at every step (`getLabel` / `getCardLabel` name the items). `keyboard={false}` turns it off. `Draggable` takes a `keyboard` prop for the same on your own items, and `keyboardDragStep` (a state machine with no React in it) is exported. 8 tests on the state machine and 5 through real key events. Moving a card to another column is still by pointer, and the announcements are untested with a real screen reader.

### Fixed
- **After Escape the dragged card stayed on screen until the mouse button was released.** Escape told the parent the drag state was off but only called `onDragEnd` when the button came up, and `Board` removes its floating card (and the insertion line) in `onDragEnd`. A cancelled drag now ends at once: `onDragEnd({ dropped: false })` is called at Escape, and the release afterwards stays silent (no second call, no drop). The documented behaviour ("called after the drop, or a cancelled drag") was always this; the code was late. Found by running the kanban demo; checked there with the button held: the card and line disappear at Escape. 1 test through real drag and key events.
- **Tab skipped the items, so keyboard reordering could not be reached.** Found by running the kanban demo: a list item is not focusable by its role, and the keyboard-enabled `Draggable` did not say `focusable: true`. (The tests had focused the item directly, which bypassed Tab.) Checked in the running demo: Tab reaches a card and shows a focus ring, Space picks it up, an arrow key moves the insertion line, Space drops it and the focus stays on the moved card. A test now checks the flag.
- **`onDragOver` was never called.** `DropZone` declared it and the changelog described it, but `Draggable` only called `onDragEnter` and `onDragLeave`, so a `SortableList`'s insertion line was placed when the pointer entered the list and did not follow it afterwards. A drag now calls `onDragOver` on every move inside a zone, the first included, after `onDragEnter`. 2 tests drive a real drag through the native events.
- **Dragging over a long `SortableList` measured every item and rendered the whole list on every pointer move.** The insertion index is now found by bisection (`insertionIndexLazy`, exported: about `log2(n)` native layout calls instead of `n`), and the indicator is only updated when the boundary changes, so a pointer that stays within one gap costs nothing.

### Added
- **`SortableList` and `Board`.** Sortable lists reorder by pointer position, report the final index (`onReorder`), accept items from another list (`onTransfer`) and show an insertion line, a dimmed source item and a lifted copy that no longer moves the list around. `Board` draws columns of cards with `onMove({ item, from, to })` for moves inside a column and between columns, plus `renderCard`, `renderColumnFooter`, `renderEmpty`, a fixed column width and horizontal scrolling. Its drag preview is one layer above every column and outside their scroll views, so a card crossing a column boundary is not clipped or painted under the next column; `renderDragPreview` overrides it and `lift={false}` keeps the source in place as the placeholder. Pure helpers `insertionIndex`, `dropIndex` and `moveItem` are exported.
- **Hover callbacks on DropZone.** `onDragEnter`, `onDragOver` and `onDragLeave` (with the dragged data and pointer), and `activeStyle` for a highlight while a compatible drag is over the zone. Draggable gets `onDragStart`, `onDragMove`, `onDragEnd` (with `dropped`) and `onMount`.
- **A movement threshold and Escape.** A press only becomes a drag after 4 px, so a click or text selection is not a drag; Escape cancels and drops nothing. The dragged item lifts with a transform instead of a margin, so siblings no longer reflow.
- **Written in TypeScript.** The source is now TypeScript (`src/index.ts`), strictly type-checked, and the package ships its declarations (`types/`), so TypeScript apps get types for the whole public API.

## [0.2.0] - 2026-10-05

- No changes in this package; released alongside Glyx 0.2.0.

## [0.1.0] - 2026-08-07

- Initial public release.
