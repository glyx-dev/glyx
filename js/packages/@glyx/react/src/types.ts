// Types for the public API of @glyx-dev/react: the style system, component props and the
// shapes of the platform APIs. The implementation modules are annotated with these, so a
// difference between what is documented here and what the code does is a compile error.

import type * as React from 'react';

/** A style, `false`/`null`/`undefined` (skipped), or a nested array of those. Later entries win. */
export type StyleProp = GlyxStyle | false | null | undefined | readonly StyleProp[];

export interface StyleSheetApi {
  /** Returns `styles` unchanged; define styles once, outside render, with their keys type-checked. */
  create<T extends { [name: string]: GlyxStyle }>(styles: T): T;
  flatten(style: StyleProp): GlyxStyle | undefined;
  compose(a: StyleProp, b: StyleProp): StyleProp;
  readonly absoluteFill: GlyxStyle;
}

/** A length: pixels as a number, or a percentage of the parent such as `'50%'`. */
export type GlyxLength = number | `${number}%`;

/**
 * Every style key the runtime reads. Lengths take pixels or a percentage;
 * anything not listed here is ignored.
 */
export interface GlyxStyle {
  // Size
  width?:            GlyxLength;
  height?:           GlyxLength;
  minWidth?:         GlyxLength;
  minHeight?:        GlyxLength;
  maxWidth?:         GlyxLength;
  maxHeight?:        GlyxLength;
  boxSizing?:        'border-box' | 'content-box';

  // Spacing
  margin?:           GlyxLength;
  marginHorizontal?: GlyxLength;
  marginVertical?:   GlyxLength;
  marginTop?:        GlyxLength;
  marginRight?:      GlyxLength;
  marginBottom?:     GlyxLength;
  marginLeft?:       GlyxLength;
  padding?:          GlyxLength;
  paddingHorizontal?: GlyxLength;
  paddingVertical?:  GlyxLength;
  paddingTop?:       GlyxLength;
  paddingRight?:     GlyxLength;
  paddingBottom?:    GlyxLength;
  paddingLeft?:      GlyxLength;
  gap?:              GlyxLength;

  // Flex layout
  display?:          'flex' | 'grid' | 'none';
  flex?:             number;
  flexGrow?:         number;
  flexShrink?:       number;
  flexBasis?:        GlyxLength;
  flexDirection?:    'row' | 'column' | 'row-reverse' | 'column-reverse';
  flexWrap?:         'nowrap' | 'wrap' | 'wrap-reverse';
  justifyContent?:   'flex-start' | 'center' | 'flex-end' | 'space-between' | 'space-around' | 'space-evenly';
  alignItems?:       'flex-start' | 'center' | 'flex-end' | 'stretch' | 'baseline';
  alignSelf?:        'auto' | 'flex-start' | 'center' | 'flex-end' | 'stretch' | 'baseline';
  alignContent?:     'flex-start' | 'center' | 'flex-end' | 'stretch' | 'space-between' | 'space-around' | 'space-evenly';
  justifySelf?:      'flex-start' | 'center' | 'flex-end' | 'stretch';
  justifyItems?:     'flex-start' | 'center' | 'flex-end' | 'stretch';

  // Grid layout (with display: 'grid')
  gridTemplateColumns?: string;
  gridTemplateRows?:    string;
  gridColumn?:       string;
  gridRow?:          string;

  // Position
  position?:         'relative' | 'absolute';
  top?:              GlyxLength;
  right?:            GlyxLength;
  bottom?:           GlyxLength;
  left?:             GlyxLength;
  zIndex?:           number;

  // Overflow and scrolling
  overflow?:         'visible' | 'hidden' | 'scroll';
  clip?:             boolean;
  scrollOffsetY?:    number;
  /** Scroll the children sideways by this many px; setting it (even to 0) makes a clipping node scroll horizontally. `ScrollView horizontal` sets it for you. */
  scrollOffsetX?:    number;
  scrollbarWidth?:   number;
  scrollbarColor?:   string;

