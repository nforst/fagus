# Node.js API

The npm package `fagus` is the Node.js client of Fagus. It has the same parts as the
[PHP API](php.md), with the same method names:

- `Fagus`: static entry points and the shared engine.
- `Document`: a document to render, built step by step.
- `Merge`: finished PDFs to merge into one.
- `Sign`: a finished PDF to sign.
- `Signature`: the key that signs and what the signature says.
- `Pdf`: the rendered, merged or signed PDF with its page count, diagnostics and timings.
- `Engine`: the `fagus` binary, running as a worker process.

What renders, merges, signs or saves returns a promise. Data is a `Uint8Array` (a `Buffer` is
one), and the values that are enums in PHP are strings (`'3b'`, `'en16931'`).

```js
import { readFile } from 'node:fs/promises';
import { Fagus } from 'fagus';

const pdf = await Fagus.html(html)
  .baseDirectory('./resources/pdf')        // relative URLs and the files they may read
  .root('./resources')                     // a larger directory files may come from (../fonts/…)
  .stylesheet(css)                         // after the document's own styles
  .resource('logo.png', await readFile('logo.png'))   // data the document refers to
  .resolver((url) => media.get(url))       // answers what is neither handed over nor a file
  .pdfA('3b')
  .attach('data.csv', csv, { mime: 'text/csv', relationship: 'supplement', description: 'Raw data' })
  .facturX(invoiceXml)                     // ZUGFeRD / Factur-X; the profile comes from the XML
  .created(new Date('2026-11-02T12:00:00Z')) // a fixed date makes the PDF reproducible
  .strict()                                // diagnostics become errors
  .render();

pdf.bytes;        // the PDF file, a Uint8Array
pdf.pages;
pdf.diagnostics;  // CSS that was ignored, resources that are missing, with their position
pdf.timings;      // milliseconds per phase: parse, style, layout, paint, pdf
await pdf.save('invoice.pdf');
```

## Install the package

```sh
npm install fagus
```

With other package managers:

```sh
pnpm add fagus
yarn add fagus
bun add fagus
```

