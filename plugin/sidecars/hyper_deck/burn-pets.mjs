import { closeSync, openSync, readdirSync, readFileSync, readSync, realpathSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, extname, isAbsolute, join, relative, sep } from 'node:path';

const BUILTIN = 'builtin:ember';
const PREFERRED = 'bobbycat-burn';
const validId = (id) => id !== '.' && !id.includes('..') && !/[\/\\\0]/.test(id);
const inside = (parent, child) => {
  const path = relative(parent, child);
  return path && !isAbsolute(path) && path !== '..' && !path.startsWith('..' + sep);
};

// Inspect the atlas dimensions without decoding images in the Deck process.
function atlasDimensions(path, extension) {
  const header = Buffer.alloc(30);
  const fd = openSync(path, 'r');
  let bytes;
  try { bytes = readSync(fd, header, 0, header.length, 0); }
  finally { closeSync(fd); }
  if (extension === '.png' && bytes >= 24 && header.readBigUInt64BE(0) === 0x89504e470d0a1a0an
      && header.toString('ascii', 12, 16) === 'IHDR') {
    return [header.readUInt32BE(16), header.readUInt32BE(20)];
  }
  if (extension !== '.webp' || bytes < 25 || header.toString('ascii', 0, 4) !== 'RIFF'
      || header.toString('ascii', 8, 12) !== 'WEBP') return [];
  switch (header.toString('ascii', 12, 16)) {
    case 'VP8X':
      return bytes >= 30 ? [1 + header.readUIntLE(24, 3), 1 + header.readUIntLE(27, 3)] : [];
    case 'VP8L': {
      if (header[20] !== 0x2f) return [];
      const dimensions = header.readUInt32LE(21);
      return [1 + (dimensions & 0x3fff), 1 + ((dimensions >>> 14) & 0x3fff)];
    }
    case 'VP8 ':
      return bytes >= 30 && header.readUIntBE(23, 3) === 0x9d012a
        ? [header.readUInt16LE(26) & 0x3fff, header.readUInt16LE(28) & 0x3fff] : [];
    default:
      return [];
  }
}

const defaultRoots = [
  join(homedir(), '.gemini/antigravity/agy-hyper/pets'),
  join(homedir(), '.codex/pets'),
];

function scanAtlases(roots, requestedID) {
  const packs = new Map();
  for (const root of roots) {
    let entries;
    let base;
    try {
      base = realpathSync(root);
      entries = readdirSync(base, { withFileTypes: true });
    } catch { continue; }
    for (const entry of entries.sort((a, b) => Buffer.compare(Buffer.from(a.name), Buffer.from(b.name)))) {
      if (!entry.isDirectory()) continue;
      try {
        const pack = realpathSync(join(base, entry.name));
        const manifest = realpathSync(join(pack, 'pet.json'));
        if (dirname(pack) !== base || !inside(pack, manifest) || !statSync(manifest).isFile()) continue;
        const { id, displayName, description, spritesheetPath } = JSON.parse(readFileSync(manifest, 'utf8'));
        if (typeof id !== 'string' || !id || id.trim() !== id || !validId(id) || id === BUILTIN || (requestedID && id !== requestedID) || packs.has(id)) continue;
        if (typeof displayName !== 'string' || !displayName.trim() || typeof description !== 'string') continue;
        if (typeof spritesheetPath !== 'string' || !spritesheetPath || isAbsolute(spritesheetPath)
          || /[\\\0]/.test(spritesheetPath) || spritesheetPath.split('/').includes('..')
          || !['.png', '.webp'].includes(extname(spritesheetPath).toLowerCase())) continue;
        const atlas = realpathSync(join(pack, spritesheetPath));
        if (!inside(pack, atlas) || !statSync(atlas).isFile()) continue;
        const extension = extname(spritesheetPath).toLowerCase();
        const [width, height] = atlasDimensions(atlas, extension);
        if (!width || !height || width % 8 !== 0 || height % 9 !== 0) continue;
        const metadata = { id, displayName, description };
        const contentType = extension === '.png' ? 'image/png' : 'image/webp';
        if (requestedID) return { path: atlas, contentType };
        packs.set(id, metadata);
      } catch { /* A pack may be incomplete while it is being installed. */ }
    }
  }
  return requestedID ? null : [...packs.values()].sort((a, b) => Buffer.compare(Buffer.from(a.id), Buffer.from(b.id)));
}

export function scanPetPacks(roots = defaultRoots) {
  return scanAtlases(roots);
}

export function resolvePetAtlas(id, roots = defaultRoots) {
  if (typeof id !== 'string' || !id || id.trim() !== id || id === BUILTIN || !validId(id)) return null;
  return scanAtlases(roots, id);
}

export function petPreferences(config, packs) {
  const selected_id = typeof config.burn_pet_id === 'string' ? config.burn_pet_id : '';
  const auto = packs.find(({ id }) => id === PREFERRED) ?? packs[0];
  const active_id = (selected_id ? packs.find(({ id }) => id === selected_id) : auto)?.id ?? BUILTIN;
  const size = ['sm', 'md', 'lg'].includes(config.burn_pet_size) ? config.burn_pet_size : 'md';
  return { ok: true, packs, selected_id, active_id, enabled: config.burn_pet_enabled === true,
    size, sfw: config.burn_pet_sfw === true };
}

export function burnPetRequests(body) {
  if (!body || typeof body !== 'object' || Array.isArray(body)) throw new Error('Invalid pet preferences');
  const { enabled, pet_id, size, sfw } = body;
  if (pet_id !== undefined && (typeof pet_id !== 'string' || !validId(pet_id.trim()))) throw new Error('Invalid pet_id');
  if (size !== undefined && !['sm', 'md', 'lg'].includes(size)) throw new Error('Invalid burn pet size');
  if (enabled !== undefined && typeof enabled !== 'boolean') throw new Error('Invalid enabled flag');
  if (sfw !== undefined && typeof sfw !== 'boolean') throw new Error('Invalid sfw flag');
  const requests = [];
  if (pet_id !== undefined || size !== undefined) requests.push({ op: 'set_burn_pet', pet_id: pet_id?.trim(), size });
  if (sfw !== undefined) requests.push({ op: 'set_toggle', key: 'burn_pet_sfw', value: sfw });
  if (enabled !== undefined) requests.push({ op: 'set_toggle', key: 'burn_pet_enabled', value: enabled });
  return requests;
}
