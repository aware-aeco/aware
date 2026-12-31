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
 * idle time in every install (#976). A download that fails leaves no part of the file behind.
 */
function download(srcUrl, dest, { idleTimeoutMs = IDLE_TIMEOUT_MS, depth = 0 } = {}) {
  return new Promise((resolve, reject) => {
    if (depth > MAX_REDIRECTS) return reject(new Error('too many redirects'));
    const { protocol, host } = new URL(srcUrl);
    const client = protocol === 'http:' ? http : https;
    // The timeout goes in the options, not req.setTimeout(), so it covers connecting too.
    const options = { headers: { 'User-Agent': 'aware-npm-installer' }, timeout: idleTimeoutMs };
    let idleError = null;
    let saving = false;
    let requestError = null;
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
      saving = true;
      const total = Number(res.headers['content-length']) || 0;
      // pipeline, not pipe: a connection cut half-way must fail, not leave a short file.
      const file = fs.createWriteStream(dest);
      pipeline(res, progress(total), file, (err) => {
        // A complete file whose request still failed: the server sent more than it announced, so it is cut short.
        const failure = idleError || requestError || err; // idleError, not the "aborted" it causes
        if (!failure) return resolve();
        const fail = () => {
          try { fs.rmSync(dest, { force: true }); } catch { /* the download error matters more */ }
          reject(failure);
        };
        // Windows cannot remove a file that is still open.
        if (file.closed) fail(); else file.once('close', fail);
      });
    });
    req.on('timeout', () => {
      idleError = new Error(`no data from ${host} for ${idleTimeoutMs / 1000} s`);
      req.destroy(idleError);
    });
    // Without this Node drops the connection and reports nothing, and the install would end as a success.
    req.on('upgrade', (res, socket) => {
      socket.destroy();
      reject(new Error(`HTTP ${res.statusCode}: ${srcUrl}`));
    });
    // While the file is being saved the pipeline reports the failure, once the part file is gone:
    // the installer exits as soon as it hears of one.
    req.on('error', (err) => { if (saving) requestError = err; else reject(err); });
  });
}

module.exports = { download, redirectTarget };
