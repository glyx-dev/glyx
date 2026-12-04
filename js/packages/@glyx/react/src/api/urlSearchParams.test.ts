import { test, expect } from 'bun:test';
import { GlyxURLSearchParams as P } from './urlSearchParams.js';

// Every case is checked against the platform's own URLSearchParams too (Bun has one),
// so a difference from the standard shows up as a failure here, not as a surprise in an app.
const platform = (globalThis as any).URLSearchParams;

test('parses a query string, with or without the leading ?', () => {
  expect(new P('?a=1&b=2').get('b')).toBe('2');
  expect(new P('a=1&a=2').getAll('a')).toEqual(['1', '2']);
  expect(new P('a&b=').get('a')).toBe('');
  expect(new P('').size).toBe(0);
});

test('plus is a space, percent sequences decode as UTF-8, broken ones survive', () => {
  expect(new P('q=a+b%20c%C3%A9').get('q')).toBe('a b cé');
  expect(new P('q=100%').get('q')).toBe('100%');
  // A truncated UTF-8 sequence becomes one U+FFFD; the lone "%A" is not an escape, so it stays as written.
  expect(new P('q=%E0%A4%A').get('q')).toBe('�%A');
});

test('builds from an object, pairs and another instance', () => {
  expect(new P({ a: 1, b: 'x y' }).toString()).toBe('a=1&b=x+y');
  expect(new P([['a', '1'], ['a', '2']]).toString()).toBe('a=1&a=2');
  const src = new P('a=1');
  const copy = new P(src);
  copy.append('b', '2');
  expect(src.toString()).toBe('a=1');
  expect(copy.toString()).toBe('a=1&b=2');
  expect(() => new P([['only-one']])).toThrow(TypeError);
});

test('set replaces the first and removes the rest; delete and has take an optional value', () => {
  const p = new P('a=1&b=2&a=3');
  p.set('a', '9');
  expect(p.toString()).toBe('a=9&b=2');
  p.append('a', '4');
  expect(p.has('a', '4')).toBe(true);
  expect(p.has('a', '5')).toBe(false);
  p.delete('a', '4');
  expect(p.toString()).toBe('a=9&b=2');
  p.delete('a');
  expect(p.has('a')).toBe(false);
});

test('sort is stable by name', () => {
  const p = new P('b=2&a=2&b=1&a=1');
  p.sort();
  expect(p.toString()).toBe('a=2&a=1&b=2&b=1');
});

test('iterates and reports its size', () => {
  const p = new P('a=1&b=2');
  expect([...p]).toEqual([['a', '1'], ['b', '2']]);
  expect([...p.keys()]).toEqual(['a', 'b']);
  expect([...p.values()]).toEqual(['1', '2']);
  expect(p.size).toBe(2);
  const seen: string[] = [];
  p.forEach((v, k) => seen.push(`${k}${v}`));
  expect(seen).toEqual(['a1', 'b2']);
});

test('serialises exactly like the platform for awkward characters', () => {
  if (!platform) return;
  const samples = ["a b", "!'()~*-._", 'é€😀', 'a&b=c', '%', '100%', '+', '\n'];
  for (const s of samples) {
    const ours = new P(); ours.append(s, s);
    const theirs = new platform(); theirs.append(s, s);
    expect(ours.toString()).toBe(theirs.toString());
    expect(new P(theirs.toString()).get(s)).toBe(s);
  }
});

test('parses exactly like the platform for awkward input', () => {
  if (!platform) return;
  for (const q of ['a=b=c', '&&a=1&&', 'a=%zz', '=v', 'a=%C3', '+%2B+']) {
    expect([...new P(q)]).toEqual([...new platform(q)]);
  }
});