The package needs Node.js 22.12 or newer (Node.js 22 from 22.12 on, or 24 and later) and has no
dependencies besides the binary. The binary
comes in a package of its own for each platform, `@nforst/fagus-<platform>`, which `fagus` lists
as optional dependencies: the package manager installs the one whose operating system, processor
and C library match the machine, and skips the others. There is no install script and no
download from anywhere but the registry. The platforms are those of the PHP package
([getting started](getting-started.md#requirements)): Linux x64 and arm64 with glibc or musl
(Alpine), macOS on Intel and Apple silicon, Windows x64 and FreeBSD x64.

Two things keep the binary out, and the engine then fails at the first document
([below](#when-the-binary-is-not-found)):

- installing with `--omit=optional` (or `--no-optional`, or pnpm's `--no-optional`), which leaves
  out every optional dependency;
- a `node_modules` installed on one platform and used on another, as when a Docker image for
  Linux gets the `node_modules` of a Mac. Install the dependencies where the code runs
  ([deployment.md](deployment.md#nodejs)).

### Load it from CommonJS

`fagus` is an ES module only. In a CommonJS file, `require()` loads it on every Node.js the
package supports:

```js
const { Fagus } = require('fagus');
```

Node.js 22.12 prints an `ExperimentalWarning` for it; from 22.13 on, `require()` of an ES module
loads it without one. Node.js 22.0 to 22.11, which the package does not support, refuse it
(`ERR_REQUIRE_ESM`). `import()` works in CommonJS too, on every version:

```js
const { Fagus } = await import('fagus');   // inside an async function
```

## Render your first PDF

```js
import { Fagus } from 'fagus';

const html = `<!doctype html>
<html lang="en">
<head>
  <title>Invoice 2026-0042</title>
  <style>
    @page {
      size: A4;
      margin: 20mm 18mm;
      @bottom-right { content: "Page " counter(page) " of " counter(pages); font-size: 9pt; }
    }
    body { font-family: sans-serif; }
  </style>
</head>
<body>
  <h1>Invoice 2026-0042</h1>
</body>
</html>`;

const pdf = await Fagus.html(html).save('invoice.pdf');

console.log(pdf.pages);                    // 1
console.log(pdf.diagnostics.map(String));  // CSS that was ignored, resources that are missing
```

Save it as `invoice.mjs` and run `node invoice.mjs`. The first document starts the engine's
worker process, which takes a few milliseconds; the following documents of the same Node.js
process render on the running worker. The script ends when its work is done: an idle worker does
not keep Node.js running, and it ends with the process.

The document describes itself, as in a browser: the page size and margins come from `@page`, the
PDF's title from `<title>` and its language from `<html lang>`. [Getting
started](getting-started.md#your-first-pdf) says more about fonts and files, which work
the same in Node.js.

## `Fagus`

`Fagus` is a class with static methods only.

### `Fagus.html(html: string | Uint8Array): Document`

Starts a document from HTML, parsed as browsers parse HTML. Same as `Document.html()`. A string
is encoded as UTF-8; bytes are taken as they are.

```js
await Fagus.html('<h1>Invoice</h1>').save('invoice.pdf');
```

### `Fagus.xhtml(xml: string | Uint8Array): Document`

Starts a document from XHTML, parsed as XML as browsers parse `.xhtml` files: CDATA sections and
empty-element tags (`<div/>`) work, names are case-sensitive and nothing is implied. Same as
`Document.xhtml()`.

```js
await Fagus.xhtml('<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Invoice</p><div/></body></html>')
  .save('invoice.pdf');
```

### `Fagus.merge(pdfs?: Iterable<Pdf | Uint8Array>): Merge`

Starts a merge of finished PDFs, every page of each, one after another: the bytes of PDF files or
rendered `Pdf`s. Same as `Merge.of()`; see [`Merge`](#merge).

```js
await Fagus.merge([invoice, await readFile('terms.pdf')]).save('invoice-with-terms.pdf');
```

### `Fagus.sign(pdf: Pdf | Uint8Array, signature: Signature): Sign`

A finished PDF to sign as it is, as an incremental update: the bytes of a PDF file or a rendered
`Pdf`. Same as `Sign.of()`; see [`Sign`](#sign). `Fagus.signFile(path, signature)` reads the PDF
from a file, as `Sign.file()`.

```js
await Fagus.sign(await readFile('invoice.pdf'), signature).save('invoice-signed.pdf');
```

### `Fagus.engine(): Engine`

The engine that documents render with unless one is passed to `render()` or `save()`: the one set
with `useEngine()`, else one made on first use with the default options (the binary from
`FAGUS_BINARY`, the platform package or the `PATH`, no font directories, no system fonts). It
lives as long as the process.

```js
await Fagus.engine().version();   // '1.4.1'
```

### `Fagus.useEngine(engine: Engine | null): void`

Sets the shared engine, for example to configure fonts once when the application starts. `null`
drops it; the next render makes a new default engine. An engine that `Fagus.engine()` made is
closed when it is replaced; one given to `useEngine()` is left to whoever made it.

```js
import { Engine, Fagus } from 'fagus';

Fagus.useEngine(new Engine({
  fontDirectories: ['./resources/fonts'],
  locale: 'de-DE',
}));
```

## `Document`

`Document` is immutable: every method returns a changed copy and the document itself never
changes. You can build a base document once and derive variants from it.

```js
const base = Fagus.html(html).baseDirectory('./resources/pdf');

await base.save('invoice.pdf');
await base.pdfA('3b').save('invoice-archive.pdf');
```

HTML, style sheets and the data of resources and attachments are strings, encoded as UTF-8, or
bytes. Bytes are not copied: a `Uint8Array` that changes after it was given renders as it is
then.

### `Document.html(html: string | Uint8Array): Document`

A document from HTML. The constructor is private; use this or `Fagus.html()`.

### `Document.xhtml(xml: string | Uint8Array): Document`

A document from XHTML, parsed as XML (see `Fagus.xhtml()`).

### `baseDirectory(directory: string): Document`

The directory that relative URLs (style sheets, images, fonts, frames) resolve against. Only files
inside it are read, unless `root()` allows a larger directory. Without a base directory, Fagus
reads no files at all. A relative path is taken relative to the working directory of the worker,
which it gets from the Node.js process when it starts. See [resources.md](resources.md).

```js
Fagus.html('<img src="images/logo.png" alt="ACME">')
  .baseDirectory('./resources/pdf');   // reads resources/pdf/images/logo.png
```

To name a directory next to a module rather than in the working directory, use
`import.meta.dirname` (`new URL('./resources/pdf', import.meta.url)` turned into a path with
`fileURLToPath()` in older code).

### `root(directory: string): Document`

The directory that files may be read from. It must contain the base directory. Use it when the
document's URLs lead out of the base directory (`../fonts/Inter.woff2`). URLs that start with `/`
resolve against the root, as on a web server. Without `root()`, the root is the base directory.

```js
Fagus.html(html)
  .baseDirectory('./resources/pdf/invoices')
  .root('./resources/pdf');   // allows ../fonts/… and /images/logo.png
```

### `stylesheet(css: string | Uint8Array, name = 'stylesheet'): Document`

Adds a style sheet after the document's own style sheets, so its rules win over the document's
rules of the same specificity. It can be called several times; the style sheets apply in that
order. `name` is the source that diagnostics name for it. Relative URLs in it resolve against the
base directory.

```js
Fagus.html(html).stylesheet(await readFile('./pdf.css'), 'pdf.css');
```

### `resource(url: string, content: string | Uint8Array): Document`

Hands over the data of a resource that the document refers to, by its URL exactly as written in
the document. Use it for data that is not in a file, such as a logo from a database or a chart
made in JavaScript. A later call with the same URL replaces the data.

```js
Fagus.html('<img src="logo.png" alt="ACME"><img src="chart.svg" alt="Revenue">')
  .resource('logo.png', tenant.logo)
  .resource('chart.svg', chartSvg);
```

URLs in style sheets are resolved against the style sheet first: `url(img/bg.png)` in
`css/main.css` asks for `css/img/bg.png`. See [resources.md](resources.md#hand-over-data-with-resource).

### `resolver(resolver: Resolver): Document`

Sets a callback that answers requests for resources that are not handed over with `resource()`.
It gets the URL and returns the data (a `Uint8Array` or a string), or `null` (or `undefined`)
when it does not have it, or a promise of either. Fagus asks it before it looks for a file inside
the root; after `null`, it tries the file. A callback that throws ends the render with its error.
See [Resources and resolvers](#resources-and-resolvers): the callback is called for many URLs at
once and must cope with calls that overlap.

```js
Fagus.html(html).resolver(async (url) => {
  if (url.startsWith('media://')) {
    return readFile(`./storage/media/${url.slice('media://'.length)}`);
  }

  return null;
});
```

Only one resolver is kept: a second call replaces the first, and one set with `resolveMany()`.

### `resolveMany(resolver: ManyResolver): Document`

Sets a callback that answers requests for many resources in one call: it gets an array of the URLs
Fagus asks for together and returns the data of those it has, by URL, in a `Map` or an object, or
a promise of one. A URL it leaves out, or whose data is `null` or `undefined`, is not found, and
Fagus tries the file. See [Answer many requests in one call](#answer-many-requests-in-one-call).

```js
Fagus.html(html).resolveMany(async (urls) => media.findMany(urls));   // a Map of URL to data
```

`resolver()` and `resolveMany()` replace each other: the one called last is asked.

### `pdfA(level: Conformance = '3b'): Document`

Writes the PDF as PDF/A: `'1b'`, `'2b'`, `'2u'`, `'2a'`, `'3b'`, `'3u'`, `'3a'`, `'4'`, `'4e'` or
`'4f'`, in any case. Any other value throws an `InvalidArgumentError` that lists the levels
("Unknown PDF/A level '4z'. The levels are '1b', '2b', '2u', '2a', '3b', '3u', '3a', '4', '4e',
'4f'."). The levels ending in `a` are tagged for accessibility. PDF/A-1b refuses transparency,
and neither PDF/A-1b nor PDF/A-4 goes with `accessible()`. See [pdf.md](pdf.md#write-pdfa).

```js
Fagus.html(html).pdfA();      // PDF/A-3b
Fagus.html(html).pdfA('2u');
Fagus.html(html).pdfA('4f');  // PDF 2.0, attachments allowed
```

### `imageQuality(quality: number | null): Document`

Writes images as JPEGs of this quality, from 1 (the smallest file) to 100 (the best picture),
which makes a PDF with photos much smaller. `null`, the default, compresses the pixels of all
images without loss. Only images whose pixels are all opaque become a JPEG; images with
transparent pixels, logos and charts that are smaller as they are, JPEG and SVG images stay as
they are ([pdf.md](pdf.md#make-photos-smaller)). A quality below 1 or above 100 throws an
`InvalidArgumentError`, one that is not a whole number a `TypeError`.

```js
Fagus.html(html).imageQuality(80);
```

### `tagged(tagged = true): Document`

Whether the PDF is tagged with the logical structure of the document (headings, paragraphs,
lists, tables, images and links in reading order), which screen readers read. Tagging is on by
default. Without it, a PDF with many table cells is somewhat smaller and faster to write.
`accessible()` and the PDF/A levels ending in `a` tag the PDF whatever `tagged()` says.

```js
Fagus.html(html).tagged(false);
```

### `accessible(accessible = true): Document`

Writes the PDF as PDF/UA-1, the standard for accessible PDF. The document needs a `<title>`, a
language (`<html lang>`), alternative text for every image (`alt`, empty for decoration) and
headings that start at `<h1>` and skip no level. Without them, `render()` rejects with a
`RenderError` that lists what is missing:

```text
the document does not meet PDF/UA-1: the document has no title (add a <title>); the document has no language (add `lang` to <html>)
```

`accessible()` also works together with PDF/A-2a, PDF/A-3a and Factur-X, but not with PDF/A-1b
and PDF/A-4. See [pdf.md](pdf.md#make-an-accessible-pdf-pdfua-1).

### `forms(forms = true): Document`

Makes the form controls of the document the fields of an interactive form, which a reader fills
in in a PDF viewer: text fields, text areas, checkboxes, radio buttons, drop-down lists, list
boxes and the buttons that submit (to an absolute `action`) or reset a form, named after their
`name`, with their values. Off by default, as Chrome prints controls as they look; controls in an
`inert` element stay so. See [pdf.md](pdf.md#fill-in-forms).

```js
await Fagus.html('<label>Name <input name="name" required></label>').forms().save('form.pdf');
```

### `attach(name: string, content: string | Uint8Array, options?: AttachOptions): Document`

Attaches a file to the PDF. The options, each of which may be left out:

| Option | Type, default | Meaning |
|---|---|---|
| `mime` | `string`, `'application/octet-stream'` | The media type of the file. |
| `relationship` | `Relationship`, `'unspecified'` | How the file relates to the document (PDF 2.0 `AFRelationship`): `'source'`, `'data'`, `'alternative'`, `'supplement'` or `'unspecified'`, as [in PHP](php.md#relationship). |
| `description` | `string \| null`, the name | What the file is. PDF/A-3 and PDF/UA require a description of every attached file. |

```js
Fagus.html(html)
  .pdfA('3b')
  .attach('timesheet.csv', csv, { mime: 'text/csv', relationship: 'supplement', description: 'Hours worked' });
```

Call it once for each file. A name that is empty, only white space or has control characters
throws an `InvalidArgumentError`. PDF/A-2 allows only PDF/A files as attachments: with
`pdfA('2b')` and a CSV attachment, `render()` rejects with a `RenderError`. Use PDF/A-3 (or
PDF/A-4f) for other files ([pdf.md](pdf.md#attach-files)).

### `facturX(xml: string | Uint8Array, options?: FacturXOptions): Document`

Makes the PDF an electronic invoice of ZUGFeRD or Factur-X: the XML is attached under the name
its profile requires, described in the XMP metadata, and the PDF conforms to PDF/A-3
([pdf.md](pdf.md#make-an-electronic-invoice-zugferd-factur-x-xrechnung)). The options:

| Option | Type, default | Meaning |
|---|---|---|
| `profile` | `InvoiceProfile \| null`, the XML's | `'minimum'`, `'basicwl'`, `'basic'`, `'en16931'`, `'extended'` or `'xrechnung'`; the one the XML declares if left out. |
| `version` | `string \| null`, `'1.0'` | The `Version` of the Factur-X XMP metadata. |
| `description` | `string \| null`, `'Factur-X/ZUGFeRD invoice'` | The description of the attached XML. |

```js
Fagus.html(html).facturX(xml);                              // profile from the XML
Fagus.html(html).facturX(xml, { profile: 'xrechnung' });    // profile given
Fagus.html(html).facturX(xml, { version: '3.0', description: 'XRechnung Invoice' });
```

An empty `version` or `description` and an unknown profile throw an `InvalidArgumentError`.

### `encrypt(options: EncryptOptions): Document`

Protects the PDF with passwords: it is encrypted with AES-256, as PDF 2.0 defines it
([pdf.md](pdf.md#protect-the-pdf-with-a-password)). The options:

| Option | Type | Meaning |
|---|---|---|
| `userPassword` | `string \| null` | The password needed to open the PDF; without one, it opens without a password but with only the permissions given. |
| `ownerPassword` | `string \| null` | The password that lifts the restrictions; without one, a random password nobody knows. |
| `permissions` | `Permission[] \| null` | What the reader may do without the owner password: everything if left out, nothing beyond reading if empty. `'print'`, `'print-low-quality'`, `'modify'`, `'copy'`, `'annotate'`, `'fill-forms'` and `'assemble'`, as [in PHP](php.md#permission). |

```js
Fagus.html(html).encrypt({ userPassword: password });   // to open; everything allowed
Fagus.html(html).encrypt({ userPassword: password, ownerPassword: admin, permissions: ['print'] });
Fagus.html(html).encrypt({ ownerPassword: admin, permissions: [] });   // opens for everyone, read only
```

At least one password is needed (an empty string counts as none), or `encrypt()` throws an
`InvalidArgumentError`; so does an unknown permission. Passwords are prepared with SASLprep, as
PDF 2.0 requires; a password with a character SASLprep forbids makes `render()` reject with a
`RenderError`. PDF/A forbids encryption: with `pdfA()` or `facturX()`, `render()` rejects with a
`RenderError`.

### `initialView(options?: InitialViewOptions): Document`

How a viewer shows the PDF when it opens it. Every option may be left out; what is left out is up
to the viewer, and a call without options leaves all of it to the viewer again.

| Option | Type | Meaning |
|---|---|---|
| `pageMode` | `PageMode` | What the viewer shows beside the pages: `'none'`, `'outlines'`, `'thumbnails'`, `'full-screen'`, `'attachments'` or `'layers'`. |
| `pageLayout` | `PageLayout` | How it lays the pages out: `'single-page'`, `'one-column'`, `'two-column-left'`, `'two-column-right'`, `'two-page-left'` or `'two-page-right'`. |
| `zoom` | `Zoom \| number` | `'fit-page'`, `'fit-width'` or a number of percent above 0 (`100` is the actual size). |
| `page` | `number` | The page the PDF opens at, from 1. |
| `fitWindow` | `boolean` | The viewer sizes its window to the first page shown. |
| `centerWindow` | `boolean` | The viewer centers its window on the screen. |

The values are explained [in the PHP API](php.md#pagemode-pagelayout-and-zoom).

```js
Fagus.html(html).initialView({ pageMode: 'outlines', pageLayout: 'one-column', zoom: 'fit-width' });
Fagus.html(html).initialView({ zoom: 150, page: 3 });
Fagus.html(html).facturX(xml).initialView({ pageMode: 'attachments' });
```

A zoom that is not above 0 and a page below 1 throw an `InvalidArgumentError`. A page the
document does not have, and a page mode or page layout that PDF/A-1b lacks, are left out with a
`pdf.view-ignored` diagnostic ([pdf.md](pdf.md#choose-how-the-pdf-opens)).

### `created(date: Date): Document`

The creation date written into the PDF; the current time by default. It is taken in UTC, to the
second, when `created()` is called. A fixed date makes the output reproducible: the same
document, fonts and binary give the same bytes.

```js
Fagus.html(html).created(new Date('2026-11-02T12:00:00+01:00'));
```

A value that is not a `Date` throws a `TypeError`, an invalid `Date` an `InvalidArgumentError`.

### `sign(signature: Signature): Document`

Signs the PDF digitally (PAdES), also an encrypted one; see [Sign the PDF](#sign-the-pdf) and
[pdf.md](pdf.md#sign-the-pdf).

```js
import { Signature } from 'fagus';

Fagus.html(html).sign(Signature.fromPkcs12('./signing.p12', process.env.SIGNING_PASSWORD));
```

### `strict(strict = true): Document`

Rejects with a `RenderError` when the PDF has diagnostics (CSS that is ignored, resources that
are missing), instead of resolving with it. Useful in tests and CI.

```js
await Fagus.html(html).strict().render();
```

```text
2 diagnostics in strict mode:
<style> 1:1:1: warning[css.unknown-property]: unknown property `colr`; the declaration is ignored
resources: warning[resource.not-loaded]: image `logo.png` could not be loaded
```

The error's `diagnostics` lists them.

### `reportLayout(reportLayout = true): Document`

Reports where the elements with an `id` ended up, which [`pdf.layout()`](#find-where-elements-landed)
returns: their pages and boxes, and the rows of their tables. Off by default, as it takes a
little time.

### `render(engine?: Engine, options?: RenderOptions): Promise<Pdf>`

Renders the document with `engine`, or with `Fagus.engine()`. Rejects with a `RenderError` when
the document cannot be rendered (or has diagnostics in strict mode) and with an `EngineError`
when the engine cannot be started or stops. `options.signal`, an `AbortSignal`, cancels the
render ([below](#cancel-a-render)).

```js
const pdf = await Fagus.html(html).render();
const fromMine = await Fagus.html(html).render(engine);
const limited = await Fagus.html(html).render(undefined, { signal: AbortSignal.timeout(10_000) });
```

### `save(path: string, engine?: Engine, options?: RenderOptions): Promise<Pdf>`

Renders the document and writes the PDF to `path`. Resolves with the `Pdf`, so you can still read
its page count and diagnostics. Rejects with a `FagusError` ("The PDF could not be written to
`…`.") when the file cannot be written, and with an `InvalidArgumentError` for an empty path
before anything is rendered. `save()` of `Merge`, `Sign` and `Pdf` do the same.

```js
const pdf = await Fagus.html(html).save('./storage/invoices/2026-0042.pdf');
```

### What comes from the document

There are no methods for page size, margins, headers, footers or metadata. As in a browser, they
come from the document: `@page` rules, `<title>`, `<html lang>` and `<meta>` elements, as the
[PHP API](php.md#what-comes-from-the-document) lists. [paged-media.md](paged-media.md) covers
page sizes, headers, footers and page numbers, [css.md](css.md) the CSS that Fagus renders and
[fonts.md](fonts.md) the fonts.

## Resources and resolvers

Where an image, a style sheet, a font or a frame comes from is described in
[resources.md](resources.md): `data:` URLs, what `resource()` hands over, the resolver, and files
inside the root, in that order. Fagus never goes to the network. What differs in Node.js is how
the resolver is called.

### Answer requests with a resolver

A resolver gets each URL that was not handed over and returns its data, `null`, or a promise of
either. Fagus asks for the resources it knows before it uses them together: the linked style
sheets of the document, then the first font file of each `@font-face` rule, then the images, at
most 64 at a time. A resolver set with `resolver()` is called for all URLs of such a batch at
once, in their order, without waiting for one answer before the next call; the engine answers
the worker when all of them have settled. A resolver that fetches from the network therefore
fetches the images of a document concurrently, without anything more.

That means a resolver must cope with calls that overlap:

- Do not keep the state of one call in a variable that the next call changes, such as "the URL
  being fetched".
- A resource that allows only one request at a time, such as a single database connection inside
  a transaction or a file written under a fixed name, needs a queue or a pool of its own.
- Fifty images are fifty calls at once. To fetch fewer at a time, limit it inside the resolver.

Resources that only show while others are read come one at a time: the style sheets of `@import`
rules, a later source of a font whose first could not be loaded, the sprites and images of inline
SVG, the documents of `<iframe>`s. Each URL is asked for once in a render, however often the
document names it. A resolver that throws, or returns something other than a string, a
`Uint8Array`, `null` or `undefined`, ends the render with that error (a `TypeError` for a wrong
value), and the engine stops the worker, which the next document replaces.

Each call of a callback gets the engine's `timeout` (60 seconds by default) to answer, as the
worker gets it for each of its answers; the document's [time limit](#limits) counts the time
too. A callback that has not answered by then ends the render with an `EngineError` ("The
callback that answers a request for resources (`resolver()` or `resolveMany()`) did not answer
within 60 seconds, the engine's `timeout`, and the fagus worker was stopped. …"), and the engine
stops the worker, which waits for the answer; the next document starts a new one. What the
callback does goes on unless it stops itself, and its answer is dropped: give it a time limit of
its own, such as `AbortSignal.timeout()` for `fetch()`, shorter than `timeout`, or
[cancel the render](#cancel-a-render).

### Answer many requests in one call

`resolveMany()` gets the URLs of a batch in one call, as an array, and returns the data of those
it has by URL. Use it where one call is cheaper than many, such as a database query for all of
them:

```js
Fagus.html(html).resolveMany(async (urls) => {
  const rows = await database.query('SELECT url, data FROM media WHERE url = ANY($1)', [urls]);

  return new Map(rows.map((row) => [row.url, row.data]));
});
```

An object with the URLs as keys works as well as a `Map`. A URL the callback leaves out is not
found: Fagus looks for a file inside the root next. A callback that returns something other than
a `Map` or an object ends the render with a `TypeError`. The answers of one call travel to the
worker in one message of at most 1 GiB; scans of 20 MB each are better handed over as files in
the base directory.

### Fetch over the network, with a host allowlist

A resolver that fetches whatever URL it gets is a hole in your server (server-side request
forgery): a document built from user input can name `http://169.254.169.254/…`,
`http://localhost:9200/…` or a host of your internal network, and the answer ends up in a PDF the
user reads. Fetch only what passes the rules of
[resources.md](resources.md#remote-images-through-the-resolver-with-a-host-allowlist): `https`
only, a host from your list compared exactly, no user name and no port, no redirects, a timeout,
and a size limit enforced while the data arrives. With `fetch()`:

```js
import { Fagus } from 'fagus';

const HOSTS = new Set(['cdn.example.com', 'media.example.com']);
const LIMIT = 5 * 1024 * 1024;

/** The data at an https URL of one of the hosts, or null. */
async function fetchAllowed(url) {
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return null;   // a relative URL: let Fagus look for a file
  }
  // URL lowers the host and drops the default port; a host from the list is compared as a whole.
  if (parsed.protocol !== 'https:' || !HOSTS.has(parsed.hostname)
    || parsed.username !== '' || parsed.password !== '' || parsed.port !== '') {
    return null;
  }
  try {
    const response = await fetch(parsed, { redirect: 'manual', signal: AbortSignal.timeout(5000) });
    if (response.status !== 200 || response.body === null) {
      return null;
    }
    const chunks = [];
    let length = 0;
    for await (const chunk of response.body) {
      length += chunk.byteLength;
      if (length > LIMIT) {
        return null;   // leaving the loop cancels the download
      }
      chunks.push(chunk);
    }

    return Buffer.concat(chunks);
  } catch {
    return null;   // a timeout, a host that cannot be reached
  }
}

const pdf = await Fagus.html(html).resolver(fetchAllowed).render();
```

`redirect: 'manual'` hands a redirect back as a response of its own, which is no `200`. Everything
the resolver refuses or fails to fetch is `null`: the image is left out, and the diagnostics name
it as `resource.not-loaded`. An image that must not be missing is better caught with `strict()`
in a test than by a resolver that throws.

Since the resolver is called for a whole batch at once, the images of a document are fetched
side by side. With `resolveMany()`, the same function serves for each URL:

```js
Fagus.html(html).resolveMany(async (urls) => {
  const data = await Promise.all(urls.map(fetchAllowed));

  return new Map(urls.map((url, index) => [url, data[index]]));
});
```

Where the application knows the URLs before the render, it can fetch them first and hand them over
with `resource()`, as [resources.md](resources.md#fetch-remote-images-before-the-render) shows;
Fagus then asks for nothing.

### Keep what a resolver fetched

The PHP package keeps what a resolver found in a PSR-16 cache with `cache()`. The Node.js package
has no `cache()`: wrap the resolver instead. This one keeps what was found in memory, for an hour,
for every later document of the process:

```js
/** A resolver that answers from what `resolver` found before, for `ttl` milliseconds. */
function cached(resolver, ttl = 60 * 60 * 1000) {
  const entries = new Map();

  return async (url) => {
    const entry = entries.get(url);
    if (entry !== undefined && entry.expires > Date.now()) {
      return entry.data;
    }
    const data = await resolver(url);
    if (data !== null && data !== undefined) {
      entries.set(url, { data, expires: Date.now() + ttl });
    }

    return data;
  };
}

const resolve = cached(fetchAllowed);   // made once, used for every document

const pdf = await Fagus.html(html).resolver(resolve).render();
```

As with `cache()` in PHP, only what was found is kept: a URL the resolver did not have is asked
for again with the next document, so that an image that was missing for a moment does not stay
missing. Make the cache once and use it for every document; one made for each document keeps
nothing. A `Map` grows with every URL it keeps: for many URLs, or a cache shared by several
processes, keep the entries in a store with a size limit or in Redis instead, under keys that
cannot collide (a prefix and the SHA-256 of the URL, as the PHP package uses). Give the documents
of different tenants different caches if the same URL means different data for them.

A cache that holds images makes a PDF depend on what was fetched earlier. For PDFs that must be
the same every time, such as invoices, keep the files in the base directory instead.

## `Pdf`

`Pdf` is a rendered (or [merged](#merge), or [signed](#sign)) PDF with what Fagus noticed while
rendering it.

| Member | Type | What it is |
|---|---|---|
| `bytes` | `Uint8Array` | The PDF file. Of a rendered PDF, a `Buffer` with memory of its own: `bytes.buffer` holds the PDF and nothing else, so it can be transferred to a worker thread or handed on as an `ArrayBuffer`. |
| `pages` | `number` | The number of pages. |
| `diagnostics` | `readonly Diagnostic[]` | CSS that was ignored, resources that could not be loaded, and other notes, in the order they were found. Empty for a clean document. |
| `timings` | `Record<string, number>` | Milliseconds per phase, with the keys `parse`, `style`, `layout`, `paint` and `pdf`. |
| `layout()` | `Layout` | Where the elements with an `id` ended up ([below](#find-where-elements-landed)). Throws a `FagusError` if the document was rendered without `reportLayout()`. |
| `save(path)` | `Promise<void>` | Writes the PDF to `path`. Rejects with a `FagusError` ("The PDF could not be written to `…`.") if it cannot. |
| `Pdf.contentDisposition(disposition, filename)` | `string` | The `Content-Disposition` header for sending the PDF ([below](#send-the-pdf-over-http)). |

```js
const pdf = await Fagus.html(html).render();

await writeFile('invoice.pdf', pdf.bytes);
console.log(Object.values(pdf.timings).reduce((sum, ms) => sum + ms, 0), 'ms');

for (const diagnostic of pdf.diagnostics) {
  console.warn(String(diagnostic));
}
```

The constructor is public, `new Pdf(bytes, pages, diagnostics = [], timings = {}, layout?)`, so
tests can make a `Pdf` without rendering.

### Find where elements landed

With `reportLayout()`, the PDF tells where each element with an `id` ended up: on which pages, in
which boxes, and for a table which rows went on which page.

```js
const pdf = await Fagus.html(html).reportLayout().render();
const layout = pdf.layout();

const total = layout.element('total');   // a LayoutElement, or undefined
total.lastPage();                         // 3
total.boxes[0].y;                         // 412.5, points from the top of the page
total.boxes[0].bottom();                  // 427.5

for (const row of layout.element('items').rows) {
  if (row.section === 'body') {
    console.log(`row ${row.index} on page ${row.pages().join(' and ')}`);
  }
}
```

All lengths are in PDF points (1/72 inch), measured from the top left corner of the page box.

| Class | What it holds |
|---|---|
| `Layout` | `pages` (`LayoutPage[]`), `elements` (`LayoutElement[]`, in document order); `element(id)` (the first with the `id`, or `undefined`), `page(number)`. |
| `LayoutPage` | `number` (from 1), `width`, `height`. |
| `LayoutElement` | `id`, `tag` (`'td'`, `'div'`), `boxes` (`LayoutBox[]`, in page order), `rows` (`LayoutRow[]`, for tables); `pages()`, `firstPage()`, `lastPage()`, `rowsOnPage(page)`. |
| `LayoutBox` | `page` (from 1), `x`, `y`, `width`, `height` of the border box; `bottom()`, `right()`. |
| `LayoutRow` | `section` (`LayoutSection`: `'header'`, `'body'` or `'footer'`), `index` (its place among the rows of that section, from 0), `id` (or `undefined`), `boxes`; `pages()`. |

What the boxes are, and how to render twice to adjust a layout, is described [in the PHP
API](php.md#find-where-elements-landed); it works the same here, with `await` before each
render.

## Send the PDF over HTTP

The package has no `inline()` or `download()`: Node.js has no one way to answer a request.
`Pdf.contentDisposition(disposition, filename)` makes the `Content-Disposition` header, `inline`
to show the PDF in the browser or `attachment` to download it. Control characters and slashes are
left out of the name, and a name that is not plain ASCII also goes as `filename*` (RFC 6266),
with an ASCII `filename` for older clients. Another disposition throws an `InvalidArgumentError`:

```js
Pdf.contentDisposition('inline', 'invoice.pdf');
// inline; filename="invoice.pdf"
Pdf.contentDisposition('attachment', 'Rechnung März 2026.pdf');
// attachment; filename="Rechnung M_rz 2026.pdf"; filename*=UTF-8''Rechnung%20M%C3%A4rz%202026.pdf
```

With `node:http`:

```js
import { createServer } from 'node:http';
import { Fagus, Pdf } from 'fagus';

createServer(async (request, response) => {
  try {
    const pdf = await Fagus.html(html).render();
    response.writeHead(200, {
      'Content-Type': 'application/pdf',
      'Content-Disposition': Pdf.contentDisposition('inline', 'invoice.pdf'),
      'Content-Length': pdf.bytes.byteLength,
    });
    response.end(pdf.bytes);
  } catch (error) {
    console.error(error);
    response.writeHead(500).end();
  }
}).listen(3000);
```

With Express 5, which passes a rejected promise of a handler on to its error handling:

```js
import express from 'express';
import { Fagus, Pdf } from 'fagus';

const app = express();

app.get('/invoices/:number.pdf', async (request, response) => {
  const pdf = await Fagus.html(await invoiceHtml(request.params.number)).render();

  response
    .type('application/pdf')
    .set('Content-Disposition', Pdf.contentDisposition('attachment', `invoice-${request.params.number}.pdf`))
    .send(pdf.bytes);
});

app.listen(3000);
```

With Fastify:

```js
import Fastify from 'fastify';
import { Fagus, Pdf } from 'fagus';

const app = Fastify();

app.get('/invoices/:number', async (request, reply) => {
  const pdf = await Fagus.html(await invoiceHtml(request.params.number)).render();

  return reply
    .type('application/pdf')
    .header('Content-Disposition', Pdf.contentDisposition('inline', `invoice-${request.params.number}.pdf`))
    .send(pdf.bytes);
});

await app.listen({ port: 3000 });
```

Every request renders on the shared engine, one document after another
([below](#render-in-parallel)). A document that takes longer than a client waits is better
rendered in a queue, its PDF stored and sent from there.

## `Merge`

`Merge` puts the pages of finished PDFs one after another into a new PDF, in the worker, as
documents render. Like `Document`, it is immutable: every method returns a changed copy. What the
merged PDF keeps of the pages and what it leaves out (form fields, signatures, attachments,
PDF/A, and links and tags unless it keeps them) is described in [pdf.md](pdf.md#merge-pdfs).

```js
import { Fagus } from 'fagus';

const batch = await Fagus.merge(invoices)     // rendered Pdfs or PDF bytes, every page of each
  .addFile('/srv/pdf/terms.pdf', '1-2')
  .title('Invoices November 2026')
  .save('batch.pdf');
```

| Member | Does |
|---|---|
| `Merge.of(pdfs?: Iterable<Pdf \| Uint8Array>): Merge` | A merge of the PDFs `pdfs`, every page of each. |
| `add(pdf: Pdf \| Uint8Array, pages?: Pages \| null): Merge` | Adds a PDF: the bytes of a PDF file or a rendered `Pdf`, never a path. `pages` takes only those pages, counted from 1 and in that order: `2`, `'1-3'`, `'4-'` (to the last page) or `'1-3,5,8-'`. The bytes are not copied. |
| `addFile(path: string, pages?: Pages \| null): Merge` | Adds the PDF file at `path`, read at once, synchronously. Throws a `FagusError` ("The PDF file `…` could not be read.") if it cannot be read. |
| `title(title: string \| null): Merge` | The title of the merged PDF, which viewers show in place of the file name. |
| `author(...authors: string[]): Merge` | The authors of the merged PDF. |
| `language(language: string \| null): Merge` | The language of the merged PDF, such as `'de-DE'`. |
| `created(date: Date): Merge` | The creation date of the merged PDF. Without one it has none, and the same PDFs give the same bytes. |
| `keepLinks(keep = true): Merge` | Keeps the links of the pages: to web addresses, and to pages of the same PDF that the merge takes ([pdf.md](pdf.md#keep-the-links-and-the-tags)). |
| `keepTags(keep = true): Merge` | Keeps the tags of the PDFs; the merged PDF of PDF/UA-1 files is PDF/UA-1 then, and needs `title()`, and `language()` unless the files share one. |
| `count` | How many PDFs are added (a property). |
| `render(engine?: Engine, options?: RenderOptions): Promise<Pdf>` | Merges the PDFs with `engine` or `Fagus.engine()`. |
| `save(path: string, engine?: Engine, options?: RenderOptions): Promise<Pdf>` | Merges and writes the PDF to `path`. |

The `Pdf` of a merge has its `bytes` and `pages`, no diagnostics, and `timings` with only `pdf`.
A PDF added more than once (the same terms after each invoice) goes to the worker once.

`add()` with `pages` that are no page numbers (`0`, `'3-1'`, `'last'`) throws an
`InvalidArgumentError` at once, and `render()` without PDFs rejects with one. A PDF that cannot be
merged rejects with a `RenderError` that names it by its index among those added, from 0 ("the
PDF at index 0 cannot be read: it is not a PDF file (it has no `%PDF-` header)"); see
[pdf.md](pdf.md#when-a-pdf-cannot-be-merged). The engine's [limits](#limits) apply to a merge as
to a document.

## Sign the PDF

`Signature` is a digital signature (PAdES) for `Document.sign()` and `Fagus.sign()`: the key that
signs and what the signature says. Like the document, it is immutable: every method returns a
changed copy. Neither `console.log()` (`util.inspect()`) nor `JSON.stringify()` shows the key or
its password. What the signature contains, the PAdES levels and how to check a signed PDF are
described in [pdf.md](pdf.md#sign-the-pdf).

```js
import { Fagus, Signature } from 'fagus';

const signature = Signature.fromPkcs12('./signing.p12', process.env.SIGNING_PASSWORD)
  .reason('Rechnung')
  .location('Berlin');

await Fagus.html(html).pdfA('3b').sign(signature).save('invoice.pdf');
```

| Member | Description |
|---|---|
| `Signature.fromPkcs12(path: string, password: string)` | Signs with the key (RSA, or ECDSA on P-256) and the certificates of a PKCS#12 file (`.p12`, `.pfx`), read at once, synchronously. Throws an `InvalidArgumentError` if the file cannot be read; a wrong password makes `render()` reject with a `RenderError`. |
| `Signature.fromPkcs12Data(data: Uint8Array, password: string)` | The same with the bytes of a PKCS#12 file, such as one from a secrets manager. Throws an `InvalidArgumentError` for empty data. The bytes are not copied. |
| `Signature.withSigner(certificates: Iterable<Uint8Array \| string>, signer: Signer)` | Signs with a key outside ([below](#sign-with-a-key-outside-the-process)). |
| `name(name: string)` | The name of the signer, as the signature shows it. |
| `reason(reason: string)` | Why the document is signed. |
| `location(location: string)` | Where it is signed. |
| `contactInfo(contactInfo: string)` | How to reach the signer. |
| `time(time: Date)` | The time of signing, in UTC to the second; the document's creation date by default. |
| `certify(certification: Certification)` | Makes it a certification signature (DocMDP) that allows `'no-changes'`, `'fill-forms'` or `'annotate'` ([pdf.md](pdf.md#certify-the-pdf)). It must be the PDF's first signature. |
| `visibleOn(id: string)` | Shows the signature in the box of the element with this `id`, with the element's content as its appearance ([pdf.md](pdf.md#visible-signatures)). |
| `visibleAt(area: SignatureArea)` | Shows the signature in an area of a page: `{ page, x, y, width, height }`, the page from 1, the area in points from its top left corner. A `LayoutBox` is such an area. Throws an `InvalidArgumentError` for a page below 1 or an empty area. |
| `timestamp(timestamper: Timestamper)` | Timestamps the signature (PAdES B-T). |
| `revocation(revocation: RevocationResolver)` | Adds the validation data (PAdES B-LT). |
| `archiveTimestamp()` | Adds an archive timestamp after the validation data (PAdES B-LTA), from the `timestamp()` callback. |
| `Signature.timestampRequest(digest: Uint8Array): Uint8Array` | The RFC 3161 request to send to a time-stamping authority for a digest of 32 bytes. |
| `Signature.RSA_SHA256`, `Signature.ECDSA_P256_SHA256` | `'RSA-SHA256'` and `'ECDSA-P256-SHA256'`, the algorithms a signer callback gets. |

`visibleOn()` and `visibleAt()` replace each other. A visible signature in the box an element got
in the last render:

```js
const contract = Fagus.html(html);
const box = (await contract.reportLayout().render()).layout().element('signature').boxes[0];
const pdf = await contract.sign(signature.visibleAt(box)).render();
```

An encrypted PDF is signed with its file key ([pdf.md](pdf.md#sign-an-encrypted-pdf)):

```js
await Fagus.html(html).encrypt({ userPassword: password }).sign(signature).save('payslip.pdf');
```

### Sign with a key outside the process

Keys that must not leave a hardware security module or a key management service sign through a
callback. `Signature.withSigner()` takes the signer's certificate first, then those of its chain,
each PEM (a string or its bytes) or DER, and the callback. Fagus computes the SHA-256 digest of
what is signed; the callback gets those 32 bytes and the algorithm, which follows from the
certificate (`'RSA-SHA256'` or `'ECDSA-P256-SHA256'`), and returns the signature of the digest as
it is, without hashing it again: for RSA the PKCS#1 v1.5 signature, for ECDSA the DER signature or
the 64 bytes of r and s, as a `Uint8Array` or a promise of one. Fagus checks it against the
certificate and fails with ``the signer's RSA-SHA256 signature does not match the certificate``
if it does not fit, for example because the digest was hashed once more.

Key management services call this signing a digest. With AWS KMS:

```ts
import { KMSClient, SignCommand } from '@aws-sdk/client-kms';
import { readFileSync } from 'node:fs';
import { Signature } from 'fagus';

const kms = new KMSClient({});
const keyId = 'alias/invoice-signing';

const signature = Signature.withSigner(
  [readFileSync('signer.pem'), readFileSync('intermediate.pem')],
  async (digest, algorithm) => {
    const { Signature: signed } = await kms.send(new SignCommand({
      KeyId: keyId,
      Message: digest,
      MessageType: 'DIGEST',
      SigningAlgorithm: algorithm === Signature.RSA_SHA256 ? 'RSASSA_PKCS1_V1_5_SHA_256' : 'ECDSA_SHA_256',
    }));
    if (signed === undefined) {
      throw new Error('AWS KMS returned no signature.');
    }

    return signed;
  },
);
```

`node:crypto` hashes what it signs, so `crypto.sign()` cannot sign a digest that is hashed
already. For an RSA key at hand, such as one in a PEM file, `privateEncrypt()` with PKCS#1 v1.5
padding signs the `DigestInfo` of SHA-256 followed by the digest, which is what an RSA signature
of PKCS#1 v1.5 is:

```js
import { constants, createPrivateKey, privateEncrypt } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { Signature } from 'fagus';

const key = createPrivateKey(readFileSync('signer.key'));
// The DigestInfo of SHA-256, which PKCS#1 v1.5 signs before the digest.
const digestInfo = Buffer.from('3031300d060960864801650304020105000420', 'hex');

const signature = Signature.withSigner(
  [readFileSync('signer.pem'), readFileSync('intermediate.pem')],
  (digest) => privateEncrypt({ key, padding: constants.RSA_PKCS1_PADDING }, Buffer.concat([digestInfo, digest])),
);
```

For ECDSA, `node:crypto` has no such way: sign with the key management service or HSM that holds
the key, or put the key into a PKCS#12 file. The callback is called while the document renders;
one that throws ends the render with its error, and the engine stops the worker, which waits for
the answer (the next document starts a new one).

### Timestamps and validation data

A timestamp from a time-stamping authority proves that the signature existed at that time
([pdf.md](pdf.md#timestamps-pades-b-t)). Fagus does not go to the network, so a callback asks the
authority: it gets the SHA-256 digest of the signature and returns the authority's answer (RFC
3161), the timestamp token or the whole response. `Signature.timestampRequest()` makes the
request to send:

```js
import { Signature } from 'fagus';

const signature = Signature.fromPkcs12('./signing.p12', process.env.SIGNING_PASSWORD).timestamp(async (digest) => {
  const response = await fetch('https://freetsa.org/tsr', {
    method: 'POST',
    headers: { 'Content-Type': 'application/timestamp-query' },
    body: Signature.timestampRequest(digest),
    signal: AbortSignal.timeout(10_000),
  });
  if (!response.ok) {
    throw new Error(`The time-stamping authority answered ${response.status}.`);
  }

  return new Uint8Array(await response.arrayBuffer());
});
```

FreeTSA is a free public authority, good for trying it out; qualified timestamps come from
qualified trust service providers. Should a token need more room than Fagus reserved, it signs
once more, so the callbacks may be called twice for one document.

`revocation()` adds the validation data (PAdES B-LT, with a timestamp): its callback gets a
`RevocationRequest` for each certificate of the signature and of its timestamp but the roots, and
returns what the certificate's OCSP responder or CRL distribution point answered, OCSP responses
and CRLs (DER), any number of each, and certificates the check needs; an empty array where the
status cannot be had ([pdf.md](pdf.md#long-term-signatures-pades-b-lt-and-b-lta)).
`archiveTimestamp()` adds a document timestamp after it (PAdES B-LTA):

```js
const longTerm = signature
  .revocation(async (request) => {
    for (const url of request.ocspUrls) {
      const response = await fetch(url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/ocsp-request' },
        body: request.ocspRequest,
        signal: AbortSignal.timeout(10_000),
      });
      if (response.ok) {
        return [new Uint8Array(await response.arrayBuffer())];
      }
    }
    for (const url of request.crlUrls) {
      const response = await fetch(url, { signal: AbortSignal.timeout(10_000) });
      if (response.ok) {
        return [new Uint8Array(await response.arrayBuffer())];
      }
    }

    return [];
  })
  .archiveTimestamp();
```

| `RevocationRequest` | |
|---|---|
| `certificate` | The certificate (DER), a `Uint8Array` |
| `issuer` | The certificate of its issuer (DER) |
| `ocspUrls` | The OCSP responders the certificate names |
| `crlUrls` | The CRLs the certificate names |
| `ocspRequest` | The OCSP request for the certificate (DER), to POST with the content type `application/ocsp-request` |

The callbacks of `withSigner()`, `timestamp()` and `revocation()` may return promises. One that
throws, or returns something other than a `Uint8Array` (an iterable of them for `revocation()`),
ends the render with that error, and the engine stops the worker, which waits for the answer.
Each call gets the engine's `timeout` to answer, as a resolver does
([above](#answer-requests-with-a-resolver)): one that has not answered by then ends the render with
an `EngineError`, and the engine stops the worker. A key management service or timestamp
authority that may take long needs a `timeout` that allows for it.

## `Sign`

`Sign` signs a finished PDF, made by Fagus earlier or by any other program, in the worker. The
PDF is signed as it is, as an incremental update, so that it stays byte for byte the start of the
signed one. What is kept, and when a PDF is refused, is described in
[pdf.md](pdf.md#sign-a-finished-pdf). Every method returns a changed copy.

```js
import { readFile } from 'node:fs/promises';
import { Fagus, Signature } from 'fagus';

const signature = Signature.fromPkcs12('./signing.p12', process.env.SIGNING_PASSWORD).reason('Rechnung');

const signed = await Fagus.sign(await readFile('invoice.pdf'), signature.visibleAt({ page: 1, x: 380, y: 760, width: 180, height: 50 }))
  .render();
await Fagus.signFile('./storage/invoice.pdf', signature).save('./storage/invoice-signed.pdf');
```

| Member | Description |
|---|---|
| `Sign.of(pdf: Pdf \| Uint8Array, signature: Signature): Sign` | The PDF `pdf` (the bytes of a PDF file or a rendered `Pdf`, never a path), to sign with `signature`. The bytes are not copied. |
| `Sign.file(path: string, signature: Signature): Sign` | The PDF file at `path`, read at once, synchronously. Throws a `FagusError` ("The PDF file `…` could not be read.") if it cannot be read. |
| `password(password: string \| null): Sign` | The user or the owner password of an encrypted PDF; either opens it, but only the owner password signs one whose permissions forbid adding form fields. |
| `render(engine?: Engine, options?: RenderOptions): Promise<Pdf>` | Signs the PDF with `engine` or `Fagus.engine()`. |
| `save(path: string, engine?: Engine, options?: RenderOptions): Promise<Pdf>` | Signs and writes the PDF to `path`. |

The signature is any [`Signature`](#sign-the-pdf), placed with `visibleAt()` or not at all:
`visibleOn()` needs the HTML of a document and is refused. The `Pdf` has its `bytes` and
`pages`, no diagnostics, and `timings` with only `pdf`. A PDF that cannot be signed rejects with
a `RenderError` that says why ([pdf.md](pdf.md#sign-a-finished-pdf) lists the messages). The
engine's [limits](#limits) apply as to a document.

## `Engine`

`Engine` is the `fagus` binary, running as a worker process. Make one when the defaults do not
fit, and make it the shared engine with `Fagus.useEngine()` or pass it to `render()`.

```js
import { Engine, Fagus } from 'fagus';

Fagus.useEngine(new Engine({
  binary: '/usr/local/bin/fagus',      // FAGUS_BINARY, the platform package or the PATH if left out
  fontDirectories: ['./resources/fonts'],
  sansSerif: 'Inter',                  // the families of sans-serif, serif and monospace
  serif: 'Source Serif 4',
  monospace: 'JetBrains Mono',
  timeout: 60,                         // seconds to wait for each answer of the worker
  systemFonts: false,
  locale: 'de-DE',
}));
```

### Options

`new Engine(options?: EngineOptions)` takes these options, each of which may be left out. The
units are those of the PHP package: seconds and megabytes, not milliseconds and bytes.

| Option | Type, default | Meaning |
|---|---|---|
| `binary` | `string`, none | The path of the `fagus` binary. If left out: `FAGUS_BINARY`, else the binary of the platform package, else `fagus` (`fagus.exe` on Windows) on the `PATH` ([below](#where-the-binary-comes-from)). A binary that is given here or in `FAGUS_BINARY` must exist and be executable; a relative path is taken from the current directory. |
| `fontDirectories` | `string[]`, `[]` | Directories with fonts for every document: TTF, OTF, TTC, OTC, WOFF and WOFF2 files, in the directory and its subdirectories. Each must exist: before it starts the worker, the engine rejects with an `EngineError` that names a missing one ("The font directory `…` does not exist. Create it or remove it from the engine's font directories."). |
| `sansSerif` | `string`, none | The family that `sans-serif` names. |
| `serif` | `string`, none | The family that `serif` names. |
| `monospace` | `string`, none | The family that `monospace` names. |
| `timeout` | `number`, `60` | Seconds to wait for each answer of the worker, and for each answer of a resolver or signature callback to a request of the worker. A worker or callback that does not answer in time stops the worker, and the request rejects with an `EngineError` ([limits](#limits)). Unlike in PHP, it applies on Windows too. |
| `systemFonts` | `boolean`, `false` | Whether the fonts installed on the machine serve too, as in Chrome. The output then depends on the machine. |
| `locale` | `string`, none | The language of the texts that form controls show of their own (button labels, date formats) and of the PDF where a document has no `lang`, such as `'de-DE'`. American English if left out. |
| `maxDocuments` | `number`, none | The documents a worker renders before the engine replaces it with a new one. A whole number of at least 1; no limit if left out ([below](#restart-workers)). |
| `maxMemory` | `number`, none | Megabytes of resident memory: a worker that has more after a document is replaced with a new one. The worker tells its size on Linux (now), macOS and FreeBSD (its peak); on Windows the limit does not apply. A whole number of at least 1; no limit if left out. |
| `onWarning` | `(message: string) => void`, none | Receives the engine's warnings: so far, that the binary is of another release than the package ([below](#warnings)). If left out, they go to `process.emitWarning()`. |
| `sandbox` | `boolean`, `true` | Whether the worker renders in its sandbox on Linux, without network, programs or writing files ([cli.md](cli.md#sandbox)). `false` starts it with `--no-sandbox`. |
| `allowRead` | `string[]`, `[]` | Directories the sandboxed worker may read besides fonts on Linux ([cli.md](cli.md#sandbox)). Each entry is passed as `--allow-read`; every file is readable if left out or empty. |
| `memoryBudget` | `number`, `2048` | Megabytes one document may take, all its parts together ([limits](#limits)). A document that needs more rejects with a `RenderError` with the diagnostic `limit.memory`. None if `0`. |
| `timeLimit` | `number`, a tenth less than `timeout` | Seconds one document may take in all. A document that takes longer rejects with a `RenderError` with the diagnostic `limit.time`, and the worker goes on. None if `0`. |

An option of another type than the table gives, `maxDocuments` or `maxMemory` that is not a whole
number of at least 1, a negative `memoryBudget` or `timeLimit`, a `timeout` that is not above 0,
and an empty `binary` throw an `InvalidArgumentError` that names the option ("The engine's timeout
must be a number of seconds above 0, or left out, not '30'."), as options may come from a
configuration file or the environment. `null` counts as left out. Form controls, fonts, generic
families and system fonts are described in [fonts.md](fonts.md).

The constructor does not start the worker. The worker starts with the first call that needs it
(`render()`, `merge()`, `sign()`, `addFont()`, `version()`, `sandbox()`), and the binary is
looked for then.

### Limits

`timeout` and `timeLimit` both bound time, in two ways:

- `timeout` is how long the engine waits for each answer of the worker. When it runs out, the
  engine stops the worker process (it may be stuck) and rejects with an `EngineError` ("The fagus
  worker did not answer within 60 seconds and was stopped."); the next document starts a new
  worker. Each answer of your resolver or signature callbacks to a request of the worker gets the
  same time: a callback that has not answered by then stops the worker as well, and the request
  rejects with an `EngineError` ("The callback that answers … did not answer within 60 seconds,
  the engine's `timeout`, and the fagus worker was stopped. …").
- `timeLimit` is how long one document may take in the worker, from start to end, including the
  time the worker waits for your callbacks. When it runs out, the worker ends the document itself
  and answers with an error: the request rejects with a `RenderError` whose diagnostics hold
  `limit.time`, and the same worker renders the next document.

By default `timeLimit` is a tenth less than `timeout` (54 seconds for 60), so that a document that
takes too long ends with a `RenderError` before the engine has to stop the worker. Set it higher,
or to `0` for none, for documents that ask for many resources and take longer than `timeout` in
all.

`memoryBudget` bounds what a document holds: decoded images (four bytes a pixel), layout, fonts
and resources. It is an estimate, not the worker's resident memory, which is larger; `maxMemory`
and the system's limits stay the last line ([deployment.md](deployment.md#untrusted-documents)).
The limits never change a PDF: a document within them renders as without them.

```js
new Engine({ memoryBudget: 1024, timeLimit: 20 });
```

A request travels to the worker in one message of at most 1 GiB, with its HTML, style sheets,
resources and attachments; a larger one is refused with an `InvalidArgumentError` before anything
is sent.

### The worker's lifetime

The worker process starts with the first document and keeps running, with its fonts and caches
warm, until the engine is closed. One engine serves every document of a server.

While a request runs or waits for its turn, the worker keeps Node.js running, so a render that
nobody awaits still finishes. While none does, the worker does not: a script ends when its own
work is done, without `close()`, and the worker, whose input closes with the process, ends with
it.

When a request fails with an `EngineError` (a timeout, a worker that exited), with the error of a
callback, or is cancelled while it runs, the worker is stopped and the next request starts a new
one. A `RenderError` leaves the worker running.

### Close the engine

`close(): Promise<void>` stops the worker once the requests made before it have ended. The worker
ends when its input closes; one that has not ended after two seconds is terminated. The engine
can still be used: the next request starts a new worker, which gets the fonts of `addFont()`
again.

`Engine` is async-disposable, so `await using` closes it at the end of a block:

```js
import { Engine, Fagus } from 'fagus';

{
  await using engine = new Engine({ fontDirectories: ['./fonts'] });
  await Fagus.html(html).save('invoice.pdf', engine);
}   // the worker is stopped here
```

`await using` needs Node.js 24 or newer, or TypeScript, which compiles it for Node.js 22. Close
an engine that you make for a task of its own, such as a batch, a test or a job; the shared
engine of a server needs no closing.

### Render in parallel

An engine has one worker, and a worker renders one document at a time. Requests given to the
same engine at once, with `Promise.all()` or from concurrent HTTP requests, wait for their turn
and run in the order they were made. To render several documents at the same time, use several
engines, each with its own worker process. A small pool hands each document to an engine that is
free:

```js
import { availableParallelism } from 'node:os';
import { Engine, Fagus } from 'fagus';

/** Renders documents, merges and signings on the first engine that is free. */
function pool(engines) {
  const free = [...engines];
  const waiting = [];

  return async (task, options) => {
    const engine = free.pop() ?? await new Promise((resolve) => waiting.push(resolve));
    try {
      return await task.render(engine, options);
    } finally {
      const next = waiting.shift();
      if (next === undefined) {
        free.push(engine);
      } else {
        next(engine);
      }
    }
  };
}

const render = pool(Array.from({ length: Math.min(4, availableParallelism()) }, () => new Engine()));

const pdfs = await Promise.all(invoices.map((invoice) => render(Fagus.html(invoice.html))));
```

Each worker takes memory of its own (about 20 MB for the binary alone, more for large documents)
and compresses on two threads of its own ([deployment.md](deployment.md#threads)); more workers than processor
cores gain nothing. In a cluster of Node.js processes, each process has its own engines.

### Restart workers

A worker that has rendered a large document keeps much of the memory it needed, in the allocator
([deployment.md](deployment.md#restart-workers)). The engine can replace it with a new one after
a number of documents, or after a document that leaves it larger than a limit:

```js
new Engine({
  maxDocuments: 500,   // a new worker after 500 documents
  maxMemory: 256,      // or after a document that leaves the worker with more than 256 MB
});
```

The engine closes the worker after the document that reaches a limit, in the background, and the
next document starts a new one, which gets the fonts of `addFont()` again; the start of a process
costs a few milliseconds once. Both are off by default.

### Cancel a render

`render()`, `save()` and the `render()` and `save()` of `Merge` and `Sign` take an `AbortSignal` in
their options, as do `engine.render()`, `engine.merge()` and `engine.sign()`. A request that waits
for its turn rejects at once and never starts; one that runs stops the worker, which the next
request replaces. Either way the promise rejects with the signal's reason:

```js
try {
  await Fagus.html(html).render(engine, { signal: AbortSignal.timeout(5000) });
} catch (error) {
  if (error.name === 'TimeoutError') {
    // took longer than five seconds
  }
}
```

### Fonts

`addFont(data: Uint8Array): Promise<number>` adds a font (TTF, OTF, TTC, OTC, WOFF or WOFF2 data)
for all later documents of the engine and resolves with the number of faces in it. The engine
keeps a copy and hands it to every new worker it starts. Data that is not a font rejects with an
`EngineError` ("the data is not a supported font"), and the worker goes on.

```js
await Fagus.engine().addFont(await readFile('./resources/fonts/CorporateSans.otf'));
```

### `version()`, `sandbox()` and `Engine.PROTOCOL`

`version(): Promise<string>` is the version of the running binary, such as `'1.4.1'`.
`sandbox(): Promise<Sandbox>` is how much of its [sandbox](cli.md#sandbox) the running worker is
in: `'on'`, `'partial'` (the kernel lacks Landlock or seccomp) or `'off'` (turned off, or not
Linux). Both start the worker if it is not running, and wait for the requests made before them.

`Engine.PROTOCOL` is the version of the worker protocol this package speaks: `1`. A binary that
speaks another protocol is refused with an `EngineError` that names the binary, both versions and
what to do ([troubleshooting.md](troubleshooting.md#another-protocol)).

### Warnings

A binary of another release that speaks the same protocol renders, but ignores options newer than
itself and may lay out differently ([protocol.md](protocol.md#versions)). The engine warns about
it once per process, binary and version: through `onWarning`, or else with
`process.emitWarning()`, as a `FagusWarning` with the code `FAGUS_OTHER_RELEASE`, which Node.js
prints to standard error:

```text
(node:4711) [FAGUS_OTHER_RELEASE] FagusWarning: The fagus binary `/usr/local/bin/fagus` is version 1.4.0, this package fagus 1.4.1. Both speak protocol 1, so documents render, but a binary of another release ignores options newer than itself and may lay out differently. Use the binary that comes with the package (leave out the `binary` option and FAGUS_BINARY), or point them at the binary of version 1.4.1.
```

To send them to your logger instead:

```js
new Engine({ onWarning: (message) => logger.warn(message) });
```

## `Diagnostic`

`Diagnostic` has these read-only properties:

| Property | Type | Meaning |
|---|---|---|
| `severity` | `Severity` | `'info'`, `'warning'` or `'error'`. |
| `code` | `string` | A stable code, such as `css.unknown-property` or `resource.not-loaded`. |
| `message` | `string` | What happened, in English. |
| `source` | `string` | Where: `<style> 1` (the first `<style>` element), the URL of a linked style sheet, the name given to `stylesheet()`, `html`, `resources` or `pdf`. |
| `line` | `number` | 1-based line in the source, 0 if unknown. |
| `column` | `number` | 1-based column, 0 if unknown. |

`String(diagnostic)` (its `toString()`) is one line in the format
`source:line:column: severity[code]: message`, without line and column where they are unknown:

```js
for (const diagnostic of pdf.diagnostics) {
  if (diagnostic.code === 'resource.not-loaded') {
    logger.warn(String(diagnostic));
  }
}
// resources: warning[resource.not-loaded]: image `logo.png` could not be loaded
```

The codes are listed in [troubleshooting.md](troubleshooting.md#read-diagnostics).

## Errors

All errors of Fagus extend `FagusError`, which extends `Error`. Catch `FagusError` to handle
anything that goes wrong in Fagus.

```js
import { EngineError, Fagus, RenderError } from 'fagus';

try {
  const pdf = await Fagus.html(html).accessible().render();
} catch (error) {
  if (error instanceof RenderError) {
    // The document cannot be rendered as asked, or has diagnostics in strict mode.
    for (const diagnostic of error.diagnostics) {
      // those strict mode refused, or those found before rendering failed
    }
  } else if (error instanceof EngineError) {
    // The binary was not found, could not be started, timed out or stopped.
  }
  throw error;
}
```

| Error | When |
|---|---|
| `FagusError` | Base class. Itself when `pdf.save()` (and so `save()`) cannot write the file, when `addFile()` or `Fagus.signFile()` cannot read the PDF, and when `pdf.layout()` was not reported. |
| `RenderError` | The document cannot be rendered (for example PDF/UA requirements that are not met), or has diagnostics in strict mode; PDFs cannot be merged, or a PDF cannot be signed; a document exceeded its memory budget or time limit. Its `diagnostics` holds the diagnostics strict mode refused, or those found before rendering failed (CSS that was ignored, resources that are missing, `limit.memory`, `limit.time`), which often explain the failure. |
| `EngineError` | The binary was not found or could not be started, a font directory does not exist, the worker did not answer within the timeout, it stopped, it speaks another protocol, it cannot encrypt, sign or make form fields (a binary older than the option, which would have ignored it), it is older than merging or signing finished PDFs, or a font given to `addFont()` cannot be read. When the worker has exited, the message ends with its exit code and what it wrote to its error output. |
| `InvalidArgumentError` | A value Fagus does not know or cannot use: an unknown PDF/A level, profile, permission, certification, page mode, page layout or disposition (also one that is not a string), `encrypt()` without a password, an image quality outside 1 to 100, a zoom that is not above 0, an attachment name that is empty or has control characters, an empty path to save to (before anything is rendered), pages to merge that are no page numbers, a merge without PDFs, an invalid `Date`, engine options of the wrong type or out of range. |

A value of the wrong type, such as a number for the HTML, a string for the bytes of a PDF, a
callback that is not a function or a `Date` that is a string, throws a `TypeError`, as PHP's type
declarations do (the options of `Engine` and the names an option takes, which may come from
configuration, throw an `InvalidArgumentError` instead); so does a resolver or a callback of a signature that returns the wrong type.
`EngineError`, `RenderError` and `InvalidArgumentError` keep their class names in `error.name`.

The exact messages are listed in [troubleshooting.md](troubleshooting.md).

## TypeScript

The package is written in TypeScript and brings its type declarations; there is nothing to install
besides it and `@types/node`, which they refer to. A `tsconfig.json` with `"module": "nodenext"`
(or `node16`, `node18`, `node20`) or `"moduleResolution": "bundler"` finds them through the
package's `exports`; the old `"moduleResolution": "node"` (`node10`) does not look there and finds
no types.

```ts
import { Engine, Fagus, type Conformance, type Resolver } from 'fagus';

const level: Conformance = '3b';
const resolve: Resolver = async (url) => (url === 'logo.png' ? new Uint8Array(logo) : null);

const engine = new Engine({ locale: 'de-DE' });
const pdf = await Fagus.html(html).resolver(resolve).pdfA(level).render(engine);
```

Besides the classes, the package exports the types of their arguments:

| Type | For |
|---|---|
| `Conformance`, `InvoiceProfile`, `Relationship`, `Permission`, `PageMode`, `PageLayout`, `Zoom` | The values of `pdfA()`, `facturX()`, `attach()`, `encrypt()` and `initialView()`. |
| `AttachOptions`, `FacturXOptions`, `EncryptOptions`, `InitialViewOptions` | Their options. |
| `Resolver`, `ManyResolver`, `ResolvedData`, `ResolvedMany` | The callbacks of `resolver()` and `resolveMany()` and what they return. |
| `EngineOptions`, `RenderOptions`, `Sandbox` | The options of `Engine` and of `render()`, and what `sandbox()` resolves with. |
| `Pages` | The pages of `Merge.add()`. |
| `Signer`, `SignatureAlgorithm`, `Timestamper`, `RevocationResolver`, `SignatureArea`, `Certification` | The callbacks and values of `Signature`. |
| `Severity`, `LayoutSection` | The values of `Diagnostic.severity` and `LayoutRow.section`. |

TypeScript takes the string values as written above, in lower case; at run time they are taken in
any case. A minor release may add values to these types, but not to `Severity`, so a `switch` over
one of them needs a `default` ([stability.md](stability.md#what-is-covered)).

## Where the binary comes from

The engine takes the first of these:

1. The `binary` option of `Engine`.
2. `FAGUS_BINARY`, if it is set and not empty.
3. The binary of the platform package, `@nforst/fagus-<platform>`, found from the `fagus` package
   as Node.js finds a dependency.
4. `fagus` (`fagus.exe` on Windows) on the `PATH`.

A binary named in the first two must exist and be executable, otherwise the engine does not fall
back but rejects with an `EngineError` ("The fagus binary `/usr/local/bin/fagus` could not be
started. It does not exist or is not executable."). A relative path there is taken from the
current directory of the process (`process.cwd()`) when the worker starts and made absolute, so
that a name without a directory, such as `fagus`, never becomes a search of the `PATH`. It looks
for the binary each time it starts a worker, not when the package is imported.

### The platform packages

| Package | `os` | `cpu` | `libc` | Rust target |
|---|---|---|---|---|
| `@nforst/fagus-linux-x64-gnu` | `linux` | `x64` | `glibc` | `x86_64-unknown-linux-gnu` |
| `@nforst/fagus-linux-arm64-gnu` | `linux` | `arm64` | `glibc` | `aarch64-unknown-linux-gnu` |
| `@nforst/fagus-linux-x64-musl` | `linux` | `x64` | `musl` | `x86_64-unknown-linux-musl` |
| `@nforst/fagus-linux-arm64-musl` | `linux` | `arm64` | `musl` | `aarch64-unknown-linux-musl` |
| `@nforst/fagus-darwin-x64` | `darwin` | `x64` | | `x86_64-apple-darwin` |
| `@nforst/fagus-darwin-arm64` | `darwin` | `arm64` | | `aarch64-apple-darwin` |
| `@nforst/fagus-win32-x64` | `win32` | `x64` | | `x86_64-pc-windows-msvc` |
| `@nforst/fagus-freebsd-x64` | `freebsd` | `x64` | | `x86_64-unknown-freebsd` |

Each holds the binary of the GitHub release of the same version, byte for byte, as `fagus` (or
`fagus.exe`) next to its `package.json`, with `LICENSE-MIT`, `LICENSE-APACHE` and
`THIRD-PARTY-NOTICES`. `fagus` lists each as an optional dependency at its exact version, so the
binary is always the one of the package's release. On Linux, the engine takes the package of the
C library Node.js runs with and, where that one is missing, the other: the musl binary is linked
statically and runs under glibc too. A binary that has lost its executable bit, as some tools that
copy packages leave it, is made executable on first use. The names of the packages and where the
binary lies in them are not API ([stability.md](stability.md#what-is-covered)): import nothing
from them, and set `FAGUS_BINARY` if you need the path.

npm checks each package against the SHA-512 sum in the lockfile when it installs it. Each version
is published with a provenance attestation that names the workflow run that built it; `npm audit
signatures` checks the registry's signatures and these attestations of what is installed
([SECURITY.md](../SECURITY.md#verify-a-binary)). The engine itself does not check the binary when
it starts it.

### Bundlers

The package can go into a bundle (esbuild, webpack, Rollup, the build of a framework): it reads
no file of its own at run time. Its version, which it compares with the binary's
([warnings](#warnings)), is a constant in its code, `npm version` writes it there when a release
is prepared, and a test checks it against `package.json`. The binary cannot go into the bundle:
the engine looks for the platform package from where its code runs, which is then the bundle, so
deploy a `node_modules` with `@nforst/fagus-<platform>` next to the bundle or above it, or set
`FAGUS_BINARY`. Marking `fagus` as external keeps it out of the bundle altogether
([deployment.md](deployment.md#read-only-file-systems-serverless-functions-and-bundlers)).

### A binary of your own

`FAGUS_BINARY` names a binary that the engine uses instead of the platform package, for example
one built from source or one in a directory of the image:

```sh
cargo build --release -p fagus-cli
export FAGUS_BINARY=/path/to/fagus/target/release/fagus
```

The binary must speak the package's protocol; use the one of the same release. A binary of
another release with the same protocol works, but ignores options newer than itself, and the
engine [warns](#warnings) about it. Platforms without a platform package, servers without access
to the npm registry and read-only file systems are covered in [deployment.md](deployment.md#nodejs).

### When the binary is not found

```text
The fagus binary was not found. It comes with the package @nforst/fagus-linux-x64-gnu, an optional dependency of fagus, which is not installed. The usual causes: the dependencies were installed with `--omit=optional` or `--no-optional`, which leave it out (install them without); or node_modules or package-lock.json come from another platform, as when a Docker image for Linux is built from files made on macOS (install the dependencies where the code runs, with `npm ci` in the image, and keep node_modules out of what is copied into it). Otherwise set FAGUS_BINARY to the path of a fagus binary, or put one on the PATH.
```

The platform package of the machine is not in `node_modules`:

- **Installed with `--omit=optional`.** Install again without it, also in Docker builds and CI
  (`npm ci --omit=dev` is fine). `NODE_ENV=production` does not leave optional dependencies out.
- **`node_modules` from another platform.** A `node_modules` installed on a Mac and copied into a
  Linux image holds the package for macOS. Run `npm ci` in the image, and put `node_modules` into
  `.dockerignore`.
- **A lockfile without the package.** `package-lock.json` should list all eight
  `@nforst/fagus-*` packages, which npm writes whatever platform it runs on. Where one is missing,
  delete `node_modules` and `package-lock.json` and install again ([deployment.md](deployment.md#docker-and-alpine)).

```text
There is no fagus binary for linux-arm; fagus brings binaries for darwin-arm64, darwin-x64, linux-x64, linux-arm64, win32-x64 and freebsd-x64. Build it from source with `cargo build --release` and set FAGUS_BINARY to it, or put it on the PATH.
```

There is no platform package for this system, such as Linux on 32-bit ARM, Windows on ARM or
FreeBSD on arm64. Build the binary from source and set `FAGUS_BINARY`.

```text
The fagus binary `/app/node_modules/@nforst/fagus-linux-x64-gnu/fagus` is not executable, and it could not be made so: EROFS: read-only file system, chmod '/app/node_modules/@nforst/fagus-linux-x64-gnu/fagus'. Make it executable (`chmod 755`), or set FAGUS_BINARY to a binary that is.
```

The binary lost its executable bit on the way, and the engine cannot set it, as on a read-only
file system. Install the dependencies with a tool that keeps the modes of files, run
`chmod 755` on the binary while the image is built, or set `FAGUS_BINARY`.

## Differences from the PHP package

The API follows the [PHP API](php.md), so that its documentation carries over. What differs:

- **Asynchronous.** `render()`, `save()`, `version()`, `sandbox()`, `addFont()` and `close()`
  return promises. Resolvers and the callbacks of a signature may return promises, and a resolver
  is called for a batch of URLs at once ([above](#answer-requests-with-a-resolver)).
- **Options objects instead of named arguments.** `attach()`, `facturX()`, `encrypt()`,
  `initialView()`, `visibleAt()` and the `Engine` constructor take an object:
  `encrypt({ userPassword: password })` for `encrypt(userPassword: $password)`,
  `visibleAt({ page: 1, x: 380, y: 760, width: 180, height: 50 })` for
  `visibleAt(1, 380, 760, 180, 50)`.
- **Strings instead of enums.** `Conformance`, `InvoiceProfile`, `Relationship`, `Permission`,
  `PageMode`, `PageLayout`, `Zoom`, `Certification` and `Severity` are types of strings, with the
  values of the PHP enums: `pdfA('3b')`, `certify('fill-forms')`, `diagnostic.severity === 'error'`.
- **`undefined` for PHP's `null`.** An option that is left out is `undefined`; the methods and
  options that take `null` in PHP take `null` here too. What finds nothing returns `undefined`,
  such as `layout.element('missing')`.
- **Bytes are `Uint8Array`s.** A `Buffer` is one. HTML, CSS and the data of resources may be
  strings, encoded as UTF-8; PDFs, PKCS#12 files, fonts and what the callbacks of a signature
  return must be bytes, as a string would break them.
- **Properties instead of getters.** `pdf.bytes`, `pdf.pages`, `pdf.diagnostics`, `pdf.timings`,
  `error.diagnostics` and `merge.count` for `bytes()`, `pages()`, `diagnostics()`, `timings()`
  and `count()`. `Sign` has no `bytes()`: `(await sign.render()).bytes`.
- **The `Layout…` classes.** `Fagus\Layout\Page`, `Element`, `Box`, `Row` and `Section` are
  `LayoutPage`, `LayoutElement`, `LayoutBox`, `LayoutRow` and the type `LayoutSection`.
- **Errors instead of exceptions.** `FagusError`, `EngineError`, `RenderError` and
  `InvalidArgumentError` for `FagusException` and the rest. There is no `InstallException`.
- **No `cache()`.** Wrap the resolver ([above](#keep-what-a-resolver-fetched)).
- **No `inline()` and `download()`.** Send `pdf.bytes` with `Pdf.contentDisposition()`
  ([above](#send-the-pdf-over-http)).
- **No installer.** The binary comes with a platform package from the npm registry, not from a
  download at install time; there is no `Installer`, `fagus-install`, `FAGUS_DOWNLOAD_URL`,
  `FAGUS_GITHUB_TOKEN` or `FAGUS_INSTALL_STRICT`, and no SHA-256 check when the engine starts, as
  npm checks the package against the lockfile ([ADR 10](adr/0010-clients-for-other-languages.md)).
- **No Laravel integration.**
- **The engine.** It has no destructor: an idle worker does not keep the process running, and
  `close()` or `await using` stops it ([above](#close-the-engine)). The `timeout` applies on
  Windows too. Warnings go to `process.emitWarning()` instead of PHP's error log. A render can be
  cancelled with an `AbortSignal`. Requests made at once wait for their turn
  ([above](#render-in-parallel)).
- **Files are read synchronously** by `Merge.addFile()`, `Fagus.signFile()` (`Sign.file()`) and
  `Signature.fromPkcs12()`, as in PHP. In a server, read them with `readFile()` from
  `node:fs/promises` and pass the bytes, so that a large file does not hold up the event loop.