  // Appearance
  backgroundColor?:  string;
  backgroundGradient?: string;
  opacity?:          number;
  borderRadius?:     number;
  /** Overrides `borderRadius` for the top-left corner. */
  borderTopLeftRadius?:     number;
  /** Overrides `borderRadius` for the top-right corner. */
  borderTopRightRadius?:    number;
  /** Overrides `borderRadius` for the bottom-left corner. */
  borderBottomLeftRadius?:  number;
  /** Overrides `borderRadius` for the bottom-right corner. */
  borderBottomRightRadius?: number;
  borderWidth?:      number;
  borderColor?:      string;
  /** Per-side border width. Overrides `borderWidth` for this side; borders paint only and take no layout space. */
  borderTopWidth?:    number;
  /** Per-side border width. Overrides `borderWidth` for this side. */
  borderRightWidth?:  number;
  /** Per-side border width. Overrides `borderWidth` for this side. */
  borderBottomWidth?: number;
  /** Per-side border width. Overrides `borderWidth` for this side. */
  borderLeftWidth?:   number;
  /** Per-side border colour. Overrides `borderColor` for this side. */
  borderTopColor?:    string;
  /** Per-side border colour. Overrides `borderColor` for this side. */
  borderRightColor?:  string;
  /** Per-side border colour. Overrides `borderColor` for this side. */
  borderBottomColor?: string;
  /** Per-side border colour. Overrides `borderColor` for this side. */
  borderLeftColor?:   string;
  boxShadow?:        string;   // 'x y blur colour', e.g. '0 2 4 #00000044'
  transform?:        string;

  // Text
  color?:            string;
  fontSize?:         number;
  fontWeight?:       'normal' | 'bold' | `${number}`;
  fontStyle?:        'normal' | 'italic';
  lineHeight?:       number;
  textAlign?:        'left' | 'center' | 'right';
  textDecorationLine?: 'none' | 'underline';

  /**
   * The font family, as a CSS-like list: `'Inter'`, `'Cascadia Mono, monospace'`, `'serif'`. A family is found among the fonts the app
   * ships (`fonts` in the config) and the fonts installed on the machine, by the name inside the font; the first one that exists is
   * used, then the default font (so text never disappears). `'monospace'` and `'serif'` mean the platform's own. Bold and italic come
   * from `fontWeight` and `fontStyle` as before. `TextInput` and the rich-text editor measure their caret in the family too.
   */
  fontFamily?:       string;
  /**
   * The axes of a variable font, as CSS source: `"'wght' 650"`, `"'wght' 300, 'wdth' 80"`. Each name is a four-letter axis tag the font
   * defines (`wght` weight, `wdth` width, `opsz` optical size, `slnt` slant, or the font's own); a font without that axis ignores it. Used
   * with `fontFamily` naming a variable font. `fontWeight` as a number other than 400 and 700 (`'300'`, `'550'`) sets the weight the same
   * way, for a font with a `wght` axis or several weight files.
   */
  fontVariationSettings?: string;
  /**
   * OpenType features, as CSS source: `"'tnum' 1"` for tabular figures, `"'liga' 0"` to turn ligatures off, `"'smcp' 1"` for small
   * caps, `"'ss01' 1"` for a stylistic set. Each name is a four-letter feature tag the font defines; a font without it ignores it.
   * Applied when the text is shaped, so measuring, drawing, wrapping and hit-testing all see the same glyphs. `TextInput` and the
   * rich-text editor measure their caret with it too.
   */
  fontFeatureSettings?: string;
  /**
   * The mouse cursor while the pointer is over this element (or a child with no cursor of its own), as in CSS. Buttons (`Pressable`
   * with `onPress`) show `'pointer'` and text fields `'text'` unless you say otherwise. `glyxWindow.setCursor(name)` still sets the
   * window's cursor by hand.
   */
  cursor?:           'default' | 'pointer' | 'text' | 'move' | 'grab' | 'grabbing' | 'col-resize' | 'row-resize' | 'ew-resize' | 'ns-resize' | 'crosshair' | 'not-allowed' | 'wait';

  // Input
  pointerEvents?:    'auto' | 'none';
}

// ── Host components ───────────────────────────────────────────────────────────

export interface ViewProps {
  style?:    StyleProp;
  width?:    GlyxLength;
  height?:   GlyxLength;
  children?: React.ReactNode;
  /** Called with the node id once it is mounted (the drag, wheel and input hooks use this). */
  _glyxOnMount?: (nodeId: number) => void;
  /** Other props are passed through to the native node (accessibility, test ids, ...). */
  [key: string]: any;
}

