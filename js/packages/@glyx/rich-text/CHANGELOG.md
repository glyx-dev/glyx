# Changelog

## [Unreleased]

## [0.2.3] - 2026-12-26

- No changes in this package; released alongside Glyx 0.2.3.

## [0.2.2] - 2026-12-04

- No changes in this package; released alongside Glyx 0.2.2.

## [0.2.1] - 2026-12-04

### Fixed
- **Typing in a long document laid out the whole document.** Wrapping measured every word and every space of every paragraph with a native call on each keystroke: 53,400 calls for 300 paragraphs of 60 words, several hundred milliseconds a key. Widths are now remembered by font, size, style and text (15 calls for the same document, none on a repeat; the cache holds at most 20,000 entries and starts again when full), the paragraph line height is remembered too, and a paragraph that did not change keeps its wrapped lines (a paragraph is immutable, so the lines are cached against the paragraph itself and a paragraph that leaves the document frees its entry).
- **Exported HTML and Markdown could carry a script link or a style injection.** `docToHTML` and `docToMarkdown` wrote a span's `link` and `highlight` as they were, so a pasted or imported document with `javascript:alert(1)` as a link, or `red;background:url(...)` as a highlight, produced a page that runs script or restyles itself. Links are now limited to `http`, `https`, `mailto`, `tel` and relative targets (`safeLinkUrl`, exported, also drops a scheme hidden by a control character), highlights to hex and `rgb()`/`hsl()` colours, and the link editor refuses `javascript:`, `data:` and `vbscript:` targets. A Markdown link target with a space or a parenthesis is written in angle brackets, and an inline code span containing backticks is fenced with a longer run instead of a backslash, which Markdown does not read inside code.

### Added
- **Rich-text v2: links, inline code, highlight and alignment.** `Span` now takes `code`, `link` and `highlight`; `Paragraph` takes `align` (`left`, `center`, `right`). The editor renders all of them, including alignment-aware cursor/selection hit-testing, and `insertBreak` carries alignment to the new paragraph. `RichTextToolbar` adds icon controls for inline code, a highlight palette, a link URL field, and an alignment menu. Clicking a linked run opens a link editor anchored to it, where the URL can be changed or removed; with `openLinks` and `onLinkPress`, the editor also offers an **Open** action, so clicking a link never launches a browser directly. `Ctrl+E` toggles inline code. New pure helpers: `spanAtOffset`, `linkRangeAtOffset`, `paragraphAlign`, `setParagraphAlign`, `sliceDocument`, `insertDocument`, `docToMarkdown` and `docToHTML`.
- **Formatted copy/cut/paste.** Copy and cut remember the selected fragment; paste restores its spans and paragraph properties when the system clipboard still holds the copied text, and falls back to plain text otherwise. The system clipboard API is text-only, so the formatting lives in the app while the plain text stays interoperable with other apps.
- **Icon toolbar, focused menus and menu elevation.** `RichTextToolbar` now uses Lucide icons from `@glyx-dev/icons` for bold, italic, underline, lists and indentation, and a type icon and chevrons for the font-family and size menus. Every control keeps the editor's keyboard focus, so choosing a font, size or format leaves the caret ready to type. Open menus paint above custom children the app renders inside the editor, with a header, rounded panel, hover states and a selected check.
- **Fonts, sizes and features in the toolbar, and per-run formatting with values.** The toolbar has a font-family menu (in `RichTextToolbar`, from `fontFamilies`; defaults to system-ui, Segoe UI, Arial, Georgia, Times New Roman, Cascadia Mono, Consolas, Courier New, serif and monospace) and a size menu. Both apply to the selection, or to the text typed next when the caret is empty. `Span` and `RichTextEditor` take `fontFeatureSettings` (OpenType features such as tabular figures and small caps). `applyFormat` takes any span field and a value (`fontFamily`, `fontVariationSettings`, `fontFeatureSettings`, `fontSize`, `color`), `selectionFormatValue` reads the value every selected run shares, and the editor's `setFormat`/`formatValue` expose the same to custom toolbars. A format chosen at the caret stays for the typing run and is cleared when the caret moves; undo and redo clear it, and runs in different fonts or features are never merged.
- **Fonts per span.** A span can set its own `fontFamily` and `fontVariationSettings` (variable-font axes), and the editor takes both as props for all its text; the caret, selection and clicks are measured in the font each span is drawn in. Runs in different fonts are not merged.
- **`fontFamily` prop.** The editor's text is drawn in that family, and the caret, selection and clicks are measured in it.
- **Undo and redo.** Ctrl+Z undoes and Ctrl+Y (or Ctrl+Shift+Z) redoes, as in a browser: a run of typing is one step (a pause of a second, moving the caret or another kind of edit ends it), a run of Backspace or Delete is one, and cut, paste, Enter, deleting a selection, a format and a list change each their own; the caret and selection come back. A step is a reference to the document before the edit (documents share every paragraph an edit did not touch), at most 200 steps, freed with the editor, dropped when the app sets `value` to a document the editor did not make. New `undoHistory` prop (default true). Cmd+Z on macOS is not read yet (as with copy and paste).
- **Written in TypeScript.** The source is now TypeScript (`src/index.ts`), strictly type-checked, and the package ships its declarations (`types/`), so TypeScript apps get types for the whole public API.
- **A typed document model and props.** `RichTextDocument`, `Paragraph`, `Span`, `Cursor`, `Selection`, `RichTextEditorProps`, `RichTextToolbarProps` and `EditorContextValue` are exported, and the editing functions (`insertText`, `deleteSelection`, `applyFormat`, ...) use them. `useEditorContext()` returns `EditorContextValue | null`.

### Fixed
- Formatting a run, typing, or deleting inside a paragraph no longer drops the paragraph's list type, indentation or alignment. The link editor's Apply/Remove path exposed this for centered and list paragraphs.
- A paragraph's row is as tall as its largest run, so a 24 px or heading run no longer paints over the paragraph below it. Clicking a line, moving with the arrow keys and caret-follow scrolling now use each paragraph's own line height.
- The shipped declarations in `types/` now include the per-run font fields, the value formats, the toolbar's `fontFamilies` and the editor's font props.

## [0.2.0] - 2026-10-05

### Fixed
- Formatting part of the text no longer hides the space before it. A span ending in a space ("Hello " before a bold "world") was laid out without that space, and it only came back after reopening the file. Clicks after such a span also land on the right character now.
- Bolding or un-bolding part of a word no longer leaves a small gap (or overlap) after it. The restyled text is now re-measured (fix in `@glyx-dev/react`'s native layout).
- Clicks and drags in an editor that is partly scrolled out of an enclosing `ScrollView` now land on the right line. Offsets are measured from the editor's real origin instead of the clip edge.
- The editor's vertical scroll limit, caret-follow scrolling and horizontal scrollbar track use the editor's full size, not only the part left visible by an outer scroller.
- Per-span click resolution now uses the same native character-boundary rule as `TextInput` and `SelectableText`, so the same click can't resolve differently depending on which component owns the text.

## [0.1.0] - 2026-08-07

- Initial public release.
