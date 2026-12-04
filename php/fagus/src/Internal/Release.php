<?php

declare(strict_types=1);

namespace Fagus\Internal;

/**
 * The release of the fagus binary that this package works with. `tools/pin-binaries.php` writes
 * this file when the binaries of a release are built.
 *
 * @internal
 */
final class Release
{
    /** The version of the binary. */
    public const string VERSION = '1.4.0';

    /** The GitHub repository whose releases hold the binaries. */
    public const string REPOSITORY = 'nforst/fagus';

    /**
     * The SHA-256 of the binary for each target. Empty in a development version, which has no
     * built binaries.
     *
     * @var array<string, string>
     */
    public const array BINARIES = [
        'aarch64-apple-darwin' => '4b8b012af715cce7abae952a644451cdf79cb672b6b2d72d2a7b2567e9b12d1a',
        'aarch64-unknown-linux-gnu' => '4ef70c020115bdd0ac8ad48ad1961d1e55074669adcf13c17524a92b4f87cf67',
        'aarch64-unknown-linux-musl' => '87c1367e12eab53f3beb965c07043a4f23e6577a90c5dec6bf5ae2453e765d1b',
        'x86_64-apple-darwin' => '1f1a728092b75293d86171a562e9d074b393d414f91897163815b8911f6074ad',
        'x86_64-pc-windows-msvc' => '9b90696a689eba8d4ded0b26810741d19923a69c5783d56f2cacb6bdcab91328',
        'x86_64-unknown-freebsd' => '522652cc058d95af13d7dcbbc9b5c5dda2a27ddba2102d49446728ca32390c48',
        'x86_64-unknown-linux-gnu' => '14c69734735aee204c1e6750898d4a407e5f4ed364287018a65c2725adb88ef2',
        'x86_64-unknown-linux-musl' => '122eee1de9a9365a8804f76d6c79b96005434541aa5b69ea9d56519ad06992d4',
    ];
}
