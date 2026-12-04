import { test, expect } from 'bun:test';
import { GlyxReadableStream as RS, readableStreamFrom } from './readableStream.js';

const tick = () => new Promise((r) => setTimeout(r, 0));

async function drain<T>(stream: { getReader(): any }): Promise<T[]> {
  const reader = stream.getReader();
  const out: T[] = [];
  for (;;) {
    const { value, done } = await reader.read();
    if (done) return out;
    out.push(value);
  }
}

test('chunks come out in order, then done', async () => {
  const s = new RS<number>({ start(c) { c.enqueue(1); c.enqueue(2); c.close(); } });
  expect(await drain<number>(s)).toEqual([1, 2]);
});

test('a reader waiting before the data arrives gets it', async () => {
  let ctl: any;
  const s = new RS<string>({ start(c) { ctl = c; } });
  const reader = s.getReader();
  const first = reader.read();
  ctl.enqueue('late');
  expect(await first).toEqual({ value: 'late', done: false });
  ctl.close();
  expect(await reader.read()).toEqual({ value: undefined, done: true });
});

test('pull is asked for more only while there is room (backpressure)', async () => {
  let pulls = 0;
  const s = new RS<number>({ pull(c) { pulls++; c.enqueue(pulls); } }, { highWaterMark: 2 });
  await tick(); await tick();
  expect(pulls).toBe(2);                              // filled to the high-water mark, then stopped
  const reader = s.getReader();
  expect((await reader.read()).value).toBe(1);
  await tick(); await tick();
  expect(pulls).toBe(3);                              // one read made room for one more
});

test('with a high-water mark of 0 nothing is read ahead of the consumer', async () => {
  let pulls = 0;
  const s = new RS<number>({ pull(c) { pulls++; c.enqueue(pulls); } }, { highWaterMark: 0 });
  await tick(); await tick();
  expect(pulls).toBe(0);
  const reader = s.getReader();
  expect((await reader.read()).value).toBe(1);
  await tick();
  expect(pulls).toBe(1);
});

test('cancel calls the source with the reason and ends the stream', async () => {
  let reason: unknown = null;
  const s = new RS<number>({ start(c) { c.enqueue(1); }, cancel(r) { reason = r; } });
  await s.cancel('enough');
  expect(reason).toBe('enough');
  expect(await drain<number>(s)).toEqual([]);
});

test('an error rejects reads and the closed promise', async () => {
  let ctl: any;
  const s = new RS<number>({ start(c) { ctl = c; } });
  const reader = s.getReader();
  const pending = reader.read();
  ctl.error(new Error('boom'));
  await expect(pending).rejects.toThrow('boom');
  await expect(reader.closed).rejects.toThrow('boom');
  await expect(reader.read()).rejects.toThrow('boom');
});

test('an error thrown by start or pull errors the stream', async () => {
  await expect(new RS({ start() { throw new Error('bad start'); } }).getReader().read()).rejects.toThrow('bad start');
  await expect(new RS({ pull() { throw new Error('bad pull'); } }).getReader().read()).rejects.toThrow('bad pull');
});

test('a stream has one reader at a time, and releasing the lock rejects a read in flight', async () => {
  const s = new RS<number>({});
  const reader = s.getReader();
  expect(s.locked).toBe(true);
  expect(() => s.getReader()).toThrow(TypeError);
  const waiting = reader.read();
  reader.releaseLock();
  await expect(waiting).rejects.toThrow(TypeError);
  expect(s.locked).toBe(false);
  expect(() => s.getReader()).not.toThrow();
});

test('cancel on a locked stream is refused', async () => {
  const s = new RS<number>({});
  s.getReader();
  await expect(s.cancel()).rejects.toThrow(TypeError);
});

test('for await reads everything, and break cancels the source', async () => {
  let cancelled = false;
  let n = 0;
  const s = new RS<number>({ pull(c) { c.enqueue(++n); }, cancel() { cancelled = true; } });
  const seen: number[] = [];
  for await (const v of s) { seen.push(v); if (v === 3) break; }
  expect(seen).toEqual([1, 2, 3]);
  expect(cancelled).toBe(true);
  expect(s.locked).toBe(false);
});

test('from() takes arrays, iterators and async generators, and forwards cancel', async () => {
  expect(await drain<number>(RS.from([1, 2, 3]))).toEqual([1, 2, 3]);
  async function* gen() { yield 'a'; yield 'b'; }
  expect(await drain<string>(RS.from(gen()))).toEqual(['a', 'b']);

  let closed = false;
  const iterable = { [Symbol.asyncIterator]() { let i = 0; return { next: async () => ({ value: i++, done: false }), return: async () => { closed = true; return { value: undefined, done: true }; } }; } };
  const s = RS.from(iterable);
  const reader = s.getReader();
  await reader.read();
  await reader.cancel();
  expect(closed).toBe(true);
});

test('tee gives both branches every chunk, and cancels the source only when both are cancelled', async () => {
  let cancelled = false;
  let n = 0;
  const s = new RS<number>({ pull(c) { if (n < 3) c.enqueue(++n); else c.close(); }, cancel() { cancelled = true; } });
  const [a, b] = s.tee();
  const [ra, rb] = await Promise.all([drain<number>(a), drain<number>(b)]);
  expect(ra).toEqual([1, 2, 3]);
  expect(rb).toEqual([1, 2, 3]);
  expect(s.locked).toBe(true);

  let c2 = false;
  const [x, y] = new RS<number>({ pull(c) { c.enqueue(1); }, cancel() { c2 = true; } }).tee();
  await x.cancel();
  expect(c2).toBe(false);
  await y.cancel();
  expect(c2).toBe(true);
  void cancelled;
});

test('a byte stream is refused rather than silently handled wrongly', () => {
  expect(() => new RS({ type: 'bytes' as any })).toThrow(RangeError);
});

test('readableStreamFrom reads one chunk per request and cancels through the given function', async () => {
  let produced = 0;
  let cancelled = 0;
  async function* chunks() { for (;;) { produced++; yield new Uint8Array([produced]); } }
  const s = readableStreamFrom(chunks(), async () => { cancelled++; });
  await tick(); await tick();
  expect(produced).toBe(0);                          // nothing is read before someone asks
  const reader = s.getReader();
  expect([...(await reader.read()).value!]).toEqual([1]);
  expect([...(await reader.read()).value!]).toEqual([2]);
  expect(produced).toBe(2);
  await reader.cancel();
  expect(cancelled).toBe(1);
});

test('behaves like the platform on the same script', async () => {
  const Platform = (globalThis as any).ReadableStream;
  if (!Platform) return;
  async function script(Ctor: any) {
    const log: string[] = [];
    let n = 0;
    const s = new Ctor({
      start() { log.push('start'); },
      pull(c: any) { log.push(`pull${++n}`); if (n <= 3) c.enqueue(n); else c.close(); },
      cancel() { log.push('cancel'); },
    }, { highWaterMark: 1 });
    const r = s.getReader();
    for (;;) { const { value, done } = await r.read(); log.push(done ? 'done' : `read${value}`); if (done) break; }
    return log;
  }
  expect(await script(RS)).toEqual(await script(Platform));
});