export interface TextProps {
  style?:      StyleProp;
  fontSize?:   number;
  width?:      GlyxLength;
  height?:     GlyxLength;
  showCursor?: boolean;
  textAlign?:  'left' | 'center' | 'right';
  /** Lines shown before the text is cut with an ellipsis (`style.numberOfLines`, or `textOverflow: 'ellipsis'`, also work). */
  numberOfLines?: number;
  children?:   React.ReactNode;
  [key: string]: any;
}

export interface ImageProps {
  src:         string;
  width?:      number;
  height?:     number;
  resizeMode?: 'cover' | 'contain' | 'stretch';
  /** Called if the image cannot be loaded. */
  onError?:    (event: unknown) => void;
  style?:      StyleProp;
  [key: string]: any;
}

/** What a Pressable's pointer handlers receive. Pen and touch pressure and tilt are not reported yet. */
export interface PointerEventInfo {
  /** Position in the window. */
  x: number;
  y: number;
  /** Position inside the Pressable. */
  locationX: number;
  locationY: number;
  /** The button that changed (0 left, 1 right, 2 middle), or -1 for a move. */
  button: number;
  /** Buttons held now, as the web's: 1 left, 2 right, 4 middle (0 = none). */
  buttons: number;
  /** 0.5 while a button is held, 0 otherwise (a mouse). */
  pressure: number;
  pointerType: 'mouse';
  pointerId: number;
  /** Every position the pointer passed through this frame, oldest first; only present when more than one. */
  points?: Array<{ x: number; y: number; locationX: number; locationY: number }>;
}

export interface PressableProps {
  onPress?:      (event?: any) => void;
  /** The right mouse button. */
  onRightPress?: (event: { x: number; y: number }) => void;
  onPressIn?:    () => void;
  onPressOut?:   () => void;
  onHoverIn?:    () => void;
  onHoverOut?:   () => void;
  /**
   * The pointer moved over this Pressable, or (while a button pressed on it is held) anywhere. At most once a frame;
   * when it moved through several positions that frame, `points` lists them all, oldest first (the last is `x`, `y`),
   * so a drawing follows the whole stroke instead of one point a frame.
   */
  onPointerMove?: (event: PointerEventInfo) => void;
  /** A mouse button went down on this Pressable (any button; `onPress` is the left one). */
  onPointerDown?: (event: PointerEventInfo) => void;
  /** The button pressed on this Pressable went up, wherever the pointer is by then. */
  onPointerUp?:  (event: PointerEventInfo) => void;
  /** While a button pressed on it is held, keep sending this Pressable the pointer's moves even outside it (default `true`; only when it has a pointer handler). */
  capturePointer?: boolean;
  onKeyDown?:    (event: any) => void;
  disabled?:     boolean;
  /** Keep keyboard focus where it is when this is pressed. */
  keepFocus?:    boolean;
  /** Visual hover/press/focus feedback (default true). */
  feedback?:     boolean;
  /** Hover/press/focus changes ease on a spring by default; `false` snaps like before. */
  transition?:   false | TransitionConfig;
  /** A style, or a function of the press state that returns one: `style={({ pressed }) => ({ opacity: pressed ? 0.7 : 1 })}`. */
  style?:        StyleProp | ((state: { pressed: boolean; hovered: boolean; focused: boolean }) => StyleProp);
  width?:        GlyxLength;
  height?:       GlyxLength;
  children?:     React.ReactNode;
  _glyxOnMount?: (nodeId: number) => void;
  [key: string]: any;
}

