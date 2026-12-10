import { readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { brotliCompressSync, constants, gzipSync } from 'node:zlib';

const MIN_BYTES = 1000;

/** Writes `.br` (quality 11) and `.gz` (level 9) beside each file under `dir` larger than 1 kB, except woff2 files, which are compressed already. */
export function compressDir(dir: string): void {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      compressDir(path);
    } else if (
      entry.isFile() &&
      !/\.(woff2|br|gz)$/.test(entry.name) &&
      statSync(path).size > MIN_BYTES
    ) {
      const bytes = readFileSync(path);
      writeFileSync(
        `${path}.br`,
        brotliCompressSync(bytes, { params: { [constants.BROTLI_PARAM_QUALITY]: 11 } }),
      );
      writeFileSync(`${path}.gz`, gzipSync(bytes, { level: 9 }));
    }
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  compressDir(process.argv[2] ?? 'dist');
}
