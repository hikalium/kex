// Reads the published data over HTTPS from a local server, with a
// certificate authority made for the test, and compares with the directory.
import assert from 'node:assert/strict';
import {execFile, execFileSync} from 'node:child_process';
import {mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {open} from 'node:fs/promises';
import {createServer} from 'node:https';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import test from 'node:test';
import {promisify} from 'node:util';

const data = 'target/site/data';
const options = {maxBuffer:64 * 1024 * 1024};
const dir = mkdtempSync(join(tmpdir(), 'kex-https-'));
const openssl = (...args) => execFileSync('openssl', args, {cwd:dir, stdio:'pipe'});

// A root that signs a certificate for localhost: rustls refuses a
// self-signed certificate that is presented by the server itself.
const key = ['-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes'];
openssl('req', '-x509', ...key, '-keyout', 'ca.key', '-out', 'ca.pem', '-days', '2', '-subj', '/CN=kex test root');
openssl('req', ...key, '-keyout', 'server.key', '-out', 'server.csr', '-subj', '/CN=localhost');
writeFileSync(join(dir, 'ext'), 'subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\n');
openssl('x509', '-req', '-in', 'server.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key', '-CAcreateserial',
  '-out', 'server.pem', '-days', '2', '-extfile', 'ext');

const requests = [];
const server = createServer({key:readFileSync(join(dir, 'server.key')), cert:readFileSync(join(dir, 'server.pem'))},
  async (req, res) => {
    requests.push({url:req.url, range:req.headers.range});
    let file;
    try {
      file = await open(join(data, req.url.replace(/^\/data\//, '')));
      const {size} = await file.stat();
      const range = /^bytes=(\d+)-(\d+)$/.exec(req.headers.range || '');
      if (!range) return res.writeHead(200, {'Content-Length':size}).end(await file.readFile());
      const start = Number(range[1]), end = Math.min(Number(range[2]), size - 1);
      if (start > end) return res.writeHead(416, {'Content-Range':`bytes */${size}`}).end();
      const body = Buffer.alloc(end - start + 1);
      await file.read(body, 0, body.length, start);
      res.writeHead(206, {'Content-Length':body.length, 'Content-Range':`bytes ${start}-${end}/${size}`}).end(body);
    } catch {
      res.writeHead(404).end();
    } finally {
      await file?.close();
    }
  });
await new Promise(done => server.listen(0, '127.0.0.1', done));
const url = `https://127.0.0.1:${server.address().port}/data`;
test.after(() => {
  server.close();
  server.closeAllConnections();
  rmSync(dir, {recursive:true});
});

// The server lives in this process, so the command must not block it.
const run = promisify(execFile);
const kex = (env, ...args) => run('target/release/kex', args,
  {...options, encoding:'buffer', env:{PATH:process.env.PATH, NO_PROXY:'127.0.0.1', ...env}});
const trusted = {SSL_CERT_FILE:join(dir, 'ca.pem'), KEX_DATA:url};

test('kex reads the same bytes over HTTPS as from the directory', async () => {
  for (const args of [['revs'], ['ls', 'v6.12:kernel/sched'], ['--json', 'stat', 'v6.12:Makefile'],
    ['cat', 'v6.12:kernel/sched/core.c'], ['cat', 'v6.12:kernel/sched/core.c:L6775-L6788', '-C', '2']]) {
    const [remote, local] = await Promise.all([kex(trusted, ...args), kex({KEX_DATA:data}, ...args)]);
    assert.ok(remote.stdout.length > 0, args.join(' '));
    assert.ok(remote.stdout.equals(local.stdout), args.join(' '));
  }
  assert.ok(requests.some(r => r.range && r.url.startsWith('/data/pack/')), 'ranges of pack chunks were asked for');
});

test('kex refuses an HTTPS server whose certificate it cannot check', async () => {
  const failed = await kex({KEX_DATA:url}, 'revs').catch(error => error);
  assert.equal(failed.code, 3, failed.stderr);
  assert.match(failed.stderr.toString(), /certificate/i);
  assert.equal(failed.stdout.length, 0);
});
