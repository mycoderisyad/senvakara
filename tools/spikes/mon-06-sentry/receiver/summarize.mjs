// usage: node receiver/summarize.mjs logs/<name>/receiver.jsonl
import fs from 'node:fs';
for (const l of fs.readFileSync(process.argv[2], 'utf8').trim().split('\n')) {
  const r = JSON.parse(l);
  console.log(`#${r.seq} ${r.method} ${r.path}${r.query} ct=${r.content_type} ce=${r.content_encoding} raw=${r.raw_size} dec=${r.decompressed_size} auth=${r.auth && r.auth.forms.join('+')} ans=${r.answered}`);
  if (r.preflight) console.log('   preflight', JSON.stringify(r.preflight));
  if (r.envelope_header) console.log('   env-header', JSON.stringify(r.envelope_header));
  for (const i of r.items || []) console.log(`   item ${i.type} len=${i.length_declared} ct=${i.content_type} size=${i.payload_size}`);
  if (r.parse_errors && r.parse_errors.length) console.log('   PARSE ERRORS', r.parse_errors);
}
