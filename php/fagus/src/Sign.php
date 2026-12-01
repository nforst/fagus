<?php

declare(strict_types=1);

namespace Fagus;

use Fagus\Exception\FagusException;
use SensitiveParameter;

/**
 * A finished PDF to sign: made by Fagus earlier or by any other program, signed as it is, as an
 * incremental update, so that the PDF given stays byte for byte the start of the signed one, as
 * for an invoice stored when it was issued and signed later. Every method returns a changed copy;
 * the signing itself never changes.
 *
 *     Fagus::sign($invoice, Signature::fromPkcs12('firma.p12', $password))->save('signed.pdf');
 *
 * A PDF signed already gets another signature beside the ones it has; one certified to allow no
 * changes is refused, as is a certification of a PDF signed already. A visible signature shows in
 * an area of a page ({@see Signature::visibleAt()}); {@see Signature::visibleOn()} needs the HTML
 * of a document and is refused. An encrypted PDF needs one of its passwords ({@see self::password()}).
 */
final class Sign
{
    private ?string $password = null;

    private function __construct(
        private readonly string $pdf,
        private readonly Signature $signature,
    ) {}

    /**
     * The PDF `$pdf` (a PDF file as a string, or a rendered {@see Pdf}), to sign with `$signature`.
     */
    public static function of(Pdf|string $pdf, Signature $signature): self
    {
        return new self($pdf instanceof Pdf ? $pdf->bytes() : $pdf, $signature);
    }

    /**
     * The PDF file at `$path`, read now, to sign with `$signature`.
     *
     * @throws FagusException when the file cannot be read
     */
    public static function file(string $path, Signature $signature): self
    {
        $data = is_file($path) ? @file_get_contents($path) : false;
        if ($data === false) {
            throw new FagusException("The PDF file `{$path}` could not be read.");
        }

        return new self($data, $signature);
    }

    /**
     * The user or the owner password of an encrypted PDF: either opens it.
     */
    public function password(#[SensitiveParameter] ?string $password): self
    {
        $copy = clone $this;
        $copy->password = $password;

        return $copy;
    }

    /**
     * Signs the PDF.
     */
    public function render(?Engine $engine = null): Pdf
    {
        return ($engine ?? Fagus::engine())->sign($this);
    }

    /**
     * Signs the PDF and returns the signed PDF file.
     */
    public function bytes(?Engine $engine = null): string
    {
        return $this->render($engine)->bytes();
    }

    public function save(string $path, ?Engine $engine = null): Pdf
    {
        $pdf = $this->render($engine);
        $pdf->save($path);

        return $pdf;
    }

    /**
     * Signs the PDF and sends it to the browser to show it, as {@see Pdf::inline()}.
     */
    public function inline(string $filename = 'document.pdf', ?Engine $engine = null): Pdf
    {
        $pdf = $this->render($engine);
        $pdf->inline($filename);

        return $pdf;
    }

    /**
     * Signs the PDF and sends it to the browser as a download, as {@see Pdf::download()}.
     */
    public function download(string $filename = 'document.pdf', ?Engine $engine = null): Pdf
    {
        $pdf = $this->render($engine);
        $pdf->download($filename);

        return $pdf;
    }

    /**
     * The signature the PDF is signed with, which answers the engine's questions.
     *
     * @internal
     */
    public function signature(): Signature
    {
        return $this->signature;
    }

    /**
     * The sign request of the worker protocol (`G`): its header and data blocks, the PDF first.
     *
     * @return array{0: array<string, mixed>, 1: list<string>}
     *
     * @internal
     */
    public function request(int $id): array
    {
        $blobs = [$this->pdf];
        $add = static function (string $data) use (&$blobs): int {
            $blobs[] = $data;

            return count($blobs) - 1;
        };
        $header = ['id' => $id, 'pdf' => 0, 'signature' => $this->signature->header($add)];
        if ($this->password !== null && $this->password !== '') {
            $header['password'] = $this->password;
        }

        return [$header, $blobs];
    }
}
