// The npm installer's download step, run the way npm runs it: in its own Node process,
// which has to END once the file is there. A socket left open keeps that process (and the
// whole `npm install`) idle until the server hangs up — 27 s on every upgrade (#976).
const { EventEmitter } = require('node:events');
const { describe, test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const https = require('node:https');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { download } = require('../scripts/download.js');

const MODULE = path.join(__dirname, '..', 'scripts', 'download.js');
const PAYLOAD = Buffer.alloc(300_000, 'aware');
// Generous for a busy runner: the servers here never hang up, so a process that hangs, hangs for good.
const LIMIT_MS = 20_000;

const RUNNER = `
  const { download } = require(process.argv[1]);
  const [, , url, dest, idleTimeoutMs] = process.argv;
  download(url, dest, { idleTimeoutMs: Number(idleTimeoutMs) })
    // Exits at once on a failure, as postinstall.js does: nothing may be left to clean up by then.
    .then(() => console.log('DONE'), (err) => { require('fs').writeSync(1, 'FAILED ' + err.message); process.exit(1); });
`;

/** Runs download() in a child; `ended` is false when it had to be killed. */
function run(url, dest, idleTimeoutMs = 60_000) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, ['-e', RUNNER, MODULE, url, dest, String(idleTimeoutMs)]);
    let out = '';
    child.stdout.on('data', (d) => { out += d; });
    child.stderr.on('data', (d) => { out += d; });
    let ended = true;
    const timer = setTimeout(() => { ended = false; child.kill('SIGKILL'); }, LIMIT_MS);
    child.on('close', (code) => { clearTimeout(timer); resolve({ ended, code, out }); });
  });
}

async function withServer(t, handler) {
  const server = http.createServer(handler);
  server.keepAliveTimeout = 0; // never hang up first: the installer must not depend on it
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'aware-download-'));
  t.after(() => {
    server.closeAllConnections();
    server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });
  return { base: `http://127.0.0.1:${server.address().port}`, dest: path.join(dir, 'payload.bin') };
}

/** Fails unless download() itself closes the connection of an answer it refuses, in a process that goes on. */
async function assertRefusedAndClosed(t, answer, message) {
  let closed;
  const { base, dest } = await withServer(t, (req, res) => {
    closed = new Promise((resolve) => req.socket.once('close', () => resolve(true)));
    answer(req, res);
  });
  await assert.rejects(download(`${base}/start`, dest), message);
  const limit = new Promise((resolve) => setTimeout(resolve, LIMIT_MS, false).unref());
  assert.ok(await Promise.race([closed, limit]), 'the connection was left open');
}

const sendPayload = (res) => {
  res.writeHead(200, { 'Content-Length': PAYLOAD.length });
  res.end(PAYLOAD);
};

