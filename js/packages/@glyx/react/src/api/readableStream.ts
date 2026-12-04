// ReadableStream for runtimes that have none (the bare V8 isolate and QuickJS), so code that expects the web's streams can take a Glyx
// stream: `fs.openRead(path)` and a streaming `fetch` body both have `toReadableStream()`.
//
// This is the default (object) reader part of the WHATWG Streams Standard: a queue with a high-water mark and backpressure (`pull` is
// asked for more only while the queue has room or a reader is waiting), `getReader()`, `cancel()`, `tee()`, `ReadableStream.from()`
// and `for await`. It does not have byte streams (`type: 'bytes'`), BYOB readers, `WritableStream`, `TransformStream` or `pipeTo` /
// `pipeThrough`: copy a stream to a file with `fs.pipe`, which does it inside the runtime. Installed on `globalThis` by polyfills.ts
// only when the engine has no ReadableStream.

export interface ReadableStreamSource<R> {
  start?: (controller: ReadableStreamController<R>) => unknown;
  pull?: (controller: ReadableStreamController<R>) => unknown;
  cancel?: (reason?: unknown) => unknown;
  type?: undefined;
}

export interface ReadableStreamStrategy<R> {
  highWaterMark?: number;
  size?: (chunk: R) => number;
}

export interface ReadableStreamController<R> {
  readonly desiredSize: number | null;
  enqueue(chunk: R): void;
  close(): void;
  error(reason?: unknown): void;
}

type State = 'readable' | 'closed' | 'errored';

interface PendingRead<R> {
  resolve: (r: { value: R | undefined; done: boolean }) => void;
  reject: (e: unknown) => void;
}

export class GlyxReadableStream<R = any> {
  /** @internal */ _state: State = 'readable';
  /** @internal */ _error: unknown = undefined;
  /** @internal */ _queue: Array<{ value: R; size: number }> = [];
  /** @internal */ _queueSize = 0;
  /** @internal */ _reads: Array<PendingRead<R>> = [];
  /** @internal */ _reader: GlyxReadableStreamDefaultReader<R> | null = null;
  private _hwm: number;
  private _sizeFn: (chunk: R) => number;
  private _source: ReadableStreamSource<R>;
  private _started = false;
  private _closeRequested = false;
  private _pulling = false;
  private _pullAgain = false;
  private _controller: ReadableStreamController<R>;

  constructor(source: ReadableStreamSource<R> = {}, strategy: ReadableStreamStrategy<R> = {}) {
    if (source.type !== undefined) throw new RangeError("ReadableStream: byte streams (type: 'bytes') are not supported");
    this._source = source;
    this._hwm = strategy.highWaterMark ?? 1;
    this._sizeFn = strategy.size ?? (() => 1);
    if (!(this._hwm >= 0)) throw new RangeError('ReadableStream: highWaterMark must be a number that is not negative');
    const self = this;
    this._controller = {
      get desiredSize() { return self._desiredSize(); },
      enqueue: (chunk) => self._enqueue(chunk),
      close: () => self._close(),
      error: (e) => self._fail(e),
    };
    let started: unknown;
    try { started = source.start?.(this._controller); } catch (e) { this._fail(e); return; }
    Promise.resolve(started).then(
      () => { this._started = true; this._pullIfNeeded(); },
      (e) => this._fail(e),
    );
  }

  get locked(): boolean { return this._reader !== null; }

  getReader(): GlyxReadableStreamDefaultReader<R> {
    if (this._reader) throw new TypeError('ReadableStream: the stream is locked to a reader');
    return new GlyxReadableStreamDefaultReader<R>(this);
  }

  cancel(reason?: unknown): Promise<void> {
    if (this._reader) return Promise.reject(new TypeError('ReadableStream: cannot cancel a locked stream'));
    return this._cancel(reason);
  }

