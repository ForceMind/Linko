import { readFile, stat } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
import { validInstallerRelease } from './dist/download-platform.js';

const root = fileURLToPath(new URL('./dist/', import.meta.url));
const manifest = JSON.parse(await readFile(join(root, 'asset-manifest.json'), 'utf8'));
assert.equal(manifest.createdBy, 'linko-static-site-builder-v1');
const files = Object.keys(manifest.files);
assert(files.length > 3 && files.length < 100);
const secret = /-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----|CLOUDFLARE_API_TOKEN\s*[=:]|(?:\/Users\/|\/private\/var\/|node_modules\/|target\/local-validation\/)/;
for (const name of files) {
  assert(!name.startsWith('.') && !name.includes('..') && !name.includes('\\'));
  const data = await readFile(join(root, name));
  assert.equal(createHash('sha256').update(data).digest('hex'), manifest.files[name].sha256, name);
  assert(data.length <= 25 * 1024 * 1024);
  if (/\.(html|css|js|json|svg|xml|txt)$/.test(name) || name.startsWith('_')) assert(!secret.test(data.toString('utf8')), `Private build input found: ${name}`);
  if (!name.endsWith('.html')) continue;
  const html = data.toString('utf8');
  assert(/<html[^>]+lang="zh-CN"/.test(html), `Chinese page language missing: ${name}`);
  assert(!/__SITE_ORIGIN__/.test(html), 'Unresolved deployment token');
  const ids = new Set([...html.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
  for (const match of html.matchAll(/\b(?:href|src)="([^"]+)"/g)) {
    const target = match[1];
    if (target.startsWith('#')) { assert(ids.has(target.slice(1)), `${name}: missing anchor ${target}`); continue; }
    if (/^https:\/\//.test(target)) continue;
    assert(!/^[a-z]+:/i.test(target) && !target.startsWith('//'), `Unexpected URL: ${target}`);
    const clean = target.split(/[?#]/)[0];
    let path = clean.startsWith('/') ? resolve(root, '.' + clean) : resolve(root, name, '..', clean);
    if (clean.endsWith('/')) path = join(path, 'index.html');
    assert(path.startsWith(root));
    assert((await stat(path)).isFile(), `Missing local asset: ${target}`);
  }
  for (const match of html.matchAll(/<a\b[^>]*target="_blank"[^>]*>/g)) assert(/rel="[^"]*noopener/.test(match[0]), 'Unsafe external target');
}
const homepage = await readFile(join(root, 'index.html'), 'utf8');
assert.equal([...homepage.matchAll(/<h1\b/g)].length, 1);
const release = JSON.parse(await readFile(join(root, 'release.json'), 'utf8'));
assert(validInstallerRelease(release), 'Installer metadata must bind platform, format and version');
assert(homepage.includes(release.version) && /开发|预览/.test(homepage));
assert.equal(manifest.appVersion, release.version);
assert(/GitHub/.test(homepage));
console.log(`PASS: ${files.length} public hashes, asset size, Chinese pages, local links/anchors, external targets and private-data checks`);

for (const download of release.downloads) {
  const card = homepage.match(new RegExp(`<article[^>]+data-platform="${download.platform}"[^>]*>[\\s\\S]*?</article>`))?.[0];
  assert(card?.includes(`href="https://gh-proxy.org/${download.url}"`), 'Proxy must prefix the exact public release URL');
  assert(card.includes(`data-download-link aria-label=`) && card.includes(`href="${download.url}"`), 'Keep the matching GitHub installer in each card');
}
for (const wrongUrl of [
  release.downloads[1].url,
  release.downloads[0].url.replace(release.version, '2000.1.1-0000'),
  release.downloads[0].url.replace(/\.[^.]+$/, '.zip'),
  'https://github.com/ForceMind/Linko/actions/runs/1/artifacts/2',
]) {
  const wrong = structuredClone(release);
  wrong.downloads[0].url = wrongUrl;
  assert(!validInstallerRelease(wrong), 'Mismatched downloads must use static fallbacks');
}
assert(!files.includes('_worker.js') && !files.includes('_routes.json'), 'Site must not deploy download Functions');
assert(!homepage.includes('href="/download/'), 'Retired self-hosted download route');
console.log('PASS: exact third-party proxy prefixes, original links retained, no self-hosted download Function');
