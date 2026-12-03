// URLSearchParams for runtimes that have none (the bare V8 isolate and QuickJS).
// Follows the WHATWG URL Standard's application/x-www-form-urlencoded rules:
// a space is written as `+`, `*-._` stay, everything else is percent-encoded as UTF-8,
// and parsing turns `+` back into a space and tolerates broken `%` sequences.
// Installed on `globalThis` by polyfills.ts only when the engine has no URLSearchParams.

import { utf8Encode, utf8Decode } from './utf8.js';

function encodeComponent(s: string): string {
  // encodeURIComponent keeps !'()~ and encodes space as %20; the form encoding differs on those.
  return encodeURIComponent(s)
    .replace(/[!'()~]/g, (c) => '%' + c.charCodeAt(0).toString(16).toUpperCase())
    .replace(/%20/g, '+');
}

function decodeComponent(s: string): string {
  // Percent-decode to bytes, then decode them as UTF-8 the way the standard does (a broken sequence becomes U+FFFD).
  const plus = s.replace(/\+/g, ' ');
  if (plus.indexOf('%') < 0) return plus;
  const bytes: number[] = [];
  for (let i = 0; i < plus.length; i++) {
    const c = plus.charCodeAt(i);
    if (c === 0x25 && i + 2 < plus.length &&/^[0-9a-fA-F]{2}$/.test(plus.substr(i + 1, 2))) {
      bytes.push(parseInt(plus.substr(i + 1, 2), 16));
      i += 2;
    } else if (c < 0x80) {
      bytes.push(c);
    } else {
      // A non-ASCII character already in the text: its own UTF-8 bytes.
      const cp = plus.codePointAt(i) as number;
      if (cp > 0xffff) i++;
      for (const b of utf8Encode(String.fromCodePoint(cp))) bytes.push(b);
    }
  }
  return utf8Decode(Uint8Array.from(bytes));
}

export class GlyxURLSearchParams {
  declare _list: Array<[string, string]>;

  constructor(init?: any) {
    this._list = [];
    if (init == null) return;
    if (init instanceof GlyxURLSearchParams) {
      this._list = init._list.map(([k, v]) => [k, v] as [string, string]);
    } else if (typeof init === 'string') {
      this._parse(init);
    } else if (typeof init[Symbol.iterator] === 'function') {
      for (const pair of init) {
        const entry = Array.from(pair as Iterable<any>);
        if (entry.length !== 2) throw new TypeError('Each URLSearchParams pair must have exactly two items');
        this._list.push([String(entry[0]), String(entry[1])]);
      }
    } else if (typeof init === 'object') {
      for (const k of Object.keys(init)) this._list.push([k, String(init[k])]);
    } else {
      this._parse(String(init));
    }
  }

  _parse(text: string) {
    const s = text.startsWith('?') ? text.slice(1) : text;
    if (!s) return;
    for (const part of s.split('&')) {
      if (!part) continue;
      const eq = part.indexOf('=');
      const name = eq < 0 ? part : part.slice(0, eq);
      const value = eq < 0 ? '' : part.slice(eq + 1);
      this._list.push([decodeComponent(name), decodeComponent(value)]);
    }
  }

  get size(): number { return this._list.length; }

  append(name: any, value: any) { this._list.push([String(name), String(value)]); }

  delete(name: any, value?: any) {
    const n = String(name);
    this._list = this._list.filter(([k, v]) => !(k === n && (value === undefined || v === String(value))));
  }

  get(name: any): string | null {
    const n = String(name);
    for (const [k, v] of this._list) if (k === n) return v;
    return null;
  }

  getAll(name: any): string[] {
    const n = String(name);
    return this._list.filter(([k]) => k === n).map(([, v]) => v);
  }

  has(name: any, value?: any): boolean {
    const n = String(name);
    return this._list.some(([k, v]) => k === n && (value === undefined || v === String(value)));
  }

  set(name: any, value: any) {
    const n = String(name), v = String(value);
    const at = this._list.findIndex(([k]) => k === n);
    if (at < 0) { this._list.push([n, v]); return; }
    this._list[at][1] = v;
    // Every other pair with this name goes; the first keeps its place.
    this._list = this._list.filter(([k], i) => k !== n || i === at);
  }

  sort() {
    // A stable sort by name in UTF-16 code units, which is what the standard asks for.
    this._list = this._list
      .map((p, i) => ({ p, i }))
      .sort((a, b) => (a.p[0] < b.p[0] ? -1 : a.p[0] > b.p[0] ? 1 : a.i - b.i))
      .map(({ p }) => p);
  }

  forEach(cb: (value: string, key: string, params: GlyxURLSearchParams) => void, thisArg?: any) {
    for (const [k, v] of this._list.slice()) cb.call(thisArg, v, k, this);
  }

  keys() { return this._list.map(([k]) => k)[Symbol.iterator](); }
  values() { return this._list.map(([, v]) => v)[Symbol.iterator](); }
  entries() { return this._list.map(([k, v]) => [k, v] as [string, string])[Symbol.iterator](); }
  [Symbol.iterator]() { return this.entries(); }

  toString(): string {
    return this._list.map(([k, v]) => `${encodeComponent(k)}=${encodeComponent(v)}`).join('&');
  }
}
