import { describe, test, expect, beforeEach, afterEach } from 'bun:test';
import { db } from './db.js';

const g = globalThis as any;
const enc = (s: string) => new TextEncoder().encode(s);

// A stand-in for the runner: `glyx_stream.query` opens stream 9, whose reads hand out the queued chunks (lines of JSON) and then the end.
let calls: Array<{ command: string; arg: any }>;
let chunks: Uint8Array[];
let failOpen: string | null;
let failRead: string | null;
let nextHandle: number;

beforeEach(() => {
  calls = [];
  chunks = [];
  failOpen = null;
  failRead = null;
  nextHandle = 1;
  g.__glyx_db_open = () => Promise.resolve(String(nextHandle++));
  g.__glyx_db_close = () => Promise.resolve();
  g.__glyx_backend_call2 = (command: string, arg: any) => {
    calls.push({ command, arg });
    switch (command) {
      case 'glyx_stream.query':
        return failOpen ? Promise.reject(new Error(failOpen)) : Promise.resolve(JSON.stringify({ id: 9 }));
      case 'glyx_stream.read': {
        if (failRead && chunks.length === 0) return Promise.reject(new Error(failRead));
        const next = chunks.shift();
        const out = new Uint8Array(1 + (next ? next.length : 0));
        out[0] = next ? 0 : 1;
        if (next) out.set(next, 1);
        return Promise.resolve(out.buffer);
      }
      default:
        return Promise.resolve('{}');
    }
  };
});

afterEach(async () => {
  // Close what the test opened (this also clears the default handle) while the close binding still exists.
  await db.close(1);
  await db.close(2);
  delete g.__glyx_db_open;
  delete g.__glyx_db_close;
  delete g.__glyx_backend_call2;
});

const collect = async (it: AsyncIterable<any>) => {
  const out: any[] = [];
  for await (const row of it) out.push(row);
  return out;
};

describe('db.queryStream', () => {
  test('sends the database path, the statement and the parameters, and yields each row as an object', async () => {
    const h = await db.open('app.db');
    chunks = [enc('{"id":1,"name":"a"}\n{"id":2,"name":"b"}\n'), enc('{"id":3,"name":"c"}\n')];
    const rows = await collect(db.queryStream(h, 'SELECT * FROM t WHERE id > ?', [0], { batchRows: 50 }));
    expect(rows).toEqual([{ id: 1, name: 'a' }, { id: 2, name: 'b' }, { id: 3, name: 'c' }]);
    expect(calls[0]).toEqual({ command: 'glyx_stream.query', arg: { path: 'app.db', sql: 'SELECT * FROM t WHERE id > ?', params: [0], batchRows: 50 } });
  });

  test('works without a handle, using the default one, like db.query', async () => {
    await db.open('first.db');
    chunks = [enc('{"n":1}\n')];
    expect(await collect(db.queryStream('SELECT 1 AS n'))).toEqual([{ n: 1 }]);
    expect(calls[0].arg.path).toBe('first.db');
    expect(calls[0].arg.params).toEqual([]);
  });

  test('a row split across two chunks is still one row', async () => {
    await db.open('app.db');
    chunks = [enc('{"id":1,"na'), enc('me":"a"}\n{"id"'), enc(':2}\n')];
    expect(await collect(db.queryStream('SELECT * FROM t'))).toEqual([{ id: 1, name: 'a' }, { id: 2 }]);
  });

  test('values that are not ASCII come through whole, even when a character is split between chunks', async () => {
    await db.open('app.db');
    const bytes = enc('{"s":"héllo €"}\n');
    chunks = [bytes.slice(0, 8), bytes.slice(8)];                 // cuts the é in two
    expect(await collect(db.queryStream('SELECT s FROM t'))).toEqual([{ s: 'héllo €' }]);
  });

  test('breaking out of the loop cancels the read', async () => {
    await db.open('app.db');
    chunks = [enc('{"i":1}\n{"i":2}\n'), enc('{"i":3}\n'), enc('{"i":4}\n')];
    const seen: number[] = [];
    for await (const row of db.queryStream('SELECT i FROM t')) { seen.push(row.i); if (row.i === 1) break; }
    expect(seen).toEqual([1]);
    expect(calls.some((c) => c.command === 'glyx_stream.cancel')).toBe(true);
  });

  test('an unknown or closed handle says so, before asking the runtime', async () => {
    const h = await db.open('app.db');
    await expect(collect(db.queryStream(99, 'SELECT 1'))).rejects.toThrow('unknown handle 99');
    await db.close(h);
    await expect(collect(db.queryStream(h, 'SELECT 1'))).rejects.toThrow('unknown handle');
    expect(calls.length).toBe(0);
  });

  test('an error from the runtime (a bad path, a bad statement) is the loop\'s error', async () => {
    await db.open('app.db');
    failOpen = 'db path denied: nope';
    await expect(collect(db.queryStream('SELECT 1'))).rejects.toThrow('db path denied');
    failOpen = null;
    failRead = 'db.queryStream: near "SELEKT": syntax error';
    await expect(collect(db.queryStream('SELEKT 1'))).rejects.toThrow('syntax error');
  });

  test('needs the new runner', async () => {
    await db.open('app.db');
    delete g.__glyx_backend_call2;
    await expect(collect(db.queryStream('SELECT 1'))).rejects.toThrow();
  });
});
