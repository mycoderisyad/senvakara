// Turns one captured request into a committable fixture.
// usage: node receiver/make-fixture.mjs <capture-name> <seq> <fixture-name>
//   reads  .raw/<capture-name>/NNNN.body.bin (decompressed body) and logs/<capture-name>/receiver.jsonl
//   writes fixtures/<fixture-name>.envelope and fixtures/<fixture-name>.request.json
// Machine-identifying values are replaced; nothing identifying is stored in this file:
// host name, user name, home dir and the repository path are read from the running machine.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const [name, seqArg, fixture] = process.argv.slice(2);
const seq = String(seqArg).padStart(4, '0');
const root = path.resolve('.');
let body = fs.readFileSync(`.raw/${name}/${seq}.body.bin`);
const rec = fs.readFileSync(`logs/${name}/receiver.jsonl`, 'utf8').trim().split('\n').map((l) => JSON.parse(l)).find((r) => r.seq === Number(seqArg));

const log = [];
const host = os.hostname();
const user = os.userInfo().username;
const home = os.homedir();
const PH = { host: 'spike-host', user: 'user', root: 'C:\\Users\\user\\spike' };

// literal replacements, longest first; each also in JSON-escaped (\\) and forward-slash form
const lits = [];
const addPath = (from, to) => {
  for (const [a, b] of [
    [from, to],
    [from.replace(/\\/g, '/'), to.replace(/\\/g, '/')],
    [from.replace(/\\/g, '\\\\'), to.replace(/\\/g, '\\\\')],
  ]) lits.push([a, b]);
};
addPath(root.replace(/\//g, '\\'), PH.root);
addPath(home.replace(/\//g, '\\'), 'C:\\Users\\user');
lits.push([host, PH.host], [host.toUpperCase(), PH.host.toUpperCase()], [host.toLowerCase(), PH.host]);
lits.push([user, PH.user]);
lits.sort((x, y) => y[0].length - x[0].length);

// key rules: shape-preserving mask of ids (letters -> a, digits -> 0, other characters kept)
const maskKeys = new Set(['device_id', 'installation_id', 'device_unique_identifier', 'machine_id', 'android_id', 'hardware_id']);
const hostKeys = new Set(['server_name', 'hostname']);
const mask = (s) => String(s).replace(/[a-fA-F0-9]/g, (c) => (/[0-9]/.test(c) ? '0' : 'a'));
const privateIp = /\b(192\.168\.\d+\.\d+|10\.(?!0\.2\.2\b)\d+\.\d+\.\d+|172\.(1[6-9]|2\d|3[01])\.\d+\.\d+)\b/g;

function walk(v, key) {
  if (Array.isArray(v)) return v.map((x) => walk(x, key));
  if (v && typeof v === 'object') {
    const o = {};
    for (const [k, x] of Object.entries(v)) {
      if (typeof x === 'string' && maskKeys.has(k)) { o[k] = mask(x); log.push(`key ${k}`); }
      else if (typeof x === 'string' && hostKeys.has(k)) { o[k] = PH.host; log.push(`key ${k}`); }
      else o[k] = walk(x, k);
    }
    return o;
  }
  return v;
}
function scrubText(t) {
  for (const [a, b] of lits) if (a && t.includes(a)) { log.push(`literal -> ${b}`); t = t.split(a).join(b); }
  return t.replace(privateIp, (m) => { log.push('private ip'); return '192.0.2.1'; });
}

// parse (same grammar as the receiver), scrub, rebuild with corrected lengths
let pos = 0;
const line = () => { const i = body.indexOf(0x0a, pos); const e = i < 0 ? body.length : i; const l = body.subarray(pos, e); pos = i < 0 ? body.length : i + 1; return l.toString('utf8'); };
const eh = scrubText(line());
const out = [eh];
let lengthFixes = 0;
while (pos < body.length) {
  const ihRaw = line();
  if (!ihRaw) continue;
  const ih = JSON.parse(ihRaw);
  let payload;
  if (typeof ih.length === 'number') { payload = body.subarray(pos, pos + ih.length); pos += ih.length + 1; }
  else payload = Buffer.from(line(), 'utf8');
  let text = payload.toString('utf8');
  let scrubbed;
  if (ih.type === 'event' || ih.type === 'transaction' || /json/.test(ih.content_type || '') || ih.type === 'session' || ih.type === 'sessions' || ih.type === 'client_report') {
    try { scrubbed = JSON.stringify(walk(JSON.parse(text))); } catch { scrubbed = text; }
    scrubbed = scrubText(scrubbed);
  } else scrubbed = scrubText(text);
  const newLen = Buffer.byteLength(scrubbed);
  let hdr = ihRaw;
  if (typeof ih.length === 'number' && newLen !== ih.length) { hdr = ihRaw.replace(/"length":\s*\d+/, `"length":${newLen}`); lengthFixes++; }
  out.push(hdr, scrubbed);
}
fs.mkdirSync('fixtures', { recursive: true });
fs.writeFileSync(`fixtures/${fixture}.envelope`, out.join('\n') + '\n');
const hdrs = { ...rec.headers };
for (const k of ['content-length']) delete hdrs[k];
const query = scrubText(rec.query);
fs.writeFileSync(`fixtures/${fixture}.request.json`, JSON.stringify({
  method: rec.method, target: rec.path + query, http_version: rec.http_version,
  headers: JSON.parse(scrubText(JSON.stringify(hdrs))),
  note: 'body is the decompressed envelope in ' + fixture + '.envelope; original Content-Encoding is in headers',
  raw_size: rec.raw_size, decompressed_size_before_scrub: rec.decompressed_size,
}, null, 2) + '\n');
console.log(fixture, 'replaced:', [...new Set(log)].join('; ') || 'nothing', '| declared lengths fixed:', lengthFixes);
