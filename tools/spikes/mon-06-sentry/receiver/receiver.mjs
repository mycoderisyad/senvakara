// MON-SPIKE-06 throw-away Sentry receiver. Standard library only. Binds 127.0.0.1.
// Env: PORT (default 8765), LOG_DIR (default ./logs), RAW_DIR (default ./.raw),
//      RATE_LIMIT_ONCE=1 -> first envelope POST gets 429 (Retry-After + X-Sentry-Rate-Limits).
import http from 'node:http';
import zlib from 'node:zlib';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';

const PORT = Number(process.env.PORT || 8765);
const LOG_DIR = process.env.LOG_DIR || path.resolve('logs');
const RAW_DIR = process.env.RAW_DIR || path.resolve('.raw');
const RATE_LIMIT_ONCE = process.env.RATE_LIMIT_ONCE === '1';
fs.mkdirSync(LOG_DIR, { recursive: true });
fs.mkdirSync(RAW_DIR, { recursive: true });
const logFile = path.join(LOG_DIR, 'receiver.jsonl');
let seq = 0;
let limited = false;

function decompress(buf, enc) {
  const e = (enc || '').toLowerCase().trim();
  if (!e || e === 'identity') return { buf, ok: true };
  try {
    if (e === 'gzip' || e === 'x-gzip') return { buf: zlib.gunzipSync(buf), ok: true };
    if (e === 'deflate') return { buf: zlib.inflateSync(buf), ok: true };
    if (e === 'br') return { buf: zlib.brotliDecompressSync(buf), ok: true };
    if (e === 'zstd') return { buf: zlib.zstdDecompressSync(buf), ok: true };
    return { buf, ok: false, error: 'unknown encoding ' + e };
  } catch (err) {
    return { buf, ok: false, error: String(err.message || err) };
  }
}

// Envelope parser from https://develop.sentry.dev/sdk/foundations/envelopes/
// Envelope = Headers { "\n" Item } [ "\n" ] ; Item = Headers "\n" Payload
function parseEnvelope(b) {
  const out = { header: null, items: [], errors: [] };
  let pos = 0;
  const readLine = () => {
    const i = b.indexOf(0x0a, pos);
    const end = i === -1 ? b.length : i;
    const line = b.subarray(pos, end);
    pos = i === -1 ? b.length : i + 1;
    return line;
  };
  try {
    out.header = JSON.parse(readLine().toString('utf8'));
  } catch (e) {
    out.errors.push('envelope header: ' + e.message);
    return out;
  }
  while (pos < b.length) {
    if (b.length - pos === 0) break;
    const hl = readLine();
    if (hl.length === 0) continue; // trailing empty line
    let ih;
    try {
      ih = JSON.parse(hl.toString('utf8'));
    } catch (e) {
      out.errors.push('item header at ' + pos + ': ' + e.message);
      break;
    }
    const item = { header: ih, length_declared: typeof ih.length === 'number' };
    let payload;
    if (typeof ih.length === 'number') {
      if (pos + ih.length > b.length) {
        out.errors.push('payload shorter than declared length');
        break;
      }
      payload = b.subarray(pos, pos + ih.length);
      pos += ih.length;
      if (pos < b.length) {
        if (b[pos] !== 0x0a) { out.errors.push('byte after payload is not newline'); break; }
        pos += 1;
      }
    } else {
      payload = readLine();
    }
    item.payload_size = payload.length;
    item.payload = payload;
    out.items.push(item);
  }
  return out;
}

function authForms(url, headers, envHeader) {
  const forms = [];
  let key = {};
  const xa = headers['x-sentry-auth'];
  if (xa) {
    forms.push('header:X-Sentry-Auth');
    const m = /sentry_key=([0-9a-fA-F]+)/.exec(xa);
    if (m) key.header = m[1];
  }
  const sk = url.searchParams.get('sentry_key');
  if (sk) { forms.push('query:sentry_key'); key.query = sk; }
  if (envHeader && typeof envHeader.dsn === 'string') {
    forms.push('envelope:dsn');
    const m = /^[a-z]+:\/\/([^:@]+)/.exec(envHeader.dsn);
    if (m) key.dsn = m[1];
  }
  if (headers.authorization) forms.push('header:Authorization');
  const keys = [...new Set(Object.values(key))];
  return { forms, keys: key, multiple: forms.length > 1, agree: keys.length <= 1 };
}

