import { execFile } from 'node:child_process';
import { lstat, mkdir, open, realpath, unlink } from 'node:fs/promises';
import { constants } from 'node:fs';
import { homedir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { promisify } from 'node:util';

export const MAX_PNG_BYTES = 4 * 1024 * 1024;
const exec = promisify(execFile);
const filenamePattern = /^agy-hyper-card-[0-9]{8}-[0-9]{1,2}d-(?:zh|en|ja)(?:-[1-9][0-9]{0,3})?\.(?:png|svg)$/;

async function exportDir(create) {
  const home = await realpath(homedir());
  const downloads = join(home, 'Downloads');
  const dir = join(downloads, 'AGY-Hyper');
  if (create) await mkdir(downloads, { recursive: true });
  if (await realpath(downloads) !== downloads) throw new Error('Invalid Downloads directory');
  if (create) await mkdir(dir, { recursive: true, mode: 0o700 });
  if (await realpath(dir) !== dir) throw new Error('Invalid share card directory');
  return dir;
}

export function shareLanguage(lang) {
  if (lang === 'zh' || lang === 'zh-CN') return 'zh-CN';
  return lang === 'ja' ? 'ja' : 'en';
}

function decodePng(value) {
  if (typeof value !== 'string' || value.length > Math.ceil(MAX_PNG_BYTES / 3) * 4) {
    throw new Error('Invalid share card PNG');
  }
  const bytes = Buffer.from(value, 'base64');
  if (bytes.toString('base64') !== value || bytes.length < 45 || bytes.length > MAX_PNG_BYTES ||
      !bytes.subarray(0, 8).equals(Buffer.from('89504e470d0a1a0a', 'hex')) ||
      bytes.readUInt32BE(8) !== 13 || bytes.toString('ascii', 12, 16) !== 'IHDR' ||
      bytes.readUInt32BE(16) !== 1920 || bytes.readUInt32BE(20) !== 1080 ||
      !bytes.subarray(-12).equals(Buffer.from('0000000049454e44ae426082', 'hex'))) {
    throw new Error('Invalid share card PNG');
  }
  return bytes;
}

export async function saveShareFile(body, renderCard) {
  const { format, theme, pngBase64 } = body;
  if (format !== 'svg' && format !== 'png') throw new Error('Invalid share card format');
  const lang = shareLanguage(body.lang);
  const days = Math.min(90, Math.max(1, Math.trunc(Number(body.days) || 14)));
  const tz = Math.min(840, Math.max(-840, Math.trunc(Number(body.tzOffsetMins) || 0)));
  const date = new Date(Date.now() + tz * 60000).toISOString().slice(0, 10).replaceAll('-', '');
  let bytes;
  if (format === 'png' && pngBase64 !== undefined) {
    bytes = decodePng(pngBase64);
  } else {
    const card = await renderCard(days, theme, tz, format === 'png', lang);
    if (!card?.ok) throw new Error(card?.error || 'Share card unavailable');
    bytes = format === 'png' ? decodePng(card.png_base64) : card.svg;
  }
  const dir = await exportDir(true);
  const stem = `agy-hyper-card-${date}-${days}d-${lang === 'zh-CN' ? 'zh' : lang}`;
  for (let suffix = 0; suffix <= 9999; suffix++) {
    const filename = `${stem}${suffix ? '-' + suffix : ''}.${format}`;
    const path = join(dir, filename);
    let handle;
    try {
      handle = await open(path, constants.O_WRONLY | constants.O_CREAT | constants.O_EXCL | (constants.O_NOFOLLOW ?? 0), 0o600);
    } catch (error) {
      if (error.code === 'EEXIST') continue;
      throw error;
    }
    const opened = await handle.stat();
    const ownsPath = async () => {
      if (await realpath(path) !== path) return false;
      const current = await lstat(path);
      return current.isFile() && current.dev === opened.dev && current.ino === opened.ino;
    };
    try {
      if (!await ownsPath()) throw new Error('Share card directory changed');
      await handle.writeFile(bytes);
    } catch (error) {
      if (await ownsPath().catch(() => false)) await unlink(path).catch(() => {});
      throw error;
    } finally {
      await handle.close();
    }
    return { ok: true, path, dir, filename };
  }
  throw new Error('No free share card filename');
}

export async function revealShareFile(body) {
  const candidate = typeof body.path === 'string' ? body.path : '';
  const filename = basename(candidate);
  if (!filenamePattern.test(filename)) throw new Error('Invalid share card filename');
  const dir = await exportDir(false);
  const path = join(dir, filename);
  if (candidate !== path && candidate !== filename) throw new Error('Invalid share card path');
  if (!(await lstat(path)).isFile() || await realpath(path) !== path || dirname(path) !== dir) {
    throw new Error('Invalid share card path');
  }
  if (process.platform === 'darwin') await exec('open', ['-R', path], { timeout: 5000 });
  else if (process.platform === 'win32') await exec('explorer.exe', [`/select,${path}`], { timeout: 5000 });
  else await exec('xdg-open', [dir], { timeout: 5000 });
  return { ok: true };
}
