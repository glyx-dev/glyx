// V8 environment polyfills — auto-loaded by @glyx-dev/react
//
// rusty_v8 runs a bare V8 isolate — no browser or Node globals.
// React's scheduler needs performance.now(), setTimeout, clearTimeout,
// and MessageChannel. These stubs are installed once when @glyx-dev/react
// is first imported, before the reconciler initialises its scheduler.

import { GlyxURLSearchParams } from './api/urlSearchParams.js';
import { GlyxReadableStream, GlyxReadableStreamDefaultReader } from './api/readableStream.js';

// Neither engine has URLSearchParams; apps and libraries build query strings with it.
if (typeof (globalThis as any).URLSearchParams === 'undefined') {
  (globalThis as any).URLSearchParams = GlyxURLSearchParams;
}

// Streams: `fs.openRead(...).toReadableStream()` and a streaming fetch body give one. Only the reading side exists (see readableStream.ts).
if (typeof (globalThis as any).ReadableStream === 'undefined') {
  (globalThis as any).ReadableStream = GlyxReadableStream;
  (globalThis as any).ReadableStreamDefaultReader = GlyxReadableStreamDefaultReader;
}

if (typeof performance === 'undefined') {
  (globalThis as any).performance = {
    now: () => Number(__glyx_getTime()),
  };
}

// Glyx DevTools (CPU profiler, Components view): the development reconciler
// only times renders ("ProfileMode") when a React DevTools hook exists as it
// loads. A disabled placeholder is enough; nothing connects to it.
if (globalThis.__glyx_devtools && typeof (globalThis as any).__REACT_DEVTOOLS_GLOBAL_HOOK__ === 'undefined') {
  (globalThis as any).__REACT_DEVTOOLS_GLOBAL_HOOK__ = { isDisabled: true, supportsFiber: true, renderers: new Map() };
}

// V8 is embedded without ICU data, so locale-aware builtins throw
// "Internal error. Icu error.".  Replace localeCompare with a plain
// code-unit comparison (sufficient for sorting file names etc.).
try {
  'a'.localeCompare('b');
} catch {
  // eslint-disable-next-line no-extend-native
  String.prototype.localeCompare = function (other) {
    const a = String(this), b = String(other);
    return a < b ? -1 : a > b ? 1 : 0;
  };
}

// ── Native wakeup coalescing ─────────────────────────────────────────────
//
// __glyx_request_frame(ms) spawns a Rust-side tokio timer that calls
// request_redraw() when it fires. Every RedrawRequested unconditionally
// runs the JS frame callback (dispatchEvents, timer drain, React commit),
// so calling __glyx_request_frame from *inside* that same drain (e.g. to
// re-arm a still-pending setInterval) creates a frame -> re-arm -> frame
// loop that never goes idle — catastrophic on Vello, since its GPU scratch
// buffer pool is never reclaimed outside occlusion/focus-loss.
//
// Fix: only one native wakeup is ever in flight. _glyxFramePending tracks
// that; it's set the moment we ask Rust for a wakeup and cleared at the
// top of the next real frame callback (see index.ts). While a wakeup is
// already pending, new timer registrations and the interval-drain re-arm
// don't request another one — the pending frame will observe the new/
// updated due time when it runs and re-request from there if still needed.
(globalThis as any)._glyxFramePending = false;
(globalThis as any)._glyxFramePendingDeadline = Infinity;
function _glyxRequestFrame(ms: any) {
  if (typeof __glyx_request_frame === 'undefined') return;
  const deadline = performance.now() + ms;
  // Skip only if an already-pending wakeup fires at least as soon as this
  // one would — a later pending wakeup doesn't cover an earlier request.
  if ((globalThis as any)._glyxFramePending && deadline >= (globalThis as any)._glyxFramePendingDeadline) return;
  (globalThis as any)._glyxFramePending = true;
  (globalThis as any)._glyxFramePendingDeadline = deadline;
  __glyx_request_frame(ms);
}

if (typeof setTimeout === 'undefined') {
  let _nextTimerId = 1;
  const _pendingTimers = new Map();

  globalThis.setTimeout = (fn: any, ms: any) => {
    const id = _nextTimerId++;
    const delay = ms > 0 ? ms : 0;
    _pendingTimers.set(id, { fn, due: performance.now() + delay });
    _glyxRequestFrame(delay);
    return id;
  };

  globalThis.clearTimeout = (id) => { _pendingTimers.delete(id); };

  (globalThis as any)._glyxDrainTimers = () => {
    if (_pendingTimers.size === 0) return;
    const now = performance.now();
    const due: any[] = [];
    for (const [id, t] of _pendingTimers) {
      if (t.due <= now) due.push([id, t.fn]);
    }
    for (const [id] of due) _pendingTimers.delete(id);
    for (const [, fn] of due) fn();
  };
}

