// @glyx-dev/react — React renderer for the Glyx runtime.
// Polyfills must be installed before react/react-reconciler initialise.
import './polyfills.js';

import React from 'react';
import Reconciler from 'react-reconciler';
import HostConfig, { markLibraryComponents, setDevRoot } from './hostConfig.js';
import * as coreExports from './core.js';
import * as controlsExports from './controls.js';
import * as colorPickerExports from './colorPicker.js';
import * as canvasExports from './canvas.js';
import * as mediaExports from './media.js';
import * as popoverExports from './popover.js';
import { dispatchEvents, setKeyFlush, addGlobalClickListener, removeGlobalClickListener, addKeyListener, removeKeyListener, registerInput, unregisterInput, registerScrollView, unregisterScrollView, scrollViewEntries, registerDraggable, unregisterDraggable, setPointerCapture, releasePointerCapture, setFocus } from './events.js';
import {
  _pollWebSockets, _pollIpc, _pollDeeplinks, _pollGamepads,
  _pollGlobalShortcuts, _pollPerfViolations, _pollLeakWarnings,
  _pollAudio, _pollVideo, _pollFsWatch, _pollWebview, _pollSettings,
} from './api.js';
import { _pollCanvas3DRaycasts } from './canvas.js';
import { View } from './core.js';
import { PopoverHost } from './popover.js';

// Re-export from sub-modules
export * from './api.js';
export * from './core.js';
export { MenuBar } from './menuBarView.js';
export { StyleSheet, flattenStyle } from './style.js';
export * from './popover.js';
export * from './controls.js';
export * from './colorPicker.js';
export * from './canvas.js';
export * from './media.js';
export * from './webview.js';
// The public types: style system, component props, and the shapes of the platform APIs.
export type * from './types.js';

// Event-registry helpers used by companion packages (@glyx-dev/context-menu, @glyx-dev/rich-text, …).
export { addGlobalClickListener, removeGlobalClickListener, addKeyListener, removeKeyListener, registerInput, unregisterInput, registerScrollView, unregisterScrollView, scrollViewEntries, registerDraggable, unregisterDraggable, setPointerCapture, releasePointerCapture, setFocus };

// ── Reconciler ────────────────────────────────────────────────────────────────

const GlyxReconciler = Reconciler(HostConfig as any);

const rootContainer = GlyxReconciler.createContainer(
  { isGlyxRoot: true },
  0,      // LegacyRoot — synchronous rendering
  null, false, null, '',
  (err) => __glyx_log('[React] Recoverable error: ' + err.message),
  null
);
// Devtools element IDs walk React's current tree from here (hostConfig.ts).
setDevRoot(rootContainer);

// Devtools component names skip past Glyx's own components (hostConfig.ts).
for (const m of [coreExports, controlsExports, colorPickerExports, canvasExports, mediaExports, popoverExports]) {
  markLibraryComponents(Object.values(m));
}

// Text-input keys commit one at a time (see setKeyFlush in events.ts).
setKeyFlush((fn) => GlyxReconciler.flushSync(fn));

// ── Frame callback ────────────────────────────────────────────────────────────
//
// Rust calls __glyx_frameCallback() once per RedrawRequested (frame_tick),
// between tick() and drain_scene_commands().

globalThis.__glyx_frameCallback = function glyxFrameCallback() {
  // A real frame arrived — any native wakeup that was pending is now
  // consumed. Clear before draining timers so a timer/interval that still
  // has work due can request the next wakeup (see polyfills.ts).
  (globalThis as any)._glyxFramePending = false;
  (globalThis as any)._glyxFramePendingDeadline = Infinity;
  // flushSync forces React to commit all state updates triggered by events
  // synchronously, so scene commands are in the queue before Rust drains them.
  GlyxReconciler.flushSync(() => {
    // Drain deferred setTimeout callbacks (animation loops, React scheduler).
    (globalThis as any)._glyxDrainTimers?.();
    _pollWebSockets();
    _pollIpc();
    _pollDeeplinks();
    _pollGamepads();
    _pollGlobalShortcuts();
    _pollPerfViolations();
    _pollLeakWarnings();
    _pollAudio();
    _pollVideo();
    _pollFsWatch();
    _pollWebview();
    _pollSettings();
    _pollCanvas3DRaycasts();
    dispatchEvents();
  });
};

// ── Public render API ─────────────────────────────────────────────────────────

export function render(element: string | number | boolean | React.ReactElement<any, string | React.JSXElementConstructor<any>> | Iterable<React.ReactNode> | React.ReactPortal | null | undefined) {
  // The framework has a SINGLE scene root, so we mount one wrapper View (forced
  // to the window size by the layout engine) that holds the app plus an
  // auto-injected PopoverHost. The host's absolutely-positioned content is a
  // child of this root wrapper → positioned in window coords, never clipped by a
  // scroll ancestor. Apps get floating popups for free, no manual mounting.
  // The wrapper fills the framework's js-root (a window-sized flex column) and
  // reproduces the same column/stretch context the app's root used to see, so
  // the app's layout is unchanged. PopoverHost renders null (no layout impact)
  // until a popup opens, then absolutely (out of flow).
  GlyxReconciler.updateContainer(
    React.createElement(View, {
      style: { position: 'relative', flexDirection: 'column', flexGrow: 1, alignSelf: 'stretch' },
    },
      element,
      React.createElement(PopoverHost),
    ),
    rootContainer, null, null,
  );
}
