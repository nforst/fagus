import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { Diagnostic } from '../src/diagnostic.ts';
import { Engine, type EngineOptions } from '../src/engine.ts';
import { EngineError, InvalidArgumentError, RenderError, UnknownMessageError } from '../src/errors.ts';
import { RUNNER } from '../src/internal/runner.ts';
import { VERSION } from '../src/internal/version.ts';
import { ended, fake, fakeEngine, nodeEngine, parse, render, running } from './fixtures/fake.ts';

const MB = 1024 * 1024;

const installHint = 'Use the binary that comes with the package (leave out the `binary` option and FAGUS_BINARY), '
  + `or point them at the binary of version ${VERSION}.`;

/** Renders `count` documents one after the other and returns the process and number of each. */
async function renderMany(engine: Engine, count: number): Promise<[number, number][]> {
  const documents: [number, number][] = [];
  for (let i = 0; i < count; i++) {
    const { pid, n } = await render(engine);
    documents.push([pid, n]);
  }

  return documents;
}

describe('engine', () => {
  it('refuses a binary of another protocol', async () => {
    const binary = fake({ protocol: 2, version: '9.0.0' });
    const engine = nodeEngine(binary);

    await assert.rejects(
      render(engine),
      new EngineError(`The fagus binary \`${binary}\` (version 9.0.0) speaks protocol 2; this package, fagus ${VERSION}, needs protocol 1. ${installHint}`),
    );
  });

  it('refuses a program that does not greet as a worker', async () => {
    const binary = fake({ greet: false });
    const engine = nodeEngine(binary, { timeout: 0.3 });

    await assert.rejects(engine.version(), {
      name: 'EngineError',
      message: 'The fagus worker did not answer within 0.3 seconds and was stopped.',
    });
  });

  it('warns once about a binary of another release', async () => {
    const binary = fake({ version: '0.0.1' });
    const warnings: string[] = [];
    const onWarning = (message: string): void => {
      warnings.push(message);
    };
    const engine = nodeEngine(binary, { onWarning });

    assert.match((await render(engine)).args.join(' '), /^worker/, 'it renders');
    await engine.close();
    await render(engine);
    await nodeEngine(binary, { onWarning }).version();
    await engine.close();

    assert.equal(warnings.length, 1, 'once per binary and version in a process');
    assert.equal(
      warnings[0],
      `The fagus binary \`${binary}\` is version 0.0.1, this package fagus ${VERSION}. Both speak protocol 1, so documents render, `
        + `but a binary of another release ignores options newer than itself and may lay out differently. ${installHint}`,
    );
  });

  it('does not warn about the binary of its release', async () => {
    const warnings: string[] = [];
    const engine = fakeEngine({}, { onWarning: (message) => warnings.push(message) });

    assert.equal(await engine.version(), VERSION);
    assert.deepEqual(warnings, []);
    await engine.close();
  });

  it('gives warnings to process.emitWarning() by default', async () => {
    const warnings: Error[] = [];
    const listen = (warning: Error): void => {
      warnings.push(warning);
    };
    process.on('warning', listen);
    try {
      const engine = fakeEngine({ version: '0.0.2' });
      await engine.version();
      await engine.close();
      await new Promise((resolve) => setImmediate(resolve));
    } finally {
      process.off('warning', listen);
    }

    assert.equal(warnings.length, 1);
    assert.equal(warnings[0]?.name, 'FagusWarning');
    assert.equal((warnings[0] as NodeJS.ErrnoException).code, 'FAGUS_OTHER_RELEASE');
    assert.match(warnings[0]?.message ?? '', /is version 0\.0\.2, this package fagus /);
  });

  it('tells the version and the sandbox of the worker', async () => {
    const engine = fakeEngine({ version: '1.2.3', sandbox: 'partial' }, { onWarning: () => {} });

    assert.equal(await engine.version(), '1.2.3');
    assert.equal(await engine.sandbox(), 'partial');
    await engine.close();
  });

  it('starts the worker with its options', async () => {
    const directory = fileURLToPath(new URL('.', import.meta.url));
    const engine = fakeEngine({}, {
      fontDirectories: [directory],
      systemFonts: true,
      locale: 'de-DE',
      sansSerif: 'Inter',
      serif: 'Lora',
      monospace: 'Iosevka',
      sandbox: false,
      allowRead: [directory],
    });

    // Each value joined to its option, so that one that begins with `-` is not taken for an option.
    assert.deepEqual((await render(engine)).args, [
      'worker', `--font-dir=${directory}`, '--system-fonts', '--locale=de-DE',
      '--sans-serif=Inter', '--serif=Lora', '--monospace=Iosevka', '--no-sandbox',
      `--allow-read=${directory}`,
    ]);
    await engine.close();

    const dashed = fakeEngine({}, { sansSerif: '-Foo', locale: '', allowRead: ['-assets'] });
    assert.deepEqual((await render(dashed)).args, ['worker', '--sans-serif=-Foo', '--allow-read=-assets'], 'an empty locale is left out');
    await dashed.close();
  });

  it('keeps the runner of its tests out of its options', async () => {
    // Only the symbol of a module the package does not export sets it: a property `runner`, as
    // configuration spread into the options could bring, is no option.
    const binary = fake();
    const options = { binary, runner: [process.execPath] } as EngineOptions;

    await assert.rejects(new Engine(options).version(), (error) => {
      assert.ok(error instanceof EngineError);
      assert.ok(error.message.startsWith(`The fagus binary \`${binary}\` could not be started.`), error.message);

      return true;
    });
    assert.ok(!(Object.values(await import('../src/index.ts')) as unknown[]).includes(RUNNER), 'the package does not export the symbol');
  });

  it('refuses a font directory that does not exist', async () => {
    const engine = fakeEngine({}, { fontDirectories: ['/does/not/exist'] });

    await assert.rejects(
      engine.version(),
      new EngineError("The font directory `/does/not/exist` does not exist. Create it or remove it from the engine's font directories."),
    );
  });

  it('replaces a worker after as many documents as it may render', async () => {
    const engine = fakeEngine({}, { maxDocuments: 2 });
    await engine.addFont(Buffer.from('font'));

    const documents = await renderMany(engine, 5);

    assert.deepEqual(documents.map(([, n]) => n), [1, 2, 1, 2, 1]);
    const [first, second, third, fourth, fifth] = documents.map(([pid]) => pid);
    assert.equal(first, second);
    assert.notEqual(second, third);
    assert.equal(third, fourth);
    assert.notEqual(fourth, fifth);
    assert.ok(await ended(first ?? 0), 'the replaced worker ends');
    await engine.close();
  });

  it('replaces a worker that has grown beyond its memory', async () => {
    // Linux tells the size now: it grows with the second document and the third.
    let engine = fakeEngine({ memory: { rss: [10 * MB, 20 * MB, 21 * MB], maxRss: [50 * MB] } }, { maxMemory: 20 });
    assert.deepEqual((await renderMany(engine, 6)).map(([, n]) => n), [1, 2, 3, 1, 2, 3], 'replaced after the third, above 20 MB now');
    await engine.close();

    // macOS tells the peak only.
    engine = fakeEngine({ memory: { maxRss: [10 * MB, 30 * MB] } }, { maxMemory: 20 });
    assert.deepEqual((await renderMany(engine, 4)).map(([, n]) => n), [1, 2, 1, 2], 'replaced after the second, above 20 MB at its peak');
    await engine.close();

    // A worker that does not tell (Windows) keeps running.
    engine = fakeEngine({}, { maxMemory: 20 });
    assert.deepEqual((await renderMany(engine, 3)).map(([, n]) => n), [1, 2, 3]);
    await engine.close();
  });

  it('refuses limits below one', () => {
    assert.throws(
      () => new Engine({ maxDocuments: 0 }),
      new InvalidArgumentError("The engine's maxDocuments must be a whole number of at least 1, or left out, not 0."),
    );
    assert.throws(() => new Engine({ maxMemory: 1.5 }), InvalidArgumentError);
  });

  it('refuses negative budgets and timeouts that are none', () => {
    assert.throws(
      () => new Engine({ timeLimit: -1 }),
      new InvalidArgumentError("The engine's timeLimit must be a number of seconds of at least 0, or left out, not -1."),
    );
    assert.throws(
      () => new Engine({ memoryBudget: Number.NaN }),
      new InvalidArgumentError("The engine's memoryBudget must be a number of megabytes of at least 0, or left out, not NaN."),
    );
    assert.throws(
      () => new Engine({ timeout: 0 }),
      new InvalidArgumentError("The engine's timeout must be a number of seconds above 0, or left out, not 0."),
    );
    assert.throws(() => new Engine({ timeout: Infinity }), InvalidArgumentError);
  });

  it('refuses options of the wrong type, and takes null for left out', () => {
    // As options read from a configuration file or the environment may come.
    const any = (options: Record<string, unknown>): EngineOptions => options as EngineOptions;
    const cases: [Record<string, unknown>, string][] = [
      [{ timeout: '30' }, "The engine's timeout must be a number of seconds above 0, or left out, not '30'."],
      [{ maxDocuments: '100' }, "The engine's maxDocuments must be a whole number of at least 1, or left out, not '100'."],
      [{ maxMemory: 0.5 }, "The engine's maxMemory must be a whole number of megabytes of at least 1, or left out, not 0.5."],
      [{ memoryBudget: '512' }, "The engine's memoryBudget must be a number of megabytes of at least 0, or left out, not '512'."],
      [{ timeLimit: true }, "The engine's timeLimit must be a number of seconds of at least 0, or left out, not true."],
      [{ systemFonts: 'yes' }, "The engine's systemFonts must be a boolean, or left out, not 'yes'."],
      [{ sandbox: 0 }, "The engine's sandbox must be a boolean, or left out, not 0."],
      [{ allowRead: '/assets' }, "The engine's allowRead must be an array of paths (strings that are not empty), or left out, not '/assets'."],
      [{ allowRead: ['/assets', 3] }, "The engine's allowRead must be an array of paths (strings that are not empty), or left out, not array."],
      [{ allowRead: [''] }, "The engine's allowRead must be an array of paths (strings that are not empty), or left out, not array."],
      [{ fontDirectories: '/fonts' }, "The engine's fontDirectories must be an array of paths (strings that are not empty), or left out, not '/fonts'."],
      [{ fontDirectories: ['/fonts', 3] }, "The engine's fontDirectories must be an array of paths (strings that are not empty), or left out, not array."],
      [{ fontDirectories: [''] }, "The engine's fontDirectories must be an array of paths (strings that are not empty), or left out, not array."],
      [{ binary: '' }, "The engine's binary must be a path (a string that is not empty), or left out, not ''."],
      [{ binary: new URL('file:///usr/bin/fagus') }, "The engine's binary must be a path (a string that is not empty), or left out, not URL."],
      [{ sansSerif: 1 }, "The engine's sansSerif must be a string, or left out, not 1."],
      [{ locale: {} }, "The engine's locale must be a string, or left out, not Object."],
      [{ onWarning: 'console' }, "The engine's onWarning must be a function, or left out, not 'console'."],
    ];
    for (const [options, message] of cases) {
      assert.throws(() => new Engine(any(options)), new InvalidArgumentError(message), JSON.stringify(options));
    }
    assert.throws(() => new Engine(null as unknown as EngineOptions), new InvalidArgumentError("The engine's options must be an object, or left out, not null."));
    assert.throws(() => new Engine([] as unknown as EngineOptions), new InvalidArgumentError("The engine's options must be an object, or left out, not array."));

    const nulls = Object.fromEntries([
      'binary', 'fontDirectories', 'sansSerif', 'serif', 'monospace', 'timeout', 'systemFonts', 'locale',
      'maxDocuments', 'maxMemory', 'onWarning', 'sandbox', 'allowRead', 'memoryBudget', 'timeLimit',
    ].map((name) => [name, null]));
    assert.ok(new Engine(any(nulls)) instanceof Engine);
  });

  it('passes its limits with each request', async () => {
    const limits = async (engine: Engine): Promise<Record<string, number>> => {
      const { limits } = await render(engine);
      await engine.close();

      return limits;
    };

    // A time limit a tenth less than the timeout, the worker's memory budget.
    assert.deepEqual(await limits(fakeEngine()), { timeLimit: 54000 });
    assert.deepEqual(await limits(fakeEngine({}, { timeout: 10 })), { timeLimit: 9000 });
    assert.deepEqual(await limits(fakeEngine({}, { timeout: 0.5 })), { timeLimit: 450 });
    assert.deepEqual(await limits(fakeEngine({}, { memoryBudget: 512, timeLimit: 2.5 })), { timeLimit: 2500, memoryBudget: 512 * MB });
    assert.deepEqual(await limits(fakeEngine({}, { memoryBudget: 0, timeLimit: 0 })), { timeLimit: 0, memoryBudget: 0 });
    // Null is left out.
    const nulls = { timeout: null, memoryBudget: null, timeLimit: null } as unknown as EngineOptions;
    assert.deepEqual(await limits(fakeEngine({}, nulls)), { timeLimit: 54000 });
  });

  it('gives each request its id and keeps limits the request names', async () => {
    const engine = fakeEngine({}, { memoryBudget: 1 });

    const first = await render(engine, { id: 99, timeLimit: 5 });
    const second = await render(engine);

    assert.equal(first.header['id'], 1);
    assert.deepEqual(first.limits, { timeLimit: 5, memoryBudget: MB });
    assert.equal(second.header['id'], 2);
    await engine.close();
  });

  it('answers what the worker asks through the request', async () => {
    const engine = fakeEngine({ ask: ['a.png', 'b.png'] });
    const asked: unknown[] = [];

    const report = await render(engine, { ask: true }, {
      onMessage: async ({ kind, header }) => {
        asked.push([kind, header['url']]);
        await new Promise((resolve) => setTimeout(resolve, 5));

        return header['url'] === 'a.png'
          ? { kind: 'r', header: { found: true }, blobs: [Buffer.from('A')] }
          : { kind: 'r', header: { found: false } };
      },
    });

    assert.deepEqual(asked, [['?', 'a.png'], ['?', 'b.png']]);
    assert.deepEqual(report.answers, { 'a.png': 'A', 'b.png': null });
    await engine.close();
  });

  it('takes requests made at once one after the other', async () => {
    const engine = fakeEngine({ ask: ['a.png', 'b.png'] });
    const onMessage = async (): Promise<{ kind: string; header: Record<string, unknown>; blobs: Buffer[] }> => {
      // Answers that take a while, so that the requests would overlap if they could.
      await new Promise((resolve) => setTimeout(resolve, 10));

      return { kind: 'r', header: { found: true }, blobs: [Buffer.from('data')] };
    };

    const reports = await Promise.all([1, 2, 3, 4, 5].map(() => render(engine, { ask: true }, { onMessage })));

    assert.deepEqual(reports.map(({ n }) => n), [1, 2, 3, 4, 5], 'in the order they were made');
    assert.equal(new Set(reports.map(({ pid }) => pid)).size, 1, 'by one worker');
    for (const report of reports) {
      assert.deepEqual(report.answers, { 'a.png': 'data', 'b.png': 'data' });
    }
    await engine.close();
  });

  it('hands fonts to every new worker', async () => {
    const engine = fakeEngine({}, { maxDocuments: 1 });

    assert.equal(await engine.addFont(Buffer.from('first')), 1);
    const font = Buffer.from('second');
    assert.equal(await engine.addFont(font), 1);
    font.write('change');
    const [one, two] = [await render(engine), await render(engine)];

    assert.notEqual(one.pid, two.pid);
    assert.deepEqual(one.fonts, ['first', 'second']);
    assert.deepEqual(two.fonts, ['first', 'second'], 'the font as it was added');
    await engine.close();
  });

  it('refuses a font the worker cannot read, and goes on', async () => {
    const engine = fakeEngine();
    const { pid } = await render(engine);

    await assert.rejects(engine.addFont(Buffer.from('not a font')), new EngineError('the font cannot be read'));
    const after = await render(engine);
    assert.equal(after.pid, pid);
    assert.deepEqual(after.fonts, [], 'the font is not kept');
    await engine.close();
  });

  it('rejects an answer of E with its message and diagnostics, and the worker goes on', async () => {
    const engine = fakeEngine({ fail: [2] });
    const { pid } = await render(engine);

    const error = await render(engine).then(() => undefined, (error: unknown) => error);
    assert.ok(error instanceof RenderError);
    assert.equal(error.message, 'the document is broken');
    assert.deepEqual(error.diagnostics, [new Diagnostic('error', 'fake.broken', 'broken', '<fake>', 1, 2)]);
    assert.equal(String(error.diagnostics[0]), '<fake>:1:2: error[fake.broken]: broken');

    assert.deepEqual([(await render(engine)).pid, (await render(engine)).n], [pid, 4]);
    await engine.close();
  });

  it('tells a message the worker does not know from a failed request, and the worker goes on', async () => {
    const binary = fake();
    const engine = nodeEngine(binary);
    const { pid } = await render(engine);

    const error = await engine.exchange('M', { inputs: [] }).then(() => undefined, (error: unknown) => error);
    assert.ok(error instanceof UnknownMessageError);
    assert.ok(error instanceof EngineError);
    assert.equal(error.kind, 'M');
    assert.equal(error.message, `The fagus binary \`${binary}\` (version ${VERSION}) does not know the message \`M\` (unknown message \`M\`). ${installHint}`);

    assert.deepEqual(await render(engine).then(({ pid, n }) => [pid, n]), [pid, 2]);
    await engine.close();
  });

  it('lets a request look at the worker before it is sent', async () => {
    const binary = fake({ version: '1.1.0' });
    const engine = nodeEngine(binary, { onWarning: () => {} });
    const { pid } = await render(engine);
    const seen: unknown[] = [];

    await assert.rejects(
      engine.exchange('M', {}, [], {
        check: (worker) => {
          seen.push(worker);
          throw EngineError.cannotMerge(worker.binary, worker.version);
        },
      }),
      { message: new RegExp(`^The fagus binary \`.*\` \\(version 1\\.1\\.0\\) cannot merge PDFs, which needs version 1\\.2\\.0 or later\\.`) },
    );

    assert.deepEqual(seen, [{ binary, version: '1.1.0', sandbox: 'off' }]);
    assert.deepEqual(await render(engine).then(({ pid, n }) => [pid, n]), [pid, 2], 'nothing was sent');
    await engine.close();
  });

  it('stops the worker at a message the request does not expect', async () => {
    const engine = fakeEngine({ ask: ['a.png'] });

    await assert.rejects(render(engine, { ask: true }), new EngineError('The fagus worker sent an unexpected message `?`.'));
    await assert.rejects(render(engine, { ask: true }, { onMessage: () => undefined }), new EngineError('The fagus worker sent an unexpected message `?`.'));
    const { n } = await render(engine);
    assert.equal(n, 1, 'a new worker');
    await engine.close();
  });

  it('stops the worker when answering it fails, and fails with that error', async () => {
    const engine = fakeEngine({ ask: ['a.png'] });
    const failure = new TypeError('the resolver failed');

    await assert.rejects(render(engine, { ask: true }, { onMessage: () => Promise.reject(failure) }), (error) => error === failure);
    assert.equal((await render(engine)).n, 1, 'a new worker');
    await engine.close();
  });

  it('stops a worker that does not answer in time, and starts a new one', async () => {
    const engine = fakeEngine({ hang: [2] }, { timeout: 0.5 });
    const { pid } = await render(engine);

    await assert.rejects(render(engine), new EngineError('The fagus worker did not answer within 0.5 seconds and was stopped.'));
    assert.ok(await ended(pid), 'the worker was stopped');
    const after = await render(engine);
    assert.notEqual(after.pid, pid);
    assert.equal(after.n, 1);
    await engine.close();
  });

  it('stops the worker when an answer to it does not come within the timeout, and goes on', async () => {
    const engine = fakeEngine({ ask: ['a.png'] }, { timeout: 0.3 });
    const { pid } = await render(engine);
    let settled = false;
    const late = new Promise<undefined>((resolve) => setTimeout(() => {
      settled = true;
      resolve(undefined);
    }, 2000));

    const started = Date.now();
    await assert.rejects(render(engine, { ask: true }, { onMessage: () => late }), new EngineError(
      "The callback that answers a request for a resource (`resolver()`) did not answer within 0.3 seconds, the engine's `timeout`, "
        + 'and the fagus worker was stopped. Let the callback give up sooner, with an AbortSignal for what it waits for '
        + '(`AbortSignal.timeout()`), or raise `timeout`.',
    ));
    assert.ok(Date.now() - started < 1500, 'it does not wait for the callback');
    assert.equal(settled, false);
    assert.ok(await ended(pid), 'the worker was stopped');

    // The requests that waited go on with a new worker, and so does close().
    const after = await Promise.all([render(engine), render(engine)]);
    assert.notEqual(after[0].pid, pid);
    assert.deepEqual(after.map(({ n }) => n), [1, 2]);
    await engine.close();
  });

  it('reports a worker that crashed with its exit code and error output', async () => {
    const engine = fakeEngine({ crash: { at: 2, code: 3, message: 'thread main panicked at layout.rs:12' } });
    const { pid } = await render(engine);

    await assert.rejects(
      render(engine),
      new EngineError('The fagus worker stopped. It exited with code 3. thread main panicked at layout.rs:12'),
    );
    const after = await render(engine);
    assert.notEqual(after.pid, pid);
    await engine.close();
  });

  it('keeps the last 4096 bytes of the error output', async () => {
    const engine = fakeEngine({ crash: { at: 1, code: 1, message: `${'a'.repeat(10_000)}the end` } });

    const error = await render(engine).then(() => undefined, (error: unknown) => error);
    assert.ok(error instanceof EngineError);
    const output = error.message.slice('The fagus worker stopped. It exited with code 1. '.length);
    assert.equal(output.length, 4096);
    assert.ok(output.endsWith('the end'));
  });

  it('reads frames however the worker cuts them', async () => {
    const engine = fakeEngine({ split: true, ask: ['a.png'] });
    const report = await render(engine, { ask: true }, { onMessage: () => ({ kind: 'r', header: { found: false } }) });

    assert.equal(report.n, 1);
    assert.deepEqual(report.answers, { 'a.png': null });
    await engine.close();
  });

  it('stops a worker that sends a frame longer than 1 GiB', async () => {
    const engine = fakeEngine({ oversized: true });

    await assert.rejects(engine.version(), { name: 'EngineError', message: /^The worker sent a frame of 1073741825 bytes\./ });
  });

  it('tells a binary that cannot be started', async () => {
    const binary = join(tmpdir(), 'fagus-does-not-exist');

    await assert.rejects(
      new Engine({ binary }).version(),
      new EngineError(`The fagus binary \`${binary}\` could not be started. It does not exist or is not executable.`),
    );
    await assert.rejects(
      nodeEngine(binary, {}, [join(tmpdir(), 'no-such-runner')]).version(),
      { name: 'EngineError', message: new RegExp(`^The fagus binary \`.*fagus-does-not-exist\` could not be started\\. .*ENOENT`) },
    );
  });

  it('cancels a request that waits for its turn', async () => {
    const engine = fakeEngine({ ask: ['a.png'] });
    let answer: (() => void) | undefined;
    const first = render(engine, { ask: true }, {
      onMessage: () => new Promise((resolve) => {
        answer = () => resolve({ kind: 'r', header: { found: false } });
      }),
    });
    const controller = new AbortController();
    const second = render(engine, {}, { signal: controller.signal });
    const third = render(engine);
    controller.abort();

    await assert.rejects(second, { name: 'AbortError' });
    while (answer === undefined) {
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    answer();
    assert.deepEqual([(await first).n, (await third).n], [1, 2], 'its turn passes');

    // A request cancelled before it is made is not made at all.
    await assert.rejects(render(engine, {}, { signal: AbortSignal.abort() }), { name: 'AbortError' });
    assert.equal((await render(engine)).n, 3);
    await engine.close();
  });

  it('cancels a request that runs by stopping its worker', async () => {
    const engine = fakeEngine({ hang: [2], ask: ['a.png'] });
    const { pid } = await render(engine);

    // The worker does not answer.
    const controller = new AbortController();
    const hanging = render(engine, {}, { signal: controller.signal });
    setTimeout(() => controller.abort(new Error('enough')), 50);
    await assert.rejects(hanging, new Error('enough'));
    assert.ok(await ended(pid), 'the worker was stopped');

    // The answer to the worker does not come.
    const waiting = new AbortController();
    const asking = render(engine, { ask: true }, { signal: waiting.signal, onMessage: () => new Promise(() => {}) });
    setTimeout(() => waiting.abort(), 50);
    await assert.rejects(asking, { name: 'AbortError' });

    const after = await render(engine);
    assert.notEqual(after.pid, pid);
    assert.equal(after.n, 1);
    await engine.close();
  });

  it('closes the worker, and starts a new one for a later request', async () => {
    const engine = fakeEngine();
    const { pid } = await render(engine);

    await engine.close();
    assert.equal(running(pid), false, 'close() waits until the worker has ended');
    const after = await render(engine);
    assert.notEqual(after.pid, pid);
    await engine[Symbol.asyncDispose]();
    assert.equal(running(after.pid), false);
    await engine.close();
  });

  it('closes after the requests made before', async () => {
    const engine = fakeEngine();
    const rendering = render(engine);
    const closing = engine.close();

    const { pid } = await rendering;
    await closing;
    assert.equal(running(pid), false);
  });

  it('does not keep a script running', () => {
    const directory = mkdtempSync(join(tmpdir(), 'fagus-script-'));
    try {
      const script = join(directory, 'script.mjs');
      const url = (path: string): string => JSON.stringify(pathToFileURL(fileURLToPath(new URL(path, import.meta.url))).href);
      writeFileSync(script, [
        `import { fakeEngine, render } from ${url('fixtures/fake.ts')};`,
        'const engine = fakeEngine();',
        'const { pid } = await render(engine);',
        'console.log(pid);',
        '// No close(): the script ends all the same, and the worker with it.',
      ].join('\n'));

      const result = spawnSync(process.execPath, [script], { timeout: 20_000, encoding: 'utf8' });

      assert.equal(result.error, undefined, 'the script ended');
      assert.equal(result.status, 0, result.stderr);
      const pid = Number(result.stdout.trim());
      assert.ok(pid > 0);
      return ended(pid).then((done) => assert.ok(done, 'the worker ends when its input closes'));
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  });
});
