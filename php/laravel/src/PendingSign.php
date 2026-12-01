<?php

declare(strict_types=1);

namespace Fagus\Laravel;

use Fagus\Engine;
use Fagus\Pdf;
use Fagus\Sign;
use Illuminate\Contracts\Support\Responsable;
use Illuminate\Http\Response;
use Illuminate\Support\Facades\Storage;
use SensitiveParameter;
use Symfony\Component\HttpFoundation\HeaderUtils;

/**
 * A finished PDF to sign: the methods of {@see Sign}, plus responses and storage. Every method
 * returns a changed copy. Returned from a controller, it shows the signed PDF in the browser.
 */
final class PendingSign implements Responsable
{
    private string $filename = 'document.pdf';

    public function __construct(
        private readonly Engine $engine,
        private readonly Sign $sign,
    ) {}

    /**
     * The user or the owner password of an encrypted PDF: either opens it.
     */
    public function password(#[SensitiveParameter] ?string $password): self
    {
        return $this->with($this->sign->password($password));
    }

    /**
     * The file name for downloads and the browser.
     */
    public function name(string $filename): self
    {
        $copy = clone $this;
        $copy->filename = $filename;

        return $copy;
    }

    public function render(): Pdf
    {
        return $this->sign->render($this->engine);
    }

    /**
     * Signs the PDF and returns the signed PDF file.
     */
    public function bytes(): string
    {
        return $this->render()->bytes();
    }

    public function save(string $path): Pdf
    {
        return $this->sign->save($path, $this->engine);
    }

    /**
     * Stores the signed PDF on a filesystem disk.
     */
    public function store(string $path, ?string $disk = null): Pdf
    {
        $pdf = $this->render();
        Storage::disk($disk)->put($path, $pdf->bytes());

        return $pdf;
    }

    public function download(?string $filename = null): Response
    {
        return $this->response('attachment', $filename ?? $this->filename);
    }

    public function inline(?string $filename = null): Response
    {
        return $this->response('inline', $filename ?? $this->filename);
    }

    public function toResponse($request): Response
    {
        return $this->inline();
    }

    public function sign(): Sign
    {
        return $this->sign;
    }

    private function with(Sign $sign): self
    {
        $copy = new self($this->engine, $sign);
        $copy->filename = $this->filename;

        return $copy;
    }

    private function response(string $disposition, string $filename): Response
    {
        $fallback = preg_replace('/[^\x20-\x7e]|[\/\\\\%]/', '_', $filename) ?? 'document.pdf';

        return new Response($this->render()->bytes(), 200, [
            'Content-Type' => 'application/pdf',
            'Content-Disposition' => HeaderUtils::makeDisposition($disposition, $filename, $fallback),
        ]);
    }
}