export interface ScrollViewProps {
  style?:          StyleProp;
  width?:          GlyxLength;
  height?:         GlyxLength;
  /** Content height override (more reliable than auto-detection). */
  contentHeight?:  number;
  /** Scroll left and right instead of up and down (default `false`). The content keeps its natural width, the wheel's horizontal delta or Shift+wheel moves it, and a horizontal scrollbar shows when it is wider than the view. */
  horizontal?:     boolean;
  /** Scroll on both axes at once, for content wider and taller than the view (a big image, a spreadsheet). The content keeps its natural size, the wheel's two deltas move the two offsets together, and both scrollbars show. Takes the place of `horizontal`. */
  both?:           boolean;
  /** Called with the new `{ x, y }` offset (the one JavaScript asked for) whenever it changes, so a parent can render only what is in view. */
  onScrollChange?: (offset: { x: number; y: number }) => void;
  /** Show the scrollbar (default `true`). */
  showScrollbar?:  boolean;
  /** React Native's name for `showScrollbar`; `showScrollbar` wins if both are given. */
  showsScrollIndicator?: boolean;
  scrollbarWidth?: number;
  scrollbarColor?: string;
  /** Ease wheel and keyboard scrolling on a spring, on each axis (default `true`). Scrollbar drags and touchpads are never eased. */
  smoothScroll?:   boolean;
  children?:       React.ReactNode;
  [key: string]: any;
}

export interface TextInputProps {
  value?:           string;
  onChangeText?:    (text: string) => void;
  /** Called when Enter is pressed in a single-line field. */
  onSubmitEditing?: (text: string) => void;
  placeholder?:     string;
  fontSize?:        number;
  /** Absolute line height in px (default: the font's own metrics). */
  lineHeight?:      number;
  multiline?:       boolean;
  /** Explicit width (default 240 when no width-affecting style is given). */
  width?:           number;
  /** Explicit height. Multiline default: auto-sized between minLines/maxLines; single-line: 44. */
  height?:          number;
  /** Hard character limit: insertions beyond it are truncated. */
  maxLength?:       number;
  /** Multiline auto-height floor in lines (default 3). */
  minLines?:        number;
  /** Multiline auto-height ceiling in lines (default 10); grows with content between the two. */
  maxLines?:        number;
  /** Mask every character (password entry). */
  secureTextEntry?: boolean;
  /** Input filter: 'numeric' = integers, 'decimal' = numbers with one dot. */
  keyboardType?:    'default' | 'numeric' | 'decimal';
  textAlign?:       'left' | 'center' | 'right';
  /** The font family (also `style.fontFamily`); the caret and hit-tests are measured in it. */
  fontFamily?:      string;
  /** The axes of a variable font (also `style.fontVariationSettings`), measured the same way. */
  fontVariationSettings?: string;
  /** OpenType features (also `style.fontFeatureSettings`), e.g. `"'tnum' 1, 'smcp' 1"`, measured the same way. */
  fontFeatureSettings?: string;
  autoFocus?:       boolean;
  /**
   * Ctrl+Z undoes and Ctrl+Y (or Ctrl+Shift+Z) redoes, as in a browser: typing is undone a run at a time, cut, paste, Enter and
   * deleting a selection each on their own, and the caret and selection come back. The history is a capped list of small diffs
   * (200 steps or 256 KB) that goes away with the field, and it is dropped when the app sets `value` itself. Default true; false turns it off.
   */
  undoHistory?:     boolean;
  style?:           StyleProp;
  [key: string]: any;
}

export interface ColorPickerProps {
  /** The colour, as `#rgb`, `#rrggbb` or `#rrggbbaa` (default `#000000`). */
  value?:         string;
  /** Called with a hex string as the colour changes: `#rrggbb`, or `#rrggbbaa` when `alpha` is on and the colour is not opaque. */
  onValueChange?: (hex: string) => void;
  onChange?:      (hex: string) => void;
  /** Show an opacity strip (default false). */
  alpha?:         boolean;
  /** Preset swatches under the picker: `true` for a default row, or your own list of hex colours. */
  presets?:       boolean | string[];
  disabled?:      boolean;
  /** Width of the button (default 240). */
  width?:         number;
  style?:         StyleProp;
  [key: string]: any;
}

export interface CheckboxProps {
  checked?: boolean;
  onChange?: (checked: boolean) => void;
  disabled?: boolean;
  label?: string;
  style?: StyleProp;
  [key: string]: any;
}

export interface SwitchProps {
  value?: boolean;
  onValueChange?: (value: boolean) => void;
  disabled?: boolean;
  style?: StyleProp;
  [key: string]: any;
}

