// @sentry/node (what @sentry/nextjs wraps on the server): back-off after a 429? usage: node backoff-node.mjs <dsn>
import * as Sentry from '@sentry/node';
Sentry.init({ dsn: process.argv[2], debug: false });
for (const wait of [0, 3, 10]) {
  await new Promise((r) => setTimeout(r, wait * 1000));
  Sentry.captureMessage(`backoff probe at +${wait}s`);
  await Sentry.flush(2000);
}
