import { statSync } from 'node:fs';
import { Diagnostic } from './diagnostic.ts';
import type { Document } from './document.ts';
import { EngineError, InvalidArgumentError, RenderError, UnknownMessageError, typeName } from './errors.ts';
import { locateBinary } from './internal/binary.ts';
import { delay, encodeFrame, type Frame, type Header } from './internal/channel.ts';
import { RUNNER, type RunnerOptions } from './internal/runner.ts';
import { PROTOCOL, VERSION } from './internal/version.ts';
import { Worker } from './internal/worker.ts';
import type { Merge } from './merge.ts';
import type { Pdf } from './pdf.ts';
import type { Sign } from './sign.ts';

/**
 * How much of its sandbox the worker is in: `on`, `partial` (the kernel lacks Landlock or
 * seccomp) or `off` (turned off, or not Linux).
 */
export type Sandbox = 'on' | 'partial' | 'off';

export interface EngineOptions {
  /**
   * The path of the fagus binary. Found through FAGUS_BINARY, the platform package npm installed
   * with this package, or the PATH if left out.
   */
  readonly binary?: string | undefined;
  /**
   * Directories with fonts (TTF, OTF, TTC, OTC, WOFF, WOFF2), searched with their
   * subdirectories; each must exist.
   */
  readonly fontDirectories?: readonly string[] | undefined;
  /** The family of `sans-serif`. */
  readonly sansSerif?: string | undefined;
  /** The family of `serif`. */
  readonly serif?: string | undefined;
  /** The family of `monospace`. */
  readonly monospace?: string | undefined;
  /**
   * Seconds to wait for each answer of the worker, and for each answer of a callback to a question
   * of the worker (a resolver, a signer, a timestamp, revocation data), before the worker is
   * stopped and the request fails; 60 if left out.
   */
  readonly timeout?: number | undefined;
  /** Whether the fonts installed on the system serve too, as in Chrome (the output then depends on the machine). */
  readonly systemFonts?: boolean | undefined;
  /**
   * The language of the texts form controls show of their own (button labels, date formats)
   * where documents give no `lang`, e.g. `de-DE`; en-US if left out.
   */
  readonly locale?: string | undefined;
  /** The documents a worker renders before it is replaced by a new one; no limit if left out. */
  readonly maxDocuments?: number | undefined;
  /**
   * Megabytes of resident memory above which a worker is replaced after a document, as far as the
   * system tells the worker (Linux: now, macOS and FreeBSD: at its peak; not Windows).
   */
  readonly maxMemory?: number | undefined;
  /**
   * Receives warnings, such as a binary of another release than this package; given to
   * `process.emitWarning()` if left out.
   */
  readonly onWarning?: ((message: string) => void) | undefined;
  /** Whether the worker renders in its sandbox on Linux (docs/cli.md#sandbox); true if left out. */
  readonly sandbox?: boolean | undefined;
  /**
   * Directories the sandboxed worker may read besides fonts on Linux (`--allow-read`,
   * docs/cli.md#sandbox); every file if left out or empty.
   */
  readonly allowRead?: readonly string[] | undefined;
  /**
   * Megabytes a document may take, all its parts together (an estimate); one that needs more
   * fails with `limit.memory`. 2048 if left out, none if 0.
   */
  readonly memoryBudget?: number | undefined;
  /**
   * Seconds a document may take in all; one that takes longer fails with `limit.time` and the
   * worker goes on. A tenth less than `timeout` if left out, so that the worker ends the document
   * before the engine stops it; none if 0.
   */
  readonly timeLimit?: number | undefined;
}

export interface RenderOptions {
  /**
   * Cancels the render: one that waits for its turn never starts, and one that runs stops the
   * worker, which the next request replaces. It fails with the signal's reason.
   */
  readonly signal?: AbortSignal | undefined;
}

/**
 * A frame the caller sends back to a message of the worker.
 *
 * @internal
 */
