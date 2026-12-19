import { Readable, type Writable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import type { ReadableStream as NodeReadableStream } from 'node:stream/web';

/**
 * Pipe a public file from an upstream fetch response into a Node response with real
 * backpressure. `Readable.fromWeb` + `pipeline` pause the upstream reader when the destination
 * cannot accept more bytes, so a slow client cannot make the proxy accumulate the whole file.
 */
export async function pipeUpstreamBody(
  body: ReadableStream<Uint8Array>,
  destination: Writable,
  signal: AbortSignal,
): Promise<void> {
  const source = Readable.fromWeb(body as unknown as NodeReadableStream<Uint8Array>);
  await pipeline(source, destination, { signal });
}
