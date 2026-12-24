import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { text as readText } from 'node:stream/consumers';
import { test } from 'node:test';
import { post } from './api.js';
import { fitsTextLimit, httpLink, previewKind } from './content.js';

test('the clipboard limit counts UTF-8 bytes without trimming the message', () => {
  assert.equal(fitsTextLimit(''), false);
  assert.equal(fitsTextLimit(' \n'), true);
  assert.equal(fitsTextLimit('a'.repeat(65_536)), true);
  assert.equal(fitsTextLimit('a'.repeat(65_537)), false);
  const multibyte = '🙂'.repeat(16_384);
  assert.equal(fitsTextLimit(multibyte), true);
  assert.equal(fitsTextLimit(multibyte + 'a'), false);
});

test('only a standalone absolute HTTP(S) URL gets an Open action', () => {
  assert.equal(httpLink(' HTTPS://Example.com/a?q=x%20y\n'), 'https://example.com/a?q=x%20y');
  assert.equal(httpLink('http://example.com:8080'), 'http://example.com:8080/');
  for (const text of [
    'https://trusted.example@other.example/',
    'javascript:alert(1)',
    'data:text/html,<h1>x</h1>',
    'file:///notes',
    '//example.com',
    'https:example.com',
    'See https://example.com',
    'https://example.com\nhttps://other.example',
    'https://',
  ]) {
    assert.equal(httpLink(text), null, text);
  }
});

test('preview candidates are browser image and video types, not active content', () => {
  assert.equal(previewKind('holiday.JPEG'), 'img');
  assert.equal(previewKind('clip.MP4'), 'video');
  for (const name of ['.png', 'icon.svg', 'image.png.html', 'archive.tar.gz', 'clip']) {
    assert.equal(previewKind(name), null, name);
  }
});

test('addressed clipboard text and native picks send the target without falling back to public', async t => {
  const wire = [];
  const target = 'a'.repeat(32);
  const gone = 'b'.repeat(32);
  const text = '  Ελληνικά 🙂\n';
  const server = createServer(async (req, res) => {
    const { 'x-transfer': transfer, 'x-target': recipient } = req.headers;
    wire.push({ path: req.url, method: req.method, transfer, recipient, body: await readText(req) });
    res.writeHead(recipient === gone ? 404 : 204).end();
  }).listen(0, '127.0.0.1');
  t.after(() => new Promise(resolve => server.close(resolve)));
  await once(server, 'listening');
  const origin = `http://127.0.0.1:${server.address().port}`;
  await post(origin + '/text', target, text);
  await post(origin + '/text', '', text);
  await post(origin + '/choose', target);
  await assert.rejects(post(origin + '/text', gone, text));
  assert.deepEqual(wire, [
    { path: '/text', method: 'POST', transfer: '1', recipient: target, body: text },
    { path: '/text', method: 'POST', transfer: '1', recipient: undefined, body: text },
    { path: '/choose', method: 'POST', transfer: '1', recipient: target, body: '' },
    { path: '/text', method: 'POST', transfer: '1', recipient: gone, body: text },
  ]);
});