export interface Reply {
  readonly kind: string;
  readonly header?: Header;
  readonly blobs?: readonly Uint8Array[];
}

/**
 * What a request knows of the worker that answers it.
 *
 * @internal
 */
export interface WorkerInfo {
  /** The path of the binary. */
  readonly binary: string;
  /** The version its hello named, empty if none. */
  readonly version: string;
  readonly sandbox: Sandbox;
}

/**
 * @internal
 */
export interface ExchangeOptions {
  /**
   * Answers a message of the worker that comes before its answer (`?`, `Q`, `S`, `T`, `V`) with
   * the frame to send back. Undefined for a message the request does not expect, which stops the
   * worker. What it throws stops the worker too, and the request fails with it. An answer that
   * takes longer than the engine's `timeout` stops the worker as well, and the request fails with
   * an {@link EngineError}.
   */
  readonly onMessage?: ((message: Frame) => Reply | undefined | Promise<Reply | undefined>) | undefined;
  /**
   * Looks at the worker once it has started, before anything is sent, and throws to refuse the
   * request, as merging does for a binary older than merging. The worker goes on.
   */
  readonly check?: ((worker: WorkerInfo) => void) | undefined;
  /**
   * Cancels the request: one that waits for its turn never starts, and one that runs stops its
   * worker, which the next request replaces. It fails with the signal's reason.
   */
  readonly signal?: AbortSignal | undefined;
}

/** What `#inTime()` of the engine resolves with for a callback that did not answer in time. */
const LATE: unique symbol = Symbol('late');

/** Seconds a worker gets to end after its input is closed, before it is terminated. */
const GRACE = 2;

/** The message of an `E` without one, by the request it answers. */
const FAILURES: Readonly<Record<string, string>> = {
  R: 'The document could not be rendered.',
  M: 'The PDFs could not be merged.',
  G: 'The PDF could not be signed.',
};

/**
 * The binaries of another release this process has warned about, by path and version, so that
 * each is reported once rather than with every worker.
 */
const warned = new Set<string>();

/**
 * The fagus binary, running as a worker process. The process starts with the first request and
 * keeps running, with its fonts and caches warm, until the engine is closed: one engine serves
 * every document of a server.
 *
 * The worker does one request at a time; requests made at once wait for their turn, in order.
 * While none runs, the worker does not keep Node running, so a script ends without `close()`.
 */
export class Engine {
  /** The protocol of the worker (docs/protocol.md) that this package speaks. */
  static readonly PROTOCOL: number = PROTOCOL;

  readonly #binary: string | undefined;
  readonly #fontDirectories: readonly string[];
  readonly #sansSerif: string | undefined;
  readonly #serif: string | undefined;
  readonly #monospace: string | undefined;
  readonly #timeout: number;
  readonly #systemFonts: boolean;
  readonly #locale: string | undefined;
  readonly #maxDocuments: number | undefined;
  readonly #maxMemory: number | undefined;
  readonly #onWarning: ((message: string) => void) | undefined;
  readonly #sandbox: boolean;
  readonly #allowRead: readonly string[];
  readonly #memoryBudget: number | undefined;
  readonly #timeLimit: number | undefined;
  readonly #runner: readonly string[] | undefined;

  #worker: Worker | undefined;

  /** Workers replaced by a new one, until they have ended, by the promise of their end. */
  readonly #retiring = new Map<Worker, Promise<void>>();

  #requests = 0;

  /** The fonts added with {@link Engine.addFont}, for a new worker. */
  readonly #fonts: Uint8Array[] = [];

  /** The end of the last request in line; each request starts when the one before has ended. */
  #queue: Promise<void> = Promise.resolve();

  /** The requests that run or wait for their turn. */
  #pending = 0;