if (typeof setInterval === 'undefined') {
  let _nextIntervalId = 1;
  const _pendingIntervals = new Map();

  globalThis.setInterval = (fn: any, ms: any) => {
    const id    = _nextIntervalId++;
    const delay = ms > 0 ? ms : 0;
    _pendingIntervals.set(id, { fn, ms: delay, nextDue: performance.now() + delay });
    _glyxRequestFrame(delay);
    return id;
  };

  globalThis.clearInterval = (id) => { _pendingIntervals.delete(id); };

  const _prevDrain = (globalThis as any)._glyxDrainTimers;
  (globalThis as any)._glyxDrainTimers = () => {
    _prevDrain?.();
    if (_pendingIntervals.size === 0) return;
    const now = performance.now();
    let earliest = Infinity;
    for (const [, t] of _pendingIntervals) {
      if (now >= t.nextDue) {
        t.nextDue = now + t.ms;
        t.fn();
      }
      if (t.nextDue < earliest) earliest = t.nextDue;
    }
    // Re-arm the native wakeup for the next due interval, coalesced via
    // _glyxRequestFrame — a no-op if a wakeup is already pending (it will
    // pick up this interval's updated nextDue when it runs and re-request
    // from there). Without this, intervals fire once and then only tick
    // when something else happens to cause a frame.
    if (earliest < Infinity) {
      _glyxRequestFrame(Math.max(0, earliest - performance.now()));
    }
  };
}

if (typeof queueMicrotask === 'undefined') {
  globalThis.queueMicrotask = (fn) => Promise.resolve().then(fn);
}

if (typeof MessageChannel === 'undefined') {
  (globalThis as any).MessageChannel = class MessageChannel {
    declare port2: any;
    declare port1: any;
    constructor() {
      const ch = this;
      ch.port1 = {
        onmessage: null,
        postMessage(msg: any) { ch.port2.onmessage?.({ data: msg }); },
      };
      ch.port2 = {
        onmessage: null,
        postMessage(msg: any) { ch.port1.onmessage?.({ data: msg }); },
      };
    }
  };
}

// TextEncoder is a Web Platform API, not a V8 built-in — bare V8 isolates
// don't have it unless the embedder provides it, and this one doesn't.
// `canvas.ts`'s `fillText` calls `encodeInto()` with no fallback (unlike
// `api.ts`'s `toBytes()`, which degrades to a manual byte loop when
// TextEncoder is missing) — silently writing zero bytes every time, so
// every Canvas `fillText()` call across the whole framework renders no
// glyphs at all, with no error. Real UTF-8 encode/encodeInto, not a
// Latin1-only shortcut, so non-ASCII text (labels, user content) works too.
if (typeof TextEncoder === 'undefined') {
  function _glyxUtf8Bytes(codePoint: any) {
    if (codePoint < 0x80) return [codePoint];
    if (codePoint < 0x800) {
      return [0xc0 | (codePoint >> 6), 0x80 | (codePoint & 0x3f)];
    }
    if (codePoint < 0x10000) {
      return [
        0xe0 | (codePoint >> 12),
        0x80 | ((codePoint >> 6) & 0x3f),
        0x80 | (codePoint & 0x3f),
      ];
    }
    return [
      0xf0 | (codePoint >> 18),
      0x80 | ((codePoint >> 12) & 0x3f),
      0x80 | ((codePoint >> 6) & 0x3f),
      0x80 | (codePoint & 0x3f),
    ];
  }

  (globalThis as any).TextEncoder = class TextEncoder {
    get encoding() { return 'utf-8'; }

    encode(input: any) {
      const str = String(input ?? '');
      const out: any[] = [];
      for (let i = 0; i < str.length; i++) {
        const code: any = str.codePointAt(i);
        if (code > 0xffff) i++; // consumed a surrogate pair
        out.push(..._glyxUtf8Bytes(code));
      }
      return new Uint8Array(out);
    }

    // Matches the spec shape canvas.ts relies on: writes as many whole
    // code points as fit in `dest`, returns { read, written } in JS
    // string-unit / byte counts respectively — never writes a partial
    // multi-byte sequence.
    encodeInto(input: any, dest: any) {
      const str = String(input ?? '');
      let read = 0, written = 0;
      for (let i = 0; i < str.length; i++) {
        const code: any = str.codePointAt(i);
        const isPair = code > 0xffff;
        const bytes = _glyxUtf8Bytes(code);
        if (written + bytes.length > dest.length) break;
        for (let k = 0; k < bytes.length; k++) dest[written + k] = bytes[k];
        written += bytes.length;
        read += isPair ? 2 : 1;
        if (isPair) i++;
      }
      return { read, written };
    }
  };
}

// The browser's name for the window's scale factor (physical pixels per logical pixel). A getter, so it follows the window to another display.
if (typeof (globalThis as any).devicePixelRatio === 'undefined' && typeof __glyx_getScaleFactor !== 'undefined') {
  Object.defineProperty(globalThis, 'devicePixelRatio', { get: () => Number(__glyx_getScaleFactor()) || 1, configurable: true });
}
