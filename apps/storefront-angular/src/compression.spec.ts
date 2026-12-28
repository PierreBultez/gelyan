import { brotliDecompressSync, gunzipSync } from 'node:zlib';

import { compress, preferredCoding } from './compression';

describe('compression', () => {
  it('chooses what the browser accepts', () => {
    expect(preferredCoding('gzip, deflate, br, zstd')).toBe('br');
    expect(preferredCoding('gzip;q=0.8')).toBe('gzip');
    expect(preferredCoding('br;q=0, gzip')).toBe('gzip');
    expect(preferredCoding('*')).toBe('br');
    expect(preferredCoding('identity')).toBeNull();
    expect(preferredCoding(undefined)).toBeNull();
  });

  it('gives the same document back', async () => {
    const page = Buffer.from('<p>Chemise en laine</p>'.repeat(500));
    const quality = { br: 4, gzip: 6 };
    const [br, gz] = await Promise.all([compress(page, 'br', quality), compress(page, 'gzip', quality)]);
    expect(brotliDecompressSync(br).equals(page)).toBe(true);
    expect(gunzipSync(gz).equals(page)).toBe(true);
    expect(br.length).toBeLessThan(page.length / 10);
  });
});
