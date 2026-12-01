import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { resolvePetAtlas, scanPetPacks, petPreferences, burnPetRequests } from '../burn-pets.mjs';

const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAgAAAAJCAYAAAAPU20uAAAAFklEQVR4nGPkZ2D4z4AHMOGTZBg5CgBA3AEgwt+/GgAAAABJRU5ErkJggg==', 'base64');

test('pack scan is deterministic, honors root precedence and confines manifests and atlases', (t) => {
  const temp = mkdtempSync(join(tmpdir(), 'deck-pets-'));
  t.after(() => rmSync(temp, { recursive: true, force: true }));
  const agy = join(temp, 'agy');
  const codex = join(temp, 'codex');
  const writePack = (root, name, id, spritesheetPath = 'atlas.png') => {
    const pack = join(root, name);
    mkdirSync(pack, { recursive: true });
    writeFileSync(join(pack, 'pet.json'), JSON.stringify({ id, displayName: name, description: '', spritesheetPath }));
    writeFileSync(join(pack, 'atlas.png'), png);
    return pack;
  };
  const broken = writePack(agy, 'Broken', 'broken');
  writeFileSync(join(broken, 'atlas.png'), 'incomplete atlas');
  const primary = writePack(agy, 'Local Ember', 'ember');
  writePack(codex, 'Other Ember', 'ember');
  writePack(codex, 'Alpha Spark', 'alpha-spark');
  writePack(codex, 'Traversal', 'bad', '../Other Ember/atlas.png');
  const escaped = writePack(agy, 'Escape', 'escaped', 'link.png');
  symlinkSync(join(primary, 'atlas.png'), join(escaped, 'link.png'));
  const redirected = writePack(agy, 'Redirected', 'redirected');
  rmSync(join(redirected, 'pet.json'));
  symlinkSync(join(primary, 'pet.json'), join(redirected, 'pet.json'));
  const webp = writePack(agy, 'WebP', 'webp', 'atlas.webp');
  const webpImage = Buffer.from('UklGRjwAAABXRUJQVlA4IDAAAADQAQCdASoIAAkAAgA0JaACdLoB+AADsAD+8Oj3/yC5YXXI1/8gP+QH/ID/+PIAAAA=', 'base64');
  writeFileSync(join(webp, 'atlas.webp'), webpImage);
  const links = join(temp, 'links');
  mkdirSync(links);
  symlinkSync(primary, join(links, 'Symlinked pack'));
  assert.equal(resolvePetAtlas('ember', [links]), null);
  const roots = [agy, codex];
  assert.deepEqual(resolvePetAtlas('ember', roots), { path: realpathSync(join(primary, 'atlas.png')), contentType: 'image/png' });
  assert.equal(resolvePetAtlas('webp', roots)?.contentType, 'image/webp');
  for (const id of ['builtin:ember', '..', '../ember', 'a/b', 'a\\b', 'a\0b', 'bad', 'escaped', 'redirected', 'missing']) {
    assert.equal(resolvePetAtlas(id, roots), null, id);
  }
  const packs = scanPetPacks([agy, codex]);
  assert.deepEqual(packs.map(({ id, displayName }) => [id, displayName]),
    [['alpha-spark', 'Alpha Spark'], ['ember', 'Local Ember'], ['webp', 'WebP']]);
  assert.equal(petPreferences({}, packs).active_id, 'alpha-spark');
  assert.equal(petPreferences({}, []).active_id, 'builtin:ember');
  assert.equal(petPreferences({ burn_pet_id: 'builtin:ember' }, packs).active_id, 'builtin:ember');
});

test('preferences validate every field before yielding daemon requests', () => {
  assert.deepEqual(burnPetRequests({ pet_id: ' ember ', size: 'lg', sfw: true, enabled: false }), [
    { op: 'set_burn_pet', pet_id: 'ember', size: 'lg' },
    { op: 'set_toggle', key: 'burn_pet_sfw', value: true },
    { op: 'set_toggle', key: 'burn_pet_enabled', value: false },
  ]);
  for (const body of [{ pet_id: '../pack' }, { pet_id: 'a/b' }, { pet_id: 'a\\b' },
    { size: 'huge', enabled: true }, { enabled: 'false' }, { sfw: 1 }]) {
    assert.throws(() => burnPetRequests(body));
  }
});
