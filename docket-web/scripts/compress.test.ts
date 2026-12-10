import { mkdtempSync, mkdirSync, writeFileSync, existsSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { brotliDecompressSync, gunzipSync } from 'node:zlib';
import { afterEach, beforeEach, expect, test } from 'vitest';
import { compressDir } from './compress';

let dir: string;
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'compress-'));
  mkdirSync(join(dir, 'assets'));
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

test('writes .br and .gz beside a file that decode to it', () => {
  const text = 'let a = 1;\n'.repeat(400);
  writeFileSync(join(dir, 'assets/app.js'), text);
  compressDir(dir);
  expect(brotliDecompressSync(readFileSync(join(dir, 'assets/app.js.br'))).toString()).toBe(text);
  expect(gunzipSync(readFileSync(join(dir, 'assets/app.js.gz'))).toString()).toBe(text);
});

test('skips woff2 files and files of 1 kB or less', () => {
  writeFileSync(join(dir, 'assets/font.woff2'), 'x'.repeat(5000));
  writeFileSync(join(dir, 'assets/small.js'), 'x'.repeat(1000));
  compressDir(dir);
  for (const f of ['font.woff2.br', 'font.woff2.gz', 'small.js.br', 'small.js.gz']) {
    expect(existsSync(join(dir, 'assets', f))).toBe(false);
  }
});