export interface RadioGroupProps {
  value: any;
  onValueChange?: (value: any) => void;
  children?: React.ReactNode;
  style?: StyleProp;
  [key: string]: any;
}

export interface RadioProps {
  value: any;
  label?: string;
  disabled?: boolean;
  style?: StyleProp;
  [key: string]: any;
}

export interface SliderProps {
  value?: number;
  onValueChange?: (value: number) => void;
  /** Same as `onValueChange`. */
  onChange?: (value: number) => void;
  min?: number;
  max?: number;
  /** Snap to multiples of this (0 = continuous). */
  step?: number;
  width?: number;
  disabled?: boolean;
  style?: StyleProp;
  [key: string]: any;
}

export interface SelectOption {
  label: string;
  value: any;
  disabled?: boolean;
}

export interface SelectProps {
  value?: any;
  options?: SelectOption[];
  onValueChange?: (value: any) => void;
  disabled?: boolean;
  placeholder?: string;
  style?: StyleProp;
  [key: string]: any;
}

export interface FileInputProps {
  onFilesSelected?: (paths: string[]) => void;
  /** File extensions to offer: `['png', 'jpg']`, or a comma-separated string like `'.png,.jpg'`. */
  accept?: string | string[];
  multiple?: boolean;
  label?: string;
  disabled?: boolean;
  style?: StyleProp;
  [key: string]: any;
}

export interface DatePickerProps {
  value?: Date | string | null;
  onValueChange?: (d: Date) => void;
  disabled?: boolean;
  style?: StyleProp;
  [key: string]: any;
}

export interface TimePickerProps {
  /** 24-hour 'HH:MM' string regardless of display format. */
  value?: string | null;
  onValueChange?: (hhmm: string) => void;
  /** Display format: false = '2:05 PM' (default), true = '14:05'. */
  use24Hour?: boolean;
  /** Minute column granularity (default 5). */
  minuteStep?: number;
  disabled?: boolean;
  style?: StyleProp;
  [key: string]: any;
}

export interface DateTimePickerProps {
  value?: Date | string | null;
  onValueChange?: (d: Date) => void;
  use24Hour?: boolean;
  minuteStep?: number;
  disabled?: boolean;
  style?: StyleProp;
  [key: string]: any;
}

/** Properties a `transition` can animate (`'all'` for every one). Default: opacity only. */
export type TransitionProperty = 'opacity' | 'transform' | 'backgroundColor' | 'borderColor' | 'borderRadius' | 'boxShadow';

/** Animate a style change instead of snapping: a timed, eased tween, or a spring. */
export type TransitionConfig =
  | { duration: number; easing?: string; properties?: 'all' | TransitionProperty[] }
  | { spring: true | { stiffness?: number; damping?: number }; properties?: 'all' | TransitionProperty[] };

export interface WebViewRef {
  /** Native scene-graph node id once mounted, else null. */
  readonly nodeId: number | null;
  /** Send a message INTO the page — delivered as a `message` DOM event (`e.data`). */
  postMessage: (message: string) => void;
}

export interface WebViewProps {
  /** URL to load. Ignored if `html` is set. */
  src?:    string;
  /** Raw HTML to load in place of navigating to a URL. */
  html?:   string;
  /** Default true — disables devtools on the embedded webview. */
  sandbox?: boolean;
  /** Navigation allowlist (exact origins). Defaults to `src`'s own origin if unset. */
  allowedOrigins?: string[];
  /** Enables `glyx-asset://<path>` serving files under this directory (not raw `file://`). */
  assetsRoot?: string;
  /** Called when the page posts a message via `window.ipc.postMessage(str)`. */
  onMessage?: (message: string) => void;
  style?:  StyleProp;
  [key: string]: unknown;
}

/**
 * A wheel or trackpad event offered to a `useWheel` handler, in the web's convention: `deltaY` is positive when
 * scrolling down and `deltaX` positive when scrolling right (0 for a plain mouse wheel); `x` and `y` are relative to the view.
 */
export interface WheelEvent { deltaX: number; deltaY: number; ctrl: boolean; shift: boolean; x: number; y: number }

export type SystemWatchKind = 'battery' | 'memory' | 'darkMode' | 'batterySaver';