// Side by side: each case has its own server and its own process.
describe('download', { concurrency: true }, () => {
  test('the installer ends after a redirect whose connection stays open', async (t) => {
    const { base, dest } = await withServer(t, (req, res) => {
      if (req.url === '/file') return sendPayload(res);
      res.writeHead(302, { Location: `${base}/file`, 'Content-Length': 9 });
      res.end('see other');
    });
    const r = await run(`${base}/start`, dest);
    assert.match(r.out, /DONE/);
    assert.deepEqual(fs.readFileSync(dest), PAYLOAD);
    assert.ok(r.ended, 'the process did not end by itself');
    assert.equal(r.code, 0);
  });

  test('the installer ends after a redirect whose body never finishes', async (t) => {
    const { base, dest } = await withServer(t, (req, res) => {
      if (req.url === '/file') return sendPayload(res);
      res.writeHead(302, { Location: `${base}/file` });
      res.write('more to come');
    });
    const r = await run(`${base}/start`, dest);
    assert.match(r.out, /DONE/);
    assert.ok(r.ended, 'the process did not end by itself');
    assert.equal(r.code, 0);
    assert.deepEqual(fs.readFileSync(dest), PAYLOAD);
  });

  test('a refused download names the status and ends', async (t) => {
    const answer = (req, res) => {
      res.writeHead(404);
      res.write('not here');
    };
    await assertRefusedAndClosed(t, answer, /HTTP 404/);
    const { base, dest } = await withServer(t, answer);
    const r = await run(`${base}/start`, dest);
    assert.match(r.out, /FAILED HTTP 404/);
    assert.ok(r.ended, 'the process did not end by itself');
  });

  for (const [name, handler] of [
    ['never answers', () => {}],
    ['stops in the middle of the file', (req, res) => {
      res.writeHead(200, { 'Content-Length': PAYLOAD.length });
      res.write(PAYLOAD.subarray(0, 1000));
    }],
  ]) {
    test(`a server that ${name} fails with a clear message`, async (t) => {
      const { base, dest } = await withServer(t, handler);
      const r = await run(`${base}/start`, dest, 500);
      assert.ok(r.ended, 'the process did not end by itself');
      assert.equal(r.code, 1);
      assert.match(r.out, /FAILED no data from 127\.0\.0\.1:\d+ for 0\.5 s/);
      assert.ok(!fs.existsSync(dest), 'part of the file was left behind');
    });
  }

  test('a slow download that keeps sending is not cut off', async (t) => {
    const { base, dest } = await withServer(t, (req, res) => {
      res.writeHead(200, { 'Content-Length': PAYLOAD.length });
      let sent = 0;
      const timer = setInterval(() => {
        const part = PAYLOAD.subarray(sent, sent + PAYLOAD.length / 10);
        sent += part.length;
        if (sent < PAYLOAD.length) return res.write(part);
        clearInterval(timer);
        res.end(part);
      }, 300);
    });
    const r = await run(`${base}/start`, dest, 2_000); // 3 s in all, never 2 s without data
    assert.match(r.out, /DONE/);
    assert.deepEqual(fs.readFileSync(dest), PAYLOAD);
    assert.ok(r.ended, 'the process did not end by itself');
    assert.equal(r.code, 0);
  });

  test('an answer that switches protocol is a failure, not a silent success', async (t) => {
    const answer = (req) => {
      req.socket.write('HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: other\r\n\r\n');
    };
    await assertRefusedAndClosed(t, answer, /HTTP 101/);
    const { base, dest } = await withServer(t, answer);
    const r = await run(`${base}/start`, dest);
    assert.match(r.out, /FAILED HTTP 101/);
    assert.ok(r.ended, 'the process did not end by itself');
    assert.equal(r.code, 1);
  });

  test('a connection cut in the middle of the file is a failure, not a short file', async (t) => {
    const { base, dest } = await withServer(t, (req, res) => {
      res.writeHead(200, { 'Content-Length': PAYLOAD.length });
      res.write(PAYLOAD.subarray(0, 1000), () => res.destroy());
    });
    const r = await run(`${base}/start`, dest);
    assert.ok(r.ended, 'the process did not end by itself');
    assert.equal(r.code, 1);
    assert.match(r.out, /FAILED /);
    assert.ok(!fs.existsSync(dest), 'part of the file was left behind');
  });

  test('a file longer than the server announced is a failure, not a short file', async (t) => {
    const { base, dest } = await withServer(t, (req) => {
      // One write, so the bytes past the announced end arrive together with it.
      req.socket.write(Buffer.concat([Buffer.from('HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n'), PAYLOAD.subarray(0, 2000)]));
    });
    const r = await run(`${base}/start`, dest);
    assert.ok(r.ended, 'the process did not end by itself');
    assert.equal(r.code, 1);
    assert.match(r.out, /FAILED /);
    assert.ok(!fs.existsSync(dest), 'part of the file was left behind');
  });

  test('progress is printed in bytes of the total, up to the whole file', async (t) => {
    const { base, dest } = await withServer(t, (req, res) => sendPayload(res));
    const r = await run(`${base}/start`, dest);
    assert.match(r.out, /DONE/);
    const lines = [...r.out.matchAll(/^\[aware-npm\] downloaded (\d+) of (\d+) bytes$/gm)];
    assert.ok(lines.length >= 2 && lines.length <= 10, `got ${lines.length} progress lines`);
    assert.ok(lines.every((m) => Number(m[2]) === PAYLOAD.length));
    assert.ok(Number(lines[0][1]) < PAYLOAD.length, 'nothing was printed before the end');
    assert.equal(Number(lines.at(-1)[1]), PAYLOAD.length);
    assert.ok(r.ended, 'the process did not end by itself');
    assert.equal(r.code, 0);
  });

  test('a redirect from https to http is refused', async (t) => {
    const { redirectTarget } = require(MODULE);
    t.mock.method(https, 'get', (url, options, onResponse) => {
      setImmediate(onResponse, { statusCode: 302, headers: { location: 'http://example.com/f' }, destroy() {} });
      return new EventEmitter();
    });
    await assert.rejects(download('https://example.com/s', path.join(os.tmpdir(), 'never-written')), /not https/);
    assert.throws(() => redirectTarget('http://example.com/f', 'https://example.com/s'), /not https/);
    assert.equal(redirectTarget('/f', 'https://example.com/s'), 'https://example.com/f');
  });
});