  /**
   * @throws InvalidArgumentError for an option of the wrong type or out of range
   */
  constructor(options: EngineOptions = {}) {
    if (typeof options !== 'object' || options === null || Array.isArray(options)) {
      throw InvalidArgumentError.engineOptions(options);
    }
    const runner = (options as RunnerOptions)[RUNNER];
    const timeout = option(options, 'timeout', 'a number of seconds above 0', (value) => isFiniteNumber(value) && value > 0) ?? 60;
    const fontDirectories = option(options, 'fontDirectories', 'an array of paths (strings that are not empty)', isPathList);
    const allowRead = option(options, 'allowRead', 'an array of paths (strings that are not empty)', isPathList);
    this.#binary = option(options, 'binary', 'a path (a string that is not empty)', (value) => typeof value === 'string' && value !== '');
    this.#fontDirectories = [...(fontDirectories ?? [])];
    this.#sansSerif = option(options, 'sansSerif', 'a string', isString);
    this.#serif = option(options, 'serif', 'a string', isString);
    this.#monospace = option(options, 'monospace', 'a string', isString);
    this.#timeout = timeout;
    this.#systemFonts = option(options, 'systemFonts', 'a boolean', isBoolean) ?? false;
    this.#locale = option(options, 'locale', 'a string', isString);
    this.#maxDocuments = option(options, 'maxDocuments', 'a whole number of at least 1', isPositiveInteger);
    this.#maxMemory = option(options, 'maxMemory', 'a whole number of megabytes of at least 1', isPositiveInteger);
    this.#onWarning = option(options, 'onWarning', 'a function', (value) => typeof value === 'function');
    this.#sandbox = option(options, 'sandbox', 'a boolean', isBoolean) ?? true;
    this.#allowRead = [...(allowRead ?? [])];
    this.#memoryBudget = option(options, 'memoryBudget', 'a number of megabytes of at least 0', (value) => isFiniteNumber(value) && value >= 0);
    this.#timeLimit = option(options, 'timeLimit', 'a number of seconds of at least 0', (value) => isFiniteNumber(value) && value >= 0);
    this.#runner = runner === undefined ? undefined : [...runner];
  }

  /**
   * The version of the running binary.
   */
  version(): Promise<string> {
    return this.#enqueue(async () => (await this.#start()).version);
  }

  /**
   * How much of its sandbox the running worker is in.
   */
  sandbox(): Promise<Sandbox> {
    return this.#enqueue(async () => (await this.#start()).sandbox);
  }