export interface SystemApi {
  getInfo(): Promise<{ cpuName: string; cpuCores: number; memoryTotalMb: number; memoryUsedMb: number; osName: string; osVersion: string } | null>;
  getDarkMode(): 'dark' | 'light' | 'unknown';
  isBatterySaverActive(): boolean;
  /**
   * Subscribe to a system metric. A Rust-side poller reads it on a timer and
   * fires `cb` ONLY when the value changes — no JS timers, V8 idles between
   * changes. Returns a watch id for `unwatch`.
   */
  watch(kind: 'battery',      cb: (v: { level: number; charging: boolean; timeRemainingSecs: number | null } | null) => void, opts?: { intervalMs?: number }): number;
  watch(kind: 'memory',       cb: (v: { usedMb: number; totalMb: number }) => void, opts?: { intervalMs?: number }): number;
  watch(kind: 'darkMode',     cb: (v: 'dark' | 'light' | 'unknown') => void, opts?: { intervalMs?: number }): number;
  watch(kind: 'batterySaver', cb: (v: boolean) => void, opts?: { intervalMs?: number }): number;
  unwatch(id: number): void;
}

export interface GlyxWindowApi {
  /** Toggle game-style fullscreen (covers taskbar). */
  setFullscreen(full: boolean): void;
  /** Maximize (taskbar remains visible) or restore. */
  setMaximized(maximized: boolean): void;
  /** Minimize window to taskbar. */
  setMinimized(): void;
  /** Whether the window is currently fullscreen. */
  isFullscreen(): boolean;
  /** Whether the window is currently maximized. */
  isMaximized(): boolean;
  /** Current window inner size in physical pixels. */
  getWindowSize(): { width: number; height: number };
  /**
   * Physical pixels per logical pixel: 1 at 100%, 1.5 at 150%, 2 on a Retina or 200% display. Window and layout sizes are physical
   * pixels, so multiply a length by this to get the same visual size on every display. Also `globalThis.devicePixelRatio`;
   * `useScaleFactor()` re-reads it when the window moves to another display.
   */
  getScaleFactor(): number;
  /** Current monitor size in physical pixels. */
  getScreenSize(): { width: number; height: number };
  /** Set the mouse cursor icon (CSS-like names). Unknown names → default arrow. */
  /** Open a URL in the system browser. */
  openExternal(url: string): void;
  setCursor(name: 'default' | 'pointer' | 'text' | 'move' | 'grab' | 'grabbing'
                | 'col-resize' | 'row-resize' | 'ew-resize' | 'ns-resize'
                | 'crosshair' | 'not-allowed' | 'wait'): void;
  /**
   * Open a secondary (child) window.  Resolves with a handle whose `send()`
   * posts IPC messages to it.
   *
   * Duplicate prevention: with `window.preventDuplicateWindows` enabled in
   * glyx.config.ts, creating a window whose `title` matches one already open
   * focuses the existing window and resolves with ITS handle instead of
   * opening a twin.  `allowDuplicate: true` bypasses that; an explicit `key`
   * dedupes on the key regardless of the config flag.  Windows with distinct
   * titles/keys are never deduped.
   */
  create(opts?: {
    title?: string;
    width?: number;
    height?: number;
    /** Explicit dedupe key — at most one window per key. */
    key?: string;
    /** Opt out of config-level title dedupe for this call. */
    allowDuplicate?: boolean;
  }): Promise<{ readonly id: number; send(msg: unknown): void }>;
  /** The platform the app was built for (fixed at build time). */
  platform(): 'windows' | 'macos' | 'linux' | 'unknown';
  /**
   * Hide the splash overlay once the app has loaded its first data and is ready. If `minimumMs` is
   * set in glyx.config, the splash still stays up at least that long.
   */
  hideSplash(): void;
  /** Quit the application — closes all windows. */
  quit(): void;
  /** Quit then relaunch the same executable. */
  restart(): void;
  /** Close this window. */
  close(): void;
}

export interface TrayMenuItem {
  id: string;
  label: string;
  enabled?: boolean;
  checked?: boolean;
  separator?: boolean;
  accelerator?: string;
  children?: TrayMenuItem[];
}

export type TrayEvent =
  | { Click: { tray_id: number } }
  | { DoubleClick: { tray_id: number } }
  | { MenuItemClick: { tray_id: number; item_id: string } };

