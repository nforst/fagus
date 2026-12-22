<?php

declare(strict_types=1);

namespace Fagus\Tests;

use Fagus\Exception\EngineException;
use Fagus\Internal\Channel;
use PHPUnit\Framework\Attributes\Test;
use PHPUnit\Framework\TestCase;

/**
 * Writes through the channel to a process that takes them late or not at all, with more data
 * than a pipe holds.
 */
final class ChannelTest extends TestCase
{
    /** @var resource|null */
    private $process;

    /** @var array<int, resource> */
    private array $pipes = [];

    protected function setUp(): void
    {
        if (PHP_OS_FAMILY === 'Windows') {
            $this->markTestSkipped('PHP cannot wait for pipes with a time limit on Windows.');
        }
    }

    protected function tearDown(): void
    {
        array_map(fclose(...), array_filter($this->pipes, is_resource(...)));
        if (is_resource($this->process)) {
            proc_terminate($this->process, 9);
            proc_close($this->process);
        }
    }

    #[Test]
    public function it_gives_up_on_a_process_that_does_not_read(): void
    {
        $channel = $this->channel('sleep(30);', 0.2);
        $start = microtime(true);

        try {
            $channel->write('D', [], [str_repeat('a', 1_000_000)]);
            $this->fail('No timeout.');
        } catch (EngineException $exception) {
            $this->assertSame('The fagus worker did not answer within 0.2 seconds and was stopped.', $exception->getMessage());
        }
        $elapsed = microtime(true) - $start;
        $this->assertGreaterThanOrEqual(0.2, $elapsed);
        $this->assertLessThan(1.0, $elapsed);
    }

    #[Test]
    public function it_waits_for_a_process_that_reads_late(): void
    {
        // It starts to read late, though within the timeout, and says how much it got.
        $channel = $this->channel('usleep(300000); echo strlen(stream_get_contents(STDIN));', 1.0);

        $channel->write('D', [], [str_repeat('a', 1_000_000)]);
        fclose($this->pipes[0]);

        // 4 bytes of length, 1 of kind, 4 of header length, the header `{"blobs":[1000000]}`, the blob.
        $this->assertSame((string) (4 + 1 + 4 + 19 + 1_000_000), stream_get_contents($this->pipes[1]));
    }

    #[Test]
    public function it_reports_a_process_that_has_ended(): void
    {
        $channel = $this->channel('', 5.0);
        while (proc_get_status($this->process)['running']) {
            usleep(1000);
        }
        $start = microtime(true);

        try {
            $channel->write('D', [], [str_repeat('a', 1_000_000)]);
            $this->fail('No exception from a process that has ended.');
        } catch (EngineException $exception) {
            $this->assertSame('The fagus worker stopped.', $exception->getMessage());
        }
        $this->assertLessThan(1.0, microtime(true) - $start);
    }

    /**
     * A channel to a PHP process that runs `$code`.
     */
    private function channel(string $code, float $timeout): Channel
    {
        $process = proc_open([PHP_BINARY, '-r', $code], [0 => ['pipe', 'rb'], 1 => ['pipe', 'wb'], 2 => ['file', '/dev/null', 'w']], $pipes);
        $this->assertIsResource($process);
        $this->process = $process;
        $this->pipes = $pipes;

        return new Channel($pipes[1], $pipes[0], $timeout);
    }
}