  /**
   * Adds a font (TTF, OTF, TTC, WOFF, WOFF2) for all later documents. Resolves with the number of
   * faces in it. The engine keeps a copy of the font and hands it to the worker again whenever a
   * new one starts.
   */
  addFont(data: Uint8Array): Promise<number> {
    if (!(data instanceof Uint8Array)) {
      return Promise.reject(new TypeError(`addFont() takes the bytes of a font file, a Uint8Array (or a Buffer), not ${typeName(data)}.`));
    }
    const font = new Uint8Array(data);

    return this.#enqueue(async () => {
      const faces = await this.#sendFont(await this.#start(), font);
      this.#fonts.push(font);

      return faces;
    });
  }

  /**
   * Renders a document with this engine; `document.render(engine)` does the same.
   */
  render(document: Document, options: RenderOptions = {}): Promise<Pdf> {
    return document.render(this, options);
  }

  /**
   * Merges PDFs with this engine; `merge.render(engine)` does the same.
   *
   * @throws EngineError when the binary is older than merging (1.2.0), or than keeping the links
   *   or tags it is asked to keep (1.3.0); nothing is sent then, and the worker goes on
   */
  merge(merge: Merge, options: RenderOptions = {}): Promise<Pdf> {
    return merge.render(this, options);
  }

  /**
   * Signs a finished PDF with this engine; `sign.render(engine)` does the same.
   *
   * @throws EngineError when the binary is older than signing finished PDFs (1.4.0); nothing is
   *   sent then, and the worker goes on
   */
  sign(sign: Sign, options: RenderOptions = {}): Promise<Pdf> {
    return sign.render(this, options);
  }

  /**
   * Stops the worker process once the requests made before have ended; a later request starts a
   * new one. The worker ends when its input closes; one that has not ended after two seconds is
   * terminated.
   */
  close(): Promise<void> {
    return this.#enqueue(async () => {
      const worker = this.#worker;
      this.#worker = undefined;
      await Promise.all([worker === undefined ? undefined : this.#shutDown(worker, true), ...this.#retiring.values()]);
    });
  }

  /** Closes the engine at the end of an `await using` block. */
  [Symbol.asyncDispose](): Promise<void> {
    return this.close();
  }

  /**
   * Sends a request (`R`, `M`, `G`) when its turn comes, answers what the worker asks in between
   * through `onMessage`, and resolves with the worker's answer, a `P`: its header and the PDF as
   * its first data block.
   *
   * The engine gives the request its `id` and adds its limits (`memoryBudget`, `timeLimit`)
   * where the header has none. An `E` with an `id` rejects with a {@link RenderError} with its
   * message and diagnostics, and the worker goes on. An `E` without `id` rejects with an
   * {@link UnknownMessageError}: the worker does not know the request, and goes on. Anything else
   * that goes wrong (a timeout, a message the request does not expect, a worker that ends) stops
   * the worker, and the next request starts a new one.
   *
   * @internal
   */
  exchange(kind: string, header: Header, blobs: readonly Uint8Array[] = [], options: ExchangeOptions = {}): Promise<Frame> {
    const { signal } = options;

    return this.#enqueue(async () => {
      const worker = await this.#start(signal);
      options.check?.({ binary: worker.binary, version: worker.version, sandbox: worker.sandbox });
      const request: Header = { id: 0, ...header };
      request['id'] = ++this.#requests;
      for (const [name, value] of Object.entries(this.#limits())) {
        if (!(name in request)) {
          request[name] = value;
        }
      }
      // Encoded before anything is sent: a request the worker would refuse to read leaves it
      // as it is.
      const parts = encodeFrame(kind, request, blobs);

      return this.#converse(worker, kind, parts, options);
    }, signal);
  }

  async #converse(worker: Worker, kind: string, parts: readonly Uint8Array[], options: ExchangeOptions): Promise<Frame> {
    const { onMessage, signal } = options;
    signal?.throwIfAborted();
    let stopped: Promise<never> | undefined;
    let abort: (() => void) | undefined;
    // The error of a callback that took too long: it says all there is to say, the error output
    // of the worker that waited for it has nothing to add.
    let late: EngineError | undefined;
    if (signal !== undefined) {
      stopped = new Promise<never>((_, reject) => {
        abort = () => {
          this.#stop(worker, signal.reason);
          reject(signal.reason);
        };
      });
      stopped.catch(() => {});
      signal.addEventListener('abort', abort!, { once: true });
    }
    try {
      await worker.channel.send(parts);
      for (;;) {
        const frame = await worker.channel.read();
        if (frame.kind === 'P') {
          this.#answered(worker, frame.header);

          return frame;
        }
        if (frame.kind === 'E') {
          const message = typeof frame.header['message'] === 'string' ? frame.header['message'] : '';
          // A worker that does not know the request answers without its `id`, and goes on.
          if (frame.header['id'] === undefined || frame.header['id'] === null) {
            throw new UnknownMessageError(kind, worker.binary, worker.version, message);
          }
          this.#answered(worker, frame.header);
          throw new RenderError(
            message === '' ? (FAILURES[kind] ?? 'The request failed.') : message,
            Diagnostic.listFromJson(frame.header['diagnostics']),
          );
        }
        // A callback that waits for something that never comes must not hold up the request, the
        // requests after it and close(): it gets the time the worker gets for an answer, and the
        // request ends when it is cancelled.
        const answer = onMessage?.(frame);
        const reply = answer === undefined ? undefined : await this.#inTime(answer, stopped);
        if (reply === LATE) {
          late = EngineError.unanswered(frame.kind, this.#timeout);
          throw late;
        }
        if (reply === undefined) {
          throw EngineError.unexpected(frame.kind);
        }
        await worker.channel.write(reply.kind, reply.header ?? {}, reply.blobs ?? []);
      }
    } catch (error) {
      if (error instanceof RenderError || error instanceof UnknownMessageError) {
        throw error;
      }
      if (error === late) {
        this.#stop(worker);
        throw error;
      }
      // Whatever happened in between, the worker may still be rendering or wait for an answer:
      // it is stopped, and the next request starts a new one.
      const reported = error instanceof EngineError ? await this.#withOutput(worker, error) : error;
      this.#stop(worker);
      throw reported;
    } finally {
      if (abort !== undefined) {
        signal?.removeEventListener('abort', abort);
      }
    }
  }

  /**
   * The answer of a callback, or {@link LATE} when the engine's `timeout` passes first; rejects
   * when the request is cancelled (`stopped`) before either.
   */
  async #inTime<T>(answer: T | Promise<T>, stopped: Promise<never> | undefined): Promise<T | typeof LATE> {
    let timer: NodeJS.Timeout | undefined;
    const deadline = new Promise<typeof LATE>((resolve) => {
      timer = setTimeout(() => resolve(LATE), delay(this.#timeout));
    });
    try {
      return await Promise.race(stopped === undefined ? [answer, deadline] : [answer, deadline, stopped]);
    } finally {
      clearTimeout(timer);
    }
  }

  /**
   * The memory budget (bytes) and time limit (milliseconds) of a request, 0 for none.
   */
  #limits(): { timeLimit: number; memoryBudget?: number } {
    const seconds = this.#timeLimit ?? this.#timeout * 0.9;
    const limits: { timeLimit: number; memoryBudget?: number } = { timeLimit: Math.round(seconds * 1_000_000) / 1000 };
    if (this.#memoryBudget !== undefined) {
      limits.memoryBudget = Math.round(this.#memoryBudget * 1024 * 1024);
    }

    return limits;
  }

  /**
   * Counts a document the worker has answered, and replaces the worker when it has rendered as
   * many documents as it may or has grown beyond the memory it may have: it is closed, and the
   * next request starts a new one.
   */
  #answered(worker: Worker, reply: Header): void {
    worker.documents++;
    // The resident size now where the worker knows it (Linux), else the peak (macOS, FreeBSD).
    const rss = reply['rss'];
    const maxRss = reply['maxRss'];
    const resident = typeof rss === 'number' ? rss : typeof maxRss === 'number' ? maxRss : undefined;
    if (
      (this.#maxDocuments !== undefined && worker.documents >= this.#maxDocuments)
      || (this.#maxMemory !== undefined && resident !== undefined && resident > this.#maxMemory * 1024 * 1024)
    ) {
      this.#retire(worker);
    }
  }

  /**
   * Ends a worker in the background, so that the next request need not wait for it.
   */
  #retire(worker: Worker): void {
    if (this.#worker === worker) {
      this.#worker = undefined;
    }
    const ended = this.#shutDown(worker, false).finally(() => this.#retiring.delete(worker));
    this.#retiring.set(worker, ended);
  }

  /**
   * Closes the input of a worker and waits for it to end; one that has not ended after the grace
   * period is terminated. `ref` keeps Node running for it, as for `close()`, which is awaited.
   */
  async #shutDown(worker: Worker, ref: boolean): Promise<void> {
    worker.end();
    if (!(await worker.settled(GRACE * 1000, ref))) {
      worker.kill();
      await worker.settled(GRACE * 1000, ref);
    }
  }

  /**
   * Terminates a worker at once, for one that may be busy or stuck; the next request starts a new
   * one.
   */
  #stop(worker: Worker, reason?: unknown): void {
    worker.kill(reason);
    if (this.#worker === worker) {
      this.#worker = undefined;
    }
  }

  async #start(signal?: AbortSignal): Promise<Worker> {
    const current = this.#worker;
    if (current?.alive) {
      return current;
    }
    if (current !== undefined) {
      this.#stop(current);
    }
    // The worker would end at once, with a message that is hard to read.
    for (const directory of this.#fontDirectories) {
      if (!isDirectory(directory)) {
        throw EngineError.fontDirectoryNotFound(directory);
      }
    }
    const runner = this.#runner;
    const binary = runner === undefined ? locateBinary(this.#binary) : (this.#binary ?? '');
    // Each value joined to its option with `=`, so that a value that begins with `-`, as a
    // directory `-fonts` or a family `-Foo`, is not taken for an option.
    const args = ['worker'];
    for (const directory of this.#fontDirectories) {
      args.push(`--font-dir=${directory}`);
    }
    if (this.#systemFonts) {
      args.push('--system-fonts');
    }
    if (this.#locale !== undefined && this.#locale !== '') {
      args.push(`--locale=${this.#locale}`);
    }
    for (const [option, family] of [['--sans-serif', this.#sansSerif], ['--serif', this.#serif], ['--monospace', this.#monospace]] as const) {
      if (family !== undefined) {
        args.push(`${option}=${family}`);
      }
    }
    if (!this.#sandbox) {
      args.push('--no-sandbox');
    }
    for (const directory of this.#allowRead) {
      args.push(`--allow-read=${directory}`);
    }
    const [command, ...prefix] = runner ?? [binary];
    const worker = Worker.spawn(command ?? binary, runner === undefined ? args : [...prefix, binary, ...args], binary, this.#timeout);
    const abort = (): void => worker.kill(signal?.reason);
    signal?.addEventListener('abort', abort, { once: true });
    try {
      const { kind, header: hello } = await worker.channel.read();
      const version = kind === 'H' && typeof hello['version'] === 'string' ? hello['version'] : undefined;
      if (kind !== 'H' || hello['protocol'] !== PROTOCOL) {
        throw EngineError.incompatible(kind === 'H' ? hello['protocol'] : undefined, binary, version);
      }
      worker.version = version ?? '';
      worker.sandbox = hello['sandbox'] === 'on' || hello['sandbox'] === 'partial' ? hello['sandbox'] : 'off';
      for (const font of this.#fonts) {
        await this.#sendFont(worker, font);
      }
    } catch (error) {
      const reported = error instanceof EngineError ? await this.#withOutput(worker, error) : error;
      worker.kill();
      throw reported;
    } finally {
      signal?.removeEventListener('abort', abort);
    }
    if (worker.version !== VERSION) {
      this.#warnOnce(binary, worker.version);
    }
    this.#worker = worker;

    return worker;
  }

  /**
   * Warns that the binary is of another release than this package, once per binary and version
   * in this process.
   */
  #warnOnce(binary: string, version: string): void {
    const key = `${binary}\0${version}`;
    if (warned.has(key)) {
      return;
    }
    warned.add(key);
    const message = EngineError.otherRelease(binary, version === '' ? 'unknown' : version);
    if (this.#onWarning === undefined) {
      process.emitWarning(message, { type: 'FagusWarning', code: 'FAGUS_OTHER_RELEASE' });
    } else {
      this.#onWarning(message);
    }
  }

  /**
   * Sends a font to the worker and resolves with the number of faces it found.
   */
  async #sendFont(worker: Worker, data: Uint8Array): Promise<number> {
    const parts = encodeFrame('F', {}, [data]);
    let frame: Frame;
    try {
      await worker.channel.send(parts);
      frame = await worker.channel.read();
      if (frame.kind !== 'K' && frame.kind !== 'E') {
        throw EngineError.unexpected(frame.kind);
      }
    } catch (error) {
      const reported = error instanceof EngineError ? await this.#withOutput(worker, error) : error;
      this.#stop(worker);
      throw reported;
    }
    if (frame.kind === 'E') {
      const message = frame.header['message'];
      throw new EngineError(typeof message === 'string' && message !== '' ? message : 'The font could not be read.');
    }
    const faces = frame.header['faces'];

    return typeof faces === 'number' ? faces : 0;
  }

  /**
   * The error with the worker's exit code, if it has ended, and what it wrote to its error output
   * since the last error.
   */
  async #withOutput(worker: Worker, error: EngineError): Promise<EngineError> {
    const spawnError = worker.spawnError;
    if (spawnError !== undefined) {
      return EngineError.notStarted(worker.binary, spawnError.message, spawnError);
    }
    // A worker that closed its output is about to end.
    await worker.settled(100);
    const details: string[] = [];
    const exit = worker.exit;
    if (exit?.code !== undefined && exit.code !== null) {
      details.push(`It exited with code ${exit.code}.`);
    } else if (exit?.signal !== undefined && exit.signal !== null) {
      details.push(`It was ended by ${exit.signal}.`);
    }
    const output = worker.takeErrors().trim();
    if (output !== '') {
      details.push(output);
    }

    return details.length === 0 ? error : new EngineError(`${error.message} ${details.join(' ')}`, { cause: error });
  }

  /**
   * Runs a task when the tasks before it have ended. While tasks run or wait, the worker keeps
   * Node running; while none do, it does not.
   */
  #enqueue<T>(task: () => Promise<T>, signal?: AbortSignal): Promise<T> {
    if (signal?.aborted) {
      return Promise.reject(signal.reason);
    }
    if (this.#pending++ === 0) {
      this.#hold(true);
    }
    const turn = this.#queue.then(() => {
      signal?.throwIfAborted();

      return task();
    });
    this.#queue = turn.then(
      () => this.#release(),
      () => this.#release(),
    );
    if (signal === undefined) {
      return turn;
    }

    // A request that waits for its turn fails as soon as it is cancelled; its turn passes.
    return new Promise<T>((resolve, reject) => {
      const abort = (): void => reject(signal.reason);
      signal.addEventListener('abort', abort, { once: true });
      turn.then(resolve, reject).finally(() => signal.removeEventListener('abort', abort));
    });
  }

  #release(): void {
    if (--this.#pending === 0) {
      this.#hold(false);
    }
  }

  #hold(keep: boolean): void {
    this.#worker?.ref(keep);
    for (const worker of this.#retiring.keys()) {
      worker.ref(keep);
    }
  }
}

/**
 * An option of the engine, undefined if it is left out (or null, as in a configuration file);
 * a value that `valid` refuses throws an InvalidArgumentError that says what it must be.
 */
function option<K extends keyof EngineOptions>(
  options: EngineOptions,
  name: K,
  expected: string,
  valid: (value: unknown) => boolean,
): Exclude<EngineOptions[K], undefined> | undefined {
  const value: unknown = options[name];
  if (value === undefined || value === null) {
    return undefined;
  }
  if (!valid(value)) {
    throw InvalidArgumentError.engineOption(name, expected, value);
  }

  return value as Exclude<EngineOptions[K], undefined>;
}

function isPathList(value: unknown): value is readonly string[] {
  return Array.isArray(value) && value.every((directory) => typeof directory === 'string' && directory !== '');
}

function isString(value: unknown): value is string {
  return typeof value === 'string';
}

function isBoolean(value: unknown): value is boolean {
  return typeof value === 'boolean';
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}

function isPositiveInteger(value: unknown): value is number {
  return Number.isInteger(value) && (value as number) >= 1;
}

function isDirectory(path: string): boolean {
  try {
    return statSync(path).isDirectory();
  } catch {
    return false;
  }
}
