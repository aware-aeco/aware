const fs = require('fs');
const http = require('http');
const https = require('https');
const { Transform, pipeline } = require('stream');

const MAX_REDIRECTS = 5;
const IDLE_TIMEOUT_MS = 60_000;

/** Where a redirect leads. Leaving https is refused: this file gets executed later. */
function redirectTarget(location, from) {
  const next = new URL(location, from);
  if (new URL(from).protocol === 'https:' && next.protocol !== 'https:') {
    throw new Error(`redirect to an address that is not https: ${next.href}`);
  }
  return next.href;
}

/** Passes the bytes on and prints how many have arrived, once per tenth of the file. */
function progress(total) {
  let received = 0;
  let printedTenths = 0;
  return new Transform({
    transform(chunk, _encoding, done) {
      received += chunk.length;
      const tenths = total > 0 ? Math.floor((received * 10) / total) : 0;
      if (tenths > printedTenths) {
        printedTenths = tenths;
        console.log(`[aware-npm] downloaded ${received} of ${total} bytes`);
      }
      done(null, chunk);
    },
  });
}

/**
 * Downloads srcUrl to dest, following redirects.
 *
 * Every answer that is not the file is destroyed, never just ignored: an unread answer
 * keeps its socket open, and Node cannot exit until the server hangs up. That was 27 s of
 * idle time in every install (#976).
 */
function download(srcUrl, dest, { idleTimeoutMs = IDLE_TIMEOUT_MS, depth = 0 } = {}) {
  return new Promise((resolve, reject) => {
    if (depth > MAX_REDIRECTS) return reject(new Error('too many redirects'));
    const { protocol, host } = new URL(srcUrl);
    const client = protocol === 'http:' ? http : https;
    // The timeout goes in the options, not req.setTimeout(), so it covers connecting too.
    const options = { headers: { 'User-Agent': 'aware-npm-installer' }, timeout: idleTimeoutMs };
    const req = client.get(srcUrl, options, (res) => {
      if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location) {
        res.destroy();
        try {
          const next = redirectTarget(res.headers.location, srcUrl);
          return resolve(download(next, dest, { idleTimeoutMs, depth: depth + 1 }));
        } catch (err) {
          return reject(err);
        }
      }
      if (res.statusCode !== 200) {
        res.destroy();
        return reject(new Error(`HTTP ${res.statusCode}: ${srcUrl}`));
      }
      const total = Number(res.headers['content-length']) || 0;
      // pipeline, not pipe: a connection cut half-way must fail, not leave a short file.
      pipeline(res, progress(total), fs.createWriteStream(dest), (err) => (err ? reject(err) : resolve()));
    });
    req.on('timeout', () => {
      const err = new Error(`no data from ${host} for ${idleTimeoutMs / 1000} s`);
      reject(err); // first, so the message is this one and not the "aborted" that follows
      req.destroy(err);
    });
    req.on('error', reject);
  });
}

module.exports = { download, redirectTarget };
