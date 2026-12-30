// Local fixtures for test-remote-installer.sh. Never publish assets.
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { execFileSync } from 'node:child_process';
import { gzipSync } from 'node:zlib';
import assert from 'node:assert/strict';

const targets = [
  'aarch64-apple-darwin',
  'x86_64-unknown-linux-gnu',
  'aarch64-unknown-linux-gnu',
];
const [mode, ...args] = process.argv.slice(2);
const write = (file, doc, compact = false) =>
  fs.writeFileSync(file, JSON.stringify(doc, null, compact ? 0 : 2) + '\n');
function asset(dir, name, url, signed = false) {
  const data = fs.readFileSync(path.join(dir, name));
  return {
    asset: name,
    url,
    sha256: createHash('sha256').update(data).digest('hex'),
    size: data.length,
    signed,
    notarized: signed,
  };
}
function verify(file, fields) {
  const doc = JSON.parse(fs.readFileSync(file));
  for (const [key, value] of Object.entries(fields)) assert.equal(doc[key], value, key);
}
switch (mode) {
  case 'serve': {
    const [directory, portFile] = args;
    const root = path.resolve(directory);
    const server = createServer((request, response) => {
      const name = path.resolve(root, '.' + new URL(request.url, 'http://localhost').pathname);
      if (name === root) return response.end('ready');
      if (!name.startsWith(root + path.sep) || !fs.statSync(name, { throwIfNoEntry: false })?.isFile()) {
        response.writeHead(404);
        return response.end();
      }
      response.setHeader('Content-Length', fs.statSync(name).size);
      fs.createReadStream(name).pipe(response);
    });
    server.listen(0, '127.0.0.1', () => fs.writeFileSync(portFile, String(server.address().port)));
    break;
  }
  case 'manifest': {
    const [version, base, dir, out, compact, sha, url, channel, tag] = args;
    const release_url = 'https://github.com/thinksmart-systems/alan/releases/tag/' + tag;
    const doc = {
      schema_version: 1,
      product: 'alan',
      channel,
      version,
      tag,
      published_at: '2026-11-20T00:00:00Z',
      release_url,
      notes_url: release_url,
      installer_url: 'https://alanworks.app/install.sh',
      targets: {},
    };
    if (channel === 'beta') doc.commit = '6c1dfd7';
    const published = version === '0.1.0' ? [...targets, 'x86_64-apple-darwin'] : targets;
    for (const t of published) {
      const name = 'alan-' + version + '-' + t + '.tar.gz';
      const entry = asset(
        dir,
        name,
        url || base + '/releases/download/' + tag + '/' + name,
        t.endsWith('apple-darwin'),
      );
      if (sha) entry.sha256 = sha;
      doc.targets[t] = entry;
    }
    write(out, doc, compact === '1');
    break;
  }
  case 'traversal': {
    const dir = fs.mkdtempSync(path.join(path.dirname(args[0]), 'archive-'));
    fs.writeFileSync(dir + '/bad-entry', 'pwned\n', { mode: 0o755 });
    fs.writeFileSync(dir + '/alan', '#!/bin/sh\necho hi\n', { mode: 0o755 });
    const bytes = execFileSync('tar', ['--format=ustar', '-cf', '-', 'bad-entry', './alan'], {
      cwd: dir,
      env: { ...process.env, COPYFILE_DISABLE: '1' },
    });
    assert.equal(bytes.subarray(0, 9).toString(), 'bad-entry');
    bytes.write('../escape');
    bytes.fill(32, 148, 156);
    bytes.write(
      bytes
        .subarray(0, 512)
        .reduce((a, b) => a + b, 0)
        .toString(8)
        .padStart(6, '0') + '\0 ',
      148,
    );
    fs.writeFileSync(args[0], gzipSync(bytes));
    fs.rmSync(dir, { recursive: true });
    break;
  }
  case 'zip': {
    const [version, out, extra] = args;
    const dir = fs.mkdtempSync(path.join(path.dirname(out), 'zip-'));
    const names = [];
    function add(name, body, mode) {
      const file = path.join(dir, name);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, body, { mode });
      names.push(name);
    }
    add('Alan.app/Contents/MacOS/Alan', '#!/bin/sh\necho gui\n', 0o755);
    add('Alan.app/Contents/Resources/bin/alan', '#!/bin/sh\necho cli\n', 0o755);
    add(
      'Alan.app/Contents/Info.plist',
      '<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0"><dict>\n<key>CFBundleIdentifier</key><string>systems.thinksmart.alan</string>\n<key>CFBundleShortVersionString</key><string>' +
        version +
        '</string>\n</dict></plist>\n',
      0o644,
    );
    if (extra) add('x'.repeat(extra.length), 'bad', 0o644);
    execFileSync('zip', ['-q', out, ...names], { cwd: dir });
    if (extra) {
      const bytes = fs.readFileSync(out);
      const marker = 'x'.repeat(extra.length);
      for (let i = bytes.indexOf(marker); i >= 0; i = bytes.indexOf(marker, i + extra.length))
        bytes.write(extra, i);
      fs.writeFileSync(out, bytes);
    }
    fs.rmSync(dir, { recursive: true });
    break;
  }
  case 'apps': {
    const [base, cli, app, root] = args;
    for (const kind of ['with-app', 'with-app-min', 'app-bad-sha', 'app-bad-zip', 'app-bad-macosx']) {
      const doc = {
        schema_version: 1,
        product: 'alan',
        channel: 'stable',
        version: '0.2.0',
        tag: 'v0.2.0',
        targets: {},
        apps: {},
      };
      for (const t of targets) {
        const name = 'alan-0.2.0-' + t + '.tar.gz';
        doc.targets[t] = asset(cli, name, base + '/releases/download/v0.2.0/' + name);
        const file = 'Alan-0.2.0-' + t + '.zip';
        const entry = asset(app, file, base + '/app-assets/' + file);
        if (kind === 'app-bad-sha') entry.sha256 = '0'.repeat(64);
        if (kind === 'app-bad-zip' || kind === 'app-bad-macosx') {
          const bad = 'Alan-0.2.0-' + kind.slice(4).replace('-', '') + '.zip';
          entry.url = base + '/app-assets/' + bad;
          entry.sha256 = asset(app, bad, entry.url).sha256;
        }
        doc.apps[t] = entry;
      }
      write(root + '/latest-' + kind + '.json', doc, kind.endsWith('-min'));
    }
    break;
  }
  case 'receipt':
    verify(args[0], {
      schema_version: 1,
      version: args[1],
      channel: 'beta',
      tag: 'beta',
      commit: '6c1dfd7',
      binary_sha256: args[2],
      cli_path: args[3],
    });
    break;
  case 'app-receipt':
    for (const file of args.slice(0, 2))
      verify(file, {
        version: '0.2.0',
        channel: 'stable',
        app_bundle_path: args[2],
        binary_sha256: args[3],
      });
    break;
  default:
    throw Error('unknown fixture ' + mode);
}