  /** Two streams that each get every chunk. A chunk is read once from this stream; this stream is cancelled when both branches are. */
  tee(): [GlyxReadableStream<R>, GlyxReadableStream<R>] {
    const reader = this.getReader();
    let reading = false;
    let readAgain = false;
    const cancelled = [false, false];
    const reasons: unknown[] = [];
    const branches: Array<ReadableStreamController<R> | null> = [null, null];
    let finish: () => void = () => {};
    const done = new Promise<void>((resolve) => { finish = resolve; });

    const pullBoth = (): Promise<void> => {
      if (reading) { readAgain = true; return Promise.resolve(); }
      reading = true;
      reader.read().then(({ value, done: end }) => {
        reading = false;
        if (end) {
          for (let i = 0; i < 2; i++) if (!cancelled[i]) try { branches[i]!.close(); } catch { /* already closed */ }
          finish();
          return;
        }
        for (let i = 0; i < 2; i++) if (!cancelled[i]) try { branches[i]!.enqueue(value as R); } catch { /* closed meanwhile */ }
        if (readAgain) { readAgain = false; void pullBoth(); }
      }, (e) => {
        reading = false;
        for (let i = 0; i < 2; i++) if (!cancelled[i]) try { branches[i]!.error(e); } catch { /* already errored */ }
        finish();
      });
      return Promise.resolve();
    };
    const cancelBranch = (i: number) => (reason?: unknown) => {
      cancelled[i] = true;
      reasons[i] = reason;
      if (cancelled[0] && cancelled[1]) {
        reader.cancel([reasons[0], reasons[1]]).then(finish, finish);
        return done;
      }
      return Promise.resolve();
    };
    const make = (i: number) => new GlyxReadableStream<R>({
      start: (c) => { branches[i] = c; },
      pull: pullBoth,
      cancel: cancelBranch(i),
    });
    const a = make(0);
    const b = make(1);
    reader.closed.catch(() => {});
    return [a, b];
  }

  values(options: { preventCancel?: boolean } = {}): AsyncIterableIterator<R> {
    const reader = this.getReader();
    return {
      next: async () => {
        const r = await reader.read();
        if (r.done) { reader.releaseLock(); return { value: undefined, done: true }; }
        return { value: r.value as R, done: false };
      },
      return: async () => {
        if (!options.preventCancel) await reader.cancel();
        reader.releaseLock();
        return { value: undefined, done: true };
      },
      [Symbol.asyncIterator]() { return this; },
    };
  }

  [Symbol.asyncIterator](): AsyncIterableIterator<R> { return this.values(); }

  /** A stream of what an iterable or async iterable produces, one value per `pull`. Cancelling it calls the iterator's `return()`. */
  static from<T>(source: Iterable<T> | AsyncIterable<T>): GlyxReadableStream<T> {
    const anySource = source as any;
    const iterator: any = typeof anySource[Symbol.asyncIterator] === 'function'
      ? anySource[Symbol.asyncIterator]()
      : typeof anySource[Symbol.iterator] === 'function'
        ? anySource[Symbol.iterator]()
        : null;
    if (!iterator) throw new TypeError('ReadableStream.from: an iterable or async iterable is required');
    return new GlyxReadableStream<T>({
      async pull(controller) {
        const r = await iterator.next();
        if (r.done) controller.close(); else controller.enqueue(await r.value);
      },
      async cancel(reason) {
        if (typeof iterator.return === 'function') await iterator.return(reason);
      },
    }, { highWaterMark: 0 });
  }

  // ── internals ──────────────────────────────────────────────────────────────

  /** @internal */
  _read(): Promise<{ value: R | undefined; done: boolean }> {
    if (this._state === 'errored') return Promise.reject(this._error);
    if (this._queue.length > 0) {
      const { value, size } = this._queue.shift()!;
      this._queueSize -= size;
      if (this._closeRequested && this._queue.length === 0) this._finishClose();
      else this._pullIfNeeded();
      return Promise.resolve({ value, done: false });
    }
    if (this._state === 'closed') return Promise.resolve({ value: undefined, done: true });
    return new Promise((resolve, reject) => {
      this._reads.push({ resolve, reject });
      this._pullIfNeeded();
    });
  }

  /** @internal */
  _cancel(reason?: unknown): Promise<void> {
    if (this._state === 'closed') return Promise.resolve();
    if (this._state === 'errored') return Promise.reject(this._error);
    this._queue = [];
    this._queueSize = 0;
    this._closeRequested = true;
    this._finishClose();
    try { return Promise.resolve(this._source.cancel?.(reason)).then(() => undefined); } catch (e) { return Promise.reject(e); }
  }

  private _desiredSize(): number | null {
    if (this._state === 'errored') return null;
    if (this._state === 'closed') return 0;
    return this._hwm - this._queueSize;
  }

  private _shouldPull(): boolean {
    if (this._state !== 'readable' || this._closeRequested || !this._started) return false;
    if (this._reads.length > 0) return true;
    return (this._desiredSize() ?? 0) > 0;
  }

