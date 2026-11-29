<?php

declare(strict_types=1);

namespace Fagus\Laravel\Facades;

use Fagus\Engine;
use Fagus\Laravel\PdfFactory;
use Fagus\Laravel\PendingMerge;
use Fagus\Laravel\PendingPdf;
use Fagus\Laravel\PendingSign;
use Fagus\Pdf;
use Fagus\Signature;
use Illuminate\Support\Facades\Facade;

/**
 * @method static PendingPdf html(string $html)
 * @method static PendingPdf xhtml(string $xml)
 * @method static PendingPdf view(string $view, array<string, mixed> $data = [], array<string, mixed> $mergeData = [])
 * @method static PendingMerge merge(iterable<Pdf|PendingPdf|string> $pdfs = [])
 * @method static PendingSign sign(Pdf|PendingPdf|string $pdf, Signature $signature)
 * @method static PendingSign signFile(string $path, Signature $signature)
 * @method static PendingSign signFromDisk(string $path, Signature $signature, ?string $disk = null)
 * @method static Engine engine()
 *
 * @see PdfFactory
 */
final class Fagus extends Facade
{
    protected static function getFacadeAccessor(): string
    {
        return 'fagus';
    }
}
