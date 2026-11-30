import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, realpath, rm, symlink } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { revealShareFile, saveShareFile } from '../share-files.mjs';

test('share files stay in the export directory and never overwrite an existing card', async (t) => {
  const home = await realpath(await mkdtemp(join(tmpdir(), 'agy-share-test-')));
  const homeKey = process.platform === 'win32' ? 'USERPROFILE' : 'HOME';
  const previousHome = process.env[homeKey];
  process.env[homeKey] = home;
  t.after(async () => {
    if (previousHome === undefined) delete process.env[homeKey];
    else process.env[homeKey] = previousHome;
    await rm(home, { recursive: true, force: true });
  });
  const body = { format: 'svg', lang: 'zh-CN', days: 7 };
  const render = async () => ({ ok: true, svg: '<svg></svg>' });
  const [first, second] = await Promise.all([
    saveShareFile(body, render), saveShareFile(body, render),
  ]);
  assert.equal(first.dir, join(home, 'Downloads', 'AGY-Hyper'));
  assert.notEqual(first.path, second.path);
  assert.equal(await readFile(first.path, 'utf8'), '<svg></svg>');
  await assert.rejects(revealShareFile({ path: join(home, first.filename) }), /Invalid share card path/);
  await assert.rejects(revealShareFile({ path: '../' + first.filename }), /Invalid share card path/);
  await assert.rejects(saveShareFile({ format: 'png', pngBase64: 'aGVsbG8=' }, render), /Invalid share card PNG/);

  const outside = join(home, 'outside');
  await mkdir(outside);
  if (process.platform !== 'win32') {
    const linkedFile = first.filename.replace(/\.svg$/, '.png');
    await symlink(first.path, join(first.dir, linkedFile));
    await assert.rejects(revealShareFile({ path: linkedFile }), /Invalid share card path/);
    await rm(first.dir, { recursive: true });
    await symlink(outside, first.dir);
    await assert.rejects(saveShareFile(body, render), /Invalid share card directory/);
  }
});