  private _pullIfNeeded(): void {
    if (!this._shouldPull() || !this._source.pull) return;
    if (this._pulling) { this._pullAgain = true; return; }
    this._pulling = true;
    let result: unknown;
    try { result = this._source.pull(this._controller); } catch (e) { this._pulling = false; this._fail(e); return; }
    Promise.resolve(result).then(
      () => {
        this._pulling = false;
        if (this._pullAgain) { this._pullAgain = false; this._pullIfNeeded(); }
      },
      (e) => { this._pulling = false; this._fail(e); },
    );
  }

  private _enqueue(chunk: R): void {
    if (this._closeRequested || this._state !== 'readable') throw new TypeError('ReadableStream: cannot enqueue on a closed or errored stream');
    const waiting = this._reads.shift();
    if (waiting) {
      waiting.resolve({ value: chunk, done: false });
    } else {
      let size = 1;
      try { size = this._sizeFn(chunk); } catch (e) { this._fail(e); throw e; }
      this._queue.push({ value: chunk, size });
      this._queueSize += size;
    }
    this._pullIfNeeded();
  }

  private _close(): void {
    if (this._closeRequested || this._state !== 'readable') throw new TypeError('ReadableStream: cannot close a closed or errored stream');
    this._closeRequested = true;
    if (this._queue.length === 0) this._finishClose();
  }

  private _finishClose(): void {
    if (this._state !== 'readable') return;
    this._state = 'closed';
    for (const r of this._reads.splice(0)) r.resolve({ value: undefined, done: true });
    this._reader?._settleClosed(true);
  }

  private _fail(e: unknown): void {
    if (this._state !== 'readable') return;
    this._state = 'errored';
    this._error = e;
    this._queue = [];
    this._queueSize = 0;
    for (const r of this._reads.splice(0)) r.reject(e);
    this._reader?._settleClosed(false, e);
  }
}

export class GlyxReadableStreamDefaultReader<R = any> {
  private _stream: GlyxReadableStream<R> | null;
  private _closedResolve!: () => void;
  private _closedReject!: (e: unknown) => void;
  readonly closed: Promise<void>;

  constructor(stream: GlyxReadableStream<R>) {
    if (stream._reader) throw new TypeError('ReadableStream: the stream is locked to a reader');
    this._stream = stream;
    stream._reader = this;
    this.closed = new Promise<void>((resolve, reject) => { this._closedResolve = resolve; this._closedReject = reject; });
    if (stream._state === 'closed') this._closedResolve();
    else if (stream._state === 'errored') { this._closedReject(stream._error); this.closed.catch(() => {}); }
  }

  /** @internal */
  _settleClosed(ok: boolean, e?: unknown): void {
    if (ok) this._closedResolve(); else { this._closedReject(e); this.closed.catch(() => {}); }
  }

  read(): Promise<{ value: R | undefined; done: boolean }> {
    if (!this._stream) return Promise.reject(new TypeError('ReadableStream reader: the lock was released'));
    return this._stream._read();
  }

  cancel(reason?: unknown): Promise<void> {
    if (!this._stream) return Promise.reject(new TypeError('ReadableStream reader: the lock was released'));
    return this._stream._cancel(reason);
  }

  releaseLock(): void {
    const stream = this._stream;
    if (!stream) return;
    // A read still waiting is rejected, as the standard says.
    for (const r of stream._reads.splice(0)) r.reject(new TypeError('ReadableStream reader: the lock was released'));
    stream._reader = null;
    this._stream = null;
  }
}

/**
 * A ReadableStream over any async iterable of chunks, with `cancel()` forwarded: this is what `toReadableStream()` on a Glyx stream
 * uses. One chunk is asked for at a time (`highWaterMark: 0`, so nothing is read ahead of the consumer), so memory stays as flat as with
 * `for await`.
 */
export function readableStreamFrom<T>(source: AsyncIterable<T>, cancel?: () => Promise<void> | void): GlyxReadableStream<T> {
  const iterator = source[Symbol.asyncIterator]();
  return new GlyxReadableStream<T>({
    async pull(controller) {
      const r = await iterator.next();
      if (r.done) controller.close(); else controller.enqueue(r.value);
    },
    async cancel() {
      if (cancel) await cancel();
      else if (typeof iterator.return === 'function') await iterator.return();
    },
  }, { highWaterMark: 0 });
}
