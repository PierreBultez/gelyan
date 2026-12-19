import { Writable } from 'node:stream';

import { describe, expect, it } from 'vitest';

import { pipeUpstreamBody } from './proxy-stream';

describe('public file streaming proxy', () => {
  it('bounds queued bytes while a slow consumer drains an upstream body', async () => {
    const chunkSize = 64 * 1024;
    const total = 50 * 1024 * 1024;
    const chunk = new Uint8Array(chunkSize);
    let pulled = 0;
    const body = new ReadableStream<Uint8Array>({
      pull(controller) {
        if (pulled >= total) {
          controller.close();
          return;
        }
        pulled += chunkSize;
        controller.enqueue(chunk);
      },
    });
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    let firstWrite!: () => void;
    const firstWriteStarted = new Promise<void>((resolve) => {
      firstWrite = resolve;
    });
    let writes = 0;
    let writtenBytes = 0;
    const destination = new Writable({
      highWaterMark: 16 * 1024,
      write(value, _encoding, callback) {
        writes += 1;
        writtenBytes += value.length;
        if (writes === 1) {
          firstWrite();
          gate.then(() => callback());
        } else {
          callback();
        }
      },
    });
    const controller = new AbortController();
    const streaming = pipeUpstreamBody(body, destination, controller.signal);
    await firstWriteStarted;
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(pulled).toBeLessThan(8 * 1024 * 1024);
    expect(destination.writableLength).toBeLessThan(4 * 1024 * 1024);
    release();
    await streaming;
    expect(pulled).toBe(total);
    expect(writtenBytes).toBe(total);
  });
});