const server = http.createServer((req, res) => {
  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', () => {
    const n = ++seq;
    const id = String(n).padStart(4, '0');
    const url = new URL(req.url, 'http://127.0.0.1');
    const raw = Buffer.concat(chunks);
    const rec = {
      seq: n,
      time: new Date().toISOString(),
      method: req.method,
      path: url.pathname,
      query: url.search,
      http_version: req.httpVersion,
      headers: req.headers,
      raw_size: raw.length,
    };
    const h = req.headers;
    rec.content_type = h['content-type'] || null;
    rec.content_encoding = h['content-encoding'] || null;
    rec.transfer_encoding = h['transfer-encoding'] || null;
    rec.user_agent = h['user-agent'] || null;

    let eventId = crypto.randomBytes(16).toString('hex');
    const cors = {
      'Access-Control-Allow-Origin': '*',
      'Access-Control-Expose-Headers': 'X-Sentry-Error, X-Sentry-Rate-Limits, Retry-After',
    };

    if (req.method === 'OPTIONS') {
      rec.preflight = {
        origin: h.origin || null,
        request_method: h['access-control-request-method'] || null,
        request_headers: h['access-control-request-headers'] || null,
        request_private_network: h['access-control-request-private-network'] || null,
      };
      fs.appendFileSync(logFile, JSON.stringify(rec) + '\n');
      res.writeHead(200, {
        ...cors,
        'Access-Control-Allow-Methods': 'POST, OPTIONS',
        'Access-Control-Allow-Headers': h['access-control-request-headers'] || 'x-sentry-auth, content-type, content-encoding',
        'Access-Control-Max-Age': '3600',
      });
      return res.end();
    }

    if (raw.length) fs.writeFileSync(path.join(RAW_DIR, `${id}.raw.bin`), raw);
    const d = decompress(raw, h['content-encoding']);
    rec.decompress_ok = d.ok;
    if (!d.ok) rec.decompress_error = d.error;
    rec.decompressed_size = d.buf.length;
    rec.sniff_gzip_magic = raw.length > 1 && raw[0] === 0x1f && raw[1] === 0x8b;
    let env = null;
    const isEnvelopePath = /^\/api\/[^/]+\/envelope\/?$/.test(url.pathname);
    rec.path_kind = isEnvelopePath ? 'envelope' : /\/store\/?$/.test(url.pathname) ? 'store' : 'other';
    if (req.method === 'POST' && d.buf.length) {
      fs.writeFileSync(path.join(RAW_DIR, `${id}.body.bin`), d.buf);
      if (isEnvelopePath) {
        env = parseEnvelope(d.buf);
        rec.envelope_header = env.header;
        rec.parse_errors = env.errors;
        rec.items = env.items.map((it) => ({
          header: it.header,
          type: it.header.type,
          length_declared: it.length_declared,
          content_type: it.header.content_type || null,
          payload_size: it.payload_size,
        }));
        const ev = env.items.find((i) => i.header.type === 'event' || i.header.type === 'transaction');
        if (env.header && env.header.event_id) eventId = String(env.header.event_id).replace(/-/g, '');
        else if (ev) { try { eventId = JSON.parse(ev.payload.toString('utf8')).event_id || eventId; } catch {} }
      } else {
        // not an envelope endpoint: keep a short text preview of what was posted
        rec.body_preview = d.buf.subarray(0, 400).toString('utf8');
      }
    }
    rec.auth = authForms(url, h, env && env.header);

    if (req.method === 'POST' && isEnvelopePath && RATE_LIMIT_ONCE && !limited) {
      limited = true;
      rec.answered = 429;
      fs.appendFileSync(logFile, JSON.stringify(rec) + '\n');
      res.writeHead(429, { ...cors, 'Retry-After': '10', 'X-Sentry-Rate-Limits': '10:error;default;session;transaction:key' });
      return res.end(JSON.stringify({ detail: 'rate limited (spike)' }));
    }
    rec.answered = 200;
    fs.appendFileSync(logFile, JSON.stringify(rec) + '\n');
    res.writeHead(200, { ...cors, 'Content-Type': 'application/json' });
    res.end(JSON.stringify({ id: eventId }));
  });
});
server.listen(PORT, '127.0.0.1', () => console.log(`receiver on 127.0.0.1:${PORT}`));