export interface TrayHandle {
  readonly id: number;
}

/** System tray icon API (requires `tray: true` capability). */
export interface TrayApi {
  /**
   * Create a system tray icon from raw RGBA pixel data, or pass `null` to use the app's own
   * icon (the `icon` in glyx.config, else the Glyx default). `width` and `height` are then ignored.
   * @returns A handle (0 on failure).
   * @example
   * const icon = ... // RGBA bytes from an <img> canvas
   * const id = tray.create(iconBytes, 32, 32, 'My App', [
   *   { id: 'play', label: 'Play/Pause' },
   *   { id: '', separator: true },
   *   { id: 'quit', label: 'Quit' },
   * ]);
   */
  create(rgba: ArrayBuffer | null, width: number, height: number, tooltip: string, menu?: TrayMenuItem[]): number;

  /** Destroy a tray icon. */
  destroy(trayId: number): boolean;

  /** Update the tray menu. */
  updateMenu(trayId: number, menu: TrayMenuItem[]): boolean;

  /** Update the tooltip text. */
  setTooltip(trayId: number, tooltip: string): void;

  /**
   * Called for every tray event, pushed as it happens (no polling). While anything is subscribed,
   * events come here and `pollEvents` stays empty. Returns an unsubscribe function.
   */
  onEvent(handler: (ev: TrayEvent) => void): () => void;

  /** Poll for pending tray events (menu clicks, double-clicks) as a JSON array. Prefer `onEvent`. */
  pollEvents(): string;
}

/** One entry of an application menu. Separators have only `separator: true`. */
export interface MenuItem {
  /** Required on every item that does something. Unique across the whole bar. */
  id?:          string;
  /** Text shown. `&` before a letter marks its mnemonic (`'&File'`). */
  label?:       string;
  /** Default true. */
  enabled?:     boolean;
  /**
   * A ready-made editing item acting on the focused text field: `{ role: 'copy' }` is "Copy" with
   * Ctrl+C shown. It needs no `id` or `label` (the id is `'role:copy'`). `undo` and `redo` act on the
   * focused text field's history.
   */
  role?:        'copy' | 'cut' | 'paste' | 'selectAll' | 'undo' | 'redo';
  /** Present (true or false) makes the item checkable. */
  checked?:     boolean;
  /** A key combination such as `'Ctrl+N'` or `'CmdOrCtrl+Shift+S'`. Shown in the menu and triggered by Glyx, with Ctrl, Shift, Alt and Super. */
  accelerator?: string;
  separator?:   boolean;
  /** Makes this a submenu. At the top level every entry must have it. */
  children?:    MenuItem[];
}

export interface MenuBarProps {
  /** The menu description, the same shape `menubar.set` takes. */
  items: MenuItem[];
  /** Called with `{ id, checked? }` when an item is chosen by mouse, keyboard or accelerator. */
  onSelect?: (ev: { id: string; checked?: boolean; role?: string }) => void;
  /** Use the native menu bar where one exists (Windows) and draw this one everywhere else. Default false. */
  native?: boolean;
  /** Override the colours: bar, panel, border, text, muted, disabled, hover, accent. */
  colors?: Partial<Record<'bar' | 'panel' | 'border' | 'text' | 'muted' | 'disabled' | 'hover' | 'accent', string>>;
  style?: StyleProp;
}

/** Native window menu bar (requires `menubar: true`). Windows only for now. */
export interface MenubarApi {
  /** True when this platform can show a native menu bar. */
  readonly supported: boolean;
  /** Replace the window's menu bar. Throws when the menu is invalid, the capability is missing, or the platform cannot show one. */
  set(menu: MenuItem[]): void;
  /** Remove the menu bar. */
  clear(): void;
  /** Returns false when there is no such item. */
  setEnabled(id: string, enabled: boolean): boolean;
  /** Returns false when there is no such checkable item. */
  setChecked(id: string, checked: boolean): boolean;
  /** Called when an item is chosen by mouse, keyboard or accelerator. Returns an unsubscribe function. */
  onSelect(handler: (ev: { id: string; checked?: boolean; role?: string }) => void): () => void;
}
