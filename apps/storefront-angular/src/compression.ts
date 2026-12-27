import { promisify } from 'node:util';
import { brotliCompress, constants, gzip } from 'node:zlib';

const brotli = promisify(brotliCompress);
const gzipped = promisify(gzip);

export type ContentCoding = 'br' | 'gzip';

/** Best coding the browser accepts (`Accept-Encoding`, RFC 9110 §12.5.3), or `null` for plain bytes. */
export function preferredCoding(accept: string | string[] | undefined): ContentCoding | null {
  const accepted = new Map(
    String(accept ?? '')
      .toLowerCase()
      .split(',')
      .map((entry) => {
        const [name = '', ...params] = entry.split(';').map((part) => part.trim());
        const quality = params.find((param) => param.startsWith('q='));
        return [name, quality ? Number(quality.slice(2)) : 1] as const;
      }),
  );
  const accepts = (name: string) => (accepted.get(name) ?? accepted.get('*') ?? 0) > 0;
  return accepts('br') ? 'br' : accepts('gzip') ? 'gzip' : null;
}

/** Off the main thread. `quality`: Brotli 0–11 and gzip 1–9 trade time for size. */
export function compress(body: Buffer, coding: ContentCoding, quality: { br: number; gzip: number }): Promise<Buffer> {
  return coding === 'br'
    ? brotli(body, {
        params: {
          [constants.BROTLI_PARAM_QUALITY]: quality.br,
          [constants.BROTLI_PARAM_SIZE_HINT]: body.length,
        },
      })
    : gzipped(body, { level: quality.gzip });
}
