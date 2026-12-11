# MON-SPIKE-06 — Sentry SDK compatibility

> The throw-away code of this spike (`tools/spikes/mon-NN-*`) was removed from the tree on 2026-12-11 to keep the repository clean. Paths below that point into it are in git history at commit `5bbeb79`. The Sentry envelope fixtures moved to `tools/test-fixtures/sentry-envelopes/`.

Date: 2026-12-11. Question: what do the official, unmodified Sentry SDKs really send, so that the intake of ADR-047 accepts all of it? Method: a throw-away receiver on 127.0.0.1 in front of five senders; every request logged and the body kept. Nothing was sent to sentry.io. Folder: `tools/spikes/mon-06-sentry/` (README has the commands).

**Result: go for Next.js (browser and server), Laravel (PHP) and Go: ran and captured. Android: NOT run** (see below); the Java core (`io.sentry:sentry`) was run on the JVM instead and its capture is recorded as such, not as Android. No SDK needs `/store/`. A handful of wire quirks (chunked bodies without Content-Type, query-string auth, `exception` as a bare array from Go, local-offset timestamps) must be handled by intake; they are listed at the end.

## Versions

| Part | Version |
|---|---|
| Node.js (receiver, Next.js server) | 24.22.3 (`zlib` has gzip, deflate, brotli and `zstdDecompressSync`; all four checked) |
| `@sentry/nextjs` | 11.26.0 (`@sentry/node` 11.26.0 for the back-off check) |
| Next.js / React | 16.5.1 (Turbopack build, `next start`) / react 19.3.1 (the browser event reports `19.3.0-canary-89d7b2b4-20261123`, the copy Next bundles) |
| Browser | Microsoft Edge 158.0.4370.61, `--headless=new` (UA says `HeadlessChrome/158 ... Edg/158`) |
| PHP / Composer | 8.6.0 (cli, ZTS) / 2.11.4 (`composer.phar` in the ignored `.tools/`) |
| Laravel / `sentry/sentry-laravel` / `sentry/sentry` | 13.46.0 (runs on PHP 8.6, no fallback needed) / 4.31.0 / 4.40.0 |
| Go / `github.com/getsentry/sentry-go` | 1.27.5 (portable zip from go.dev, SHA-256 matched the go.dev listing, unpacked into `.tools/`) / 0.50.1 |
| JVM / `io.sentry:sentry` | Temurin 17.0.17 / 8.68.0 (jar from Maven Central) |
| `io.sentry:sentry-android` | 8.68.0 (compiled into an APK with Gradle 9.9.4, AGP 9.5.3, `BUILD SUCCESSFUL`; never run) |

## What was run

All from `tools/spikes/mon-06-sentry/`, receiver per run with its own log: `receiver/start.sh <name> <port>` then `node receiver/summarize.mjs logs/<name>/receiver.jsonl`.

- **Go** (`senders/go`): `SENTRY_DSN=http://0123...@127.0.0.1:8765/1 go run .` captures one message, then a nil-map write panic recovered with `defer sentry.Recover()`, then `Flush`. 429 mode: `BACKOFF=1`.
- **Laravel** (`senders/laravel`, stock `laravel/laravel` skeleton plus `Integration::handles($exceptions)` in `bootstrap/app.php`, per the sentry-laravel README): `php artisan serve --port=8099`, `curl /spike/throw` (route throws `RuntimeException`, HTTP 500 handled by the framework, reported) and `curl /spike/message` (`\Sentry\captureMessage`). `senders/php/backoff.php` for 429.
- **Next.js** (`senders/nextjs`, manual setup from the Sentry docs: `instrumentation-client.js`, `instrumentation.js`, `sentry.server.config.js`, `withSentryConfig` from `@sentry/nextjs/config`, no org/project/token so nothing is uploaded, no `tunnelRoute`, `tracesSampleRate: 1`, `replayIntegration()`). `next build`, `next start -H 127.0.0.1 -p 3055`, then `msedge --headless=new --virtual-time-budget=20000 --dump-dom http://127.0.0.1:3055/`. The page captures a message and throws in a `setTimeout` (unhandled), and fetches `/api/boom` (route handler throws, caught by `onRequestError`) and `/api/msg` (server `captureMessage`). One plain `curl /` by me also made a server transaction.
- **JVM stand-in** (`senders/jvm/Main.java`): `java -cp sentry-8.68.0.jar Main.java <dsn>`: `captureMessage`, then an uncaught `IllegalStateException` in a thread, then `close()`.
- **429 mode** (`RATE_LIMIT_ONCE=1`: the first envelope gets `429`, `Retry-After: 10`, `X-Sentry-Rate-Limits: 10:error;default;session;transaction:key`): events at +0 s, +3 s, +13 s.

### Android: not run

The app (`senders/android`) compiles. An AVD (`system-images;android-35;google_apis_playstore;x86_64`, 800 MB data) was created in the ignored `.tools/avd` and started with `-no-window -no-audio -no-snapshot -gpu swiftshader_indirect` (WHPX is usable). After about 20 minutes `adb` saw the device but `pm`/`sys.boot_completed` never came up (system server not started), while free space on D: fell from 8.8 GB to 5.8 GB (AVD 2.5 GB plus other builds on the machine). The rule was to stop under 6 GB: I killed the emulator by pid, deleted the AVD and ran the JVM core instead. **So nothing in this record is an observation of the Android SDK.** What may differ on Android (not observed): session items (`session` per app start and `sessions` as cached crash envelopes, since auto session tracking is on by default there), device/OS/app context with device and installation ids, `ApplicationExitInfo`/ANR events, cached crash envelopes sent on the next launch (so a delayed `sent_at`), profiling (`profile`, `profile_chunk`), `transaction`s for activity loads, replay and attachments (screenshots, view hierarchy) when enabled. The Android transport is the Java one below (same classes), so endpoint, auth form, gzip and length declaration should match, but that is an inference.

## Per-SDK table

Receiver log fields. "Ran" = ran and captured, with the event kind in brackets.

| | Next.js browser | Next.js server (Node) | Laravel (PHP) | Go | JVM core (stand-in for Android) |
|---|---|---|---|---|---|
| Status | ran, unhandled error + message | ran, route handler error + message | ran, unhandled exception + message | ran, panic + message | ran on JVM; Android not run |
| Endpoint | `/api/1/envelope/` | `/api/1/envelope/` | `/api/1/envelope/` | `/api/1/envelope/` | `/api/1/envelope/` |
| Auth | query `sentry_version=7&sentry_key=...&sentry_client=sentry.javascript.nextjs/11.26.0` only | same, query only | `X-Sentry-Auth` and `dsn` in envelope header (agree) | `X-Sentry-Auth` and `dsn` in envelope header (agree) | `X-Sentry-Auth` only (no `dsn` in the header) |
| Content-Type | `text/plain;charset=UTF-8` | none | `application/x-sentry-envelope` | `application/x-sentry-envelope` | `application/x-sentry-envelope` |
| Content-Encoding | none (`Accept-Encoding: gzip, deflate, br, zstd` is the browser's) | none; `Transfer-Encoding: chunked`, no `Content-Length` | `gzip`, even for a 2 KB event (5.3 KB -> 2.1 KB) | none (`Accept-Encoding: gzip` only) | `gzip` (2.5 KB -> 0.9 KB) |
| Preflight (`OPTIONS`) | none: simple request, no custom headers | n/a | n/a | n/a | n/a |
| Item types seen | `event`, `session`, `span` | `event`, `sessions`, `span`, `client_report` (only in the 429 run) | `event` | `event` | `event`, `client_report` (only after a 429) |
| `length` declared | no | no | no (`content_type: application/json` on the item) | yes | yes (`content_type: application/json`) |
| Envelope header | `sent_at` (UTC, ms), `sdk`, `trace`, `event_id` (event items); no `dsn` | same as browser | `sent_at` (UTC, s), `dsn`, `sdk` (`sentry.php.laravel`), `event_id`, `trace` | `sent_at` with local offset (`...+07:00`), `dsn`, `sdk`, `event_id`, `trace` | `sent_at` (UTC), `sdk` (`sentry.java`), `event_id`, `trace`; no `dsn` |
| `/store/` | never | never | never | never | never |
| User-Agent | the browser's | `sentry.javascript.nextjs/11.26.0` | `sentry.php.laravel/4.31.0` | `sentry.go/0.50.1` | `sentry.java/8.68.0` |
| 429 back-off | not tested (same `@sentry/core` transport as Node, unverified) | yes: nothing sent at +3 s except a `client_report`, next event at +13 s | yes (in one process): skipped +3 s, sent at +13 s | yes: log says rate limited for category `error`, sent at +13 s | yes: +3 s dropped, next envelope at +13 s carries a `client_report` |

Other facts worth knowing, from the same logs:

- **Browser SDK posts directly** to the DSN host; no tunnel unless `tunnelRoute` is set (not set here). Not run with a tunnel.
- **Item headers seen**, normalised: `{"type":"event"}` (JS), `{"type":"event","content_type":"application/json"}` (PHP, Java: with `length`), `{"type":"event","length":N}` (Go), `{"type":"session"}`, `{"type":"sessions"}`, `{"type":"span","item_count":N,"content_type":"application/vnd.sentry.items.span.v2+json"}`. Span items are a new streamed kind (`SpanStreaming` integration in `@sentry/nextjs` 11.26): no `transaction` item was sent at all although `tracesSampleRate` is 1.
- **Replay**: `replayIntegration()` was configured (`replaysOnErrorSampleRate: 1`) but no `replay_event`/`replay_recording` item arrived during the headless run. Not seen, not proven absent.
- **Event body shapes that differ:** Go sends `"exception": [ ... ]` (a bare array) instead of `{"values":[...]}`; PHP events carry no `event_id` in the body (it is only in the envelope header); `timestamp` is a float of seconds (JS, PHP) or an RFC 3339 string, with a local offset from Go (`2026-12-11T15:07:30.7556087+07:00`) and `Z` from Java; Go's panic is `level: fatal`, the Java uncaught one too, JS and PHP unhandled are `error`; frames carry `in_app` (JS, PHP, Go) or not (Java). Laravel's decompressed event of a 61-frame trace is 59 KB.
- **Server-side Next.js** sets `user.ip_address` and `server_name` (host name); the browser event has `request.url`, headers with `User-Agent`, `contexts.culture.timezone`.

## Answers to the open points of MONITORING.md §15

- *Do the Go and Node SDKs compress?* **No**, not by default. `sentry-go` 0.50.1 sends the envelope uncompressed (only `Accept-Encoding: gzip`). `@sentry/node` in Next.js sends no `Content-Encoding` either, and sends the body **chunked** without `Content-Length` and without `Content-Type`. The browser SDK does not compress. Only PHP and Java gzip.
- *Endpoint paths of PHP and Android?* PHP (Laravel package, `sentry/sentry` 4.40.0): `POST /api/{id}/envelope/`. Java core 8.68.0: the same. **Android SDK itself: not observed**; it uses the Java transport, so the same path is expected.
- *Encodings actually used:* gzip only. deflate, brotli and zstd were not sent by any SDK in this spike.
- *Which auth forms in practice:* all three occur (header, query, `dsn`), and Go and PHP send two at once.

## Fixtures (`tools/spikes/mon-06-sentry/fixtures/`)

Each is `<name>.envelope` (decompressed body, valid envelope, checked by re-parsing with declared lengths) and `<name>.request.json` (method, target, headers without `content-length`, sizes). Made by `receiver/make-fixture.mjs`, which derives the host name, user name and home/repository path from the running machine, so none of those values is stored in the repository. Raw captures stay in `.raw/` (ignored).

| Fixture | Source | Replaced |
|---|---|---|
| `nextjs-browser` | browser unhandled error (`auto.browser.browserapierrors.setTimeout`) | nothing needed: only `127.0.0.1` and the made-up key. Left as is: `contexts.culture.timezone` (`Asia/Jakarta`) and the Edge user agent |
| `nextjs-server` | route handler error (`auto.function.nextjs.on_request_error`) | `server_name` -> `spike-host`; repository path (`D:\...\mon-06-sentry`, JSON-escaped) -> `C:\Users\user\spike`. No declared lengths |
| `laravel` | unhandled `RuntimeException` | `server_name` -> `spike-host`; host name inside `contexts.os.kernel_version` -> `SPIKE-HOST`; repository path in the stack frames (JSON-escaped) -> `C:\Users\user\spike`. No declared lengths |
| `go` | recovered nil-map panic | `server_name` -> `spike-host`; repository path in `abs_path` (forward slashes) -> `C:/Users/user/spike`. **Declared `length` fixed** (1318 -> 1218) |
| `jvm-java-core` | uncaught `IllegalStateException`; **not Android** | `server_name` -> `spike-host`. **Declared `length` fixed** |

Also replaced by rule but never present in these captures (they would appear on Android): `device_id`, `installation_id`, `device_unique_identifier`, `machine_id`, `android_id`, `hardware_id` (shape-preserving mask) and private IPv4 addresses (`192.0.2.1`; `10.0.2.2` is kept). Windows user name and home path did not occur in any capture. Kept on purpose: the `+07:00` offsets (they are the format intake must parse), the made-up public keys, `127.0.0.1` and `user.ip_address: 127.0.0.1`. JSON payloads were re-serialised without whitespace, which matches the originals (all were compact already).

## What intake must accept (input to ADR-047 and MON-IMPL-46)

**Endpoint**
- `POST /api/{project_id}/envelope/` with trailing slash; also accept it without. All five senders use only this path.
- `/store/`: **not needed**; no SDK in scope posted to it. Answer any other path with 404.

**Authentication** (any one is enough; if several are present they must name the same key, otherwise refuse)
- `X-Sentry-Auth: Sentry sentry_version=7, sentry_client=..., sentry_key=<32 hex>`; the separator after commas may be `, ` (Go) or `,` (Java): parse leniently.
- Query string `sentry_key` (with `sentry_version`, `sentry_client`): **JS browser and Node send only this.** It is mandatory.
- `dsn` in the envelope header: Go and PHP send it next to the header; JS and Java do not, so it can never be required.

**Request framing**
- `Content-Type`: `application/x-sentry-envelope`, `text/plain;charset=UTF-8` (browser) and **absent** (Node). Treat every body as an envelope whatever the type; also allow `application/x-www-form-urlencoded` and `multipart/form-data` as the spec lists (not observed).
- `Content-Encoding`: `identity`/absent (Go, JS, Node), `gzip` (PHP, Java), and `deflate` per the spec. `br` and `zstd` were never sent; accept them only if cheap (Node 24 / Rust crates decode them). Caps must apply after decompression.
- **Chunked bodies without `Content-Length`** (Node SDK). The HTTP layer must support `Transfer-Encoding: chunked` and enforce the size cap while reading.
- Sizes seen: 0.3 KB (session) to 59 KB (Laravel event, 61 frames) per envelope. Any cap per item or envelope has to sit well above that; the starting values are a decision for MON-IMPL-46, not measured here.

**Envelope grammar** (parser written from the published format and used by the receiver on every request without a parse error)
- Items with a `length` (Go, Java) and without (JS, PHP): payload to the next newline. Header-only extras (`content_type`, `item_count`) must be ignored.
- Envelope header may lack `dsn`, `event_id` and `trace`; `sent_at` may carry a local offset (`+07:00`) or `Z`, with or without fractional seconds. Unknown fields: ignore.

**Items**
- **Keep:** `event` (errors and messages; `level` `error`, `fatal`, `info`).
- **Accept and drop (answer 200):** `session`, `sessions`, `client_report`, `span` (v2, with `item_count` and `content_type: application/vnd.sentry.items.span.v2+json`), `transaction` (not sent here but expected from other settings), and the rest of the list in MONITORING.md §7 (`replay_*`, `profile*`, `attachment`, `log`, `check_in`). Never fail an envelope because one item is of an unknown type.
- Event body tolerance: `exception` as `{"values":[...]}` **or a bare array** (Go); `event_id` missing from the body (PHP: take it from the envelope header); `timestamp` as float seconds or RFC 3339 string with offset; `in_app` optional.

**Answers and CORS**
- 200 with `{"id":"<event id, 32 hex, no dashes>"}` (what the receiver returned; the SDKs accepted it). For 429 add `Retry-After` and `X-Sentry-Rate-Limits` (Go, Node, PHP and Java obey them, per the 429 runs; send a `client_report` allowance, they do post it while backing off).
- Browser traffic **made no preflight** here (simple request: `text/plain`, no custom headers, key in the query). Still answer `OPTIONS` with `Access-Control-Allow-Origin`, `Access-Control-Allow-Methods: POST, OPTIONS`, `Access-Control-Allow-Headers` (echo the request headers; at least `x-sentry-auth`, `content-type`, `content-encoding`) and `Access-Control-Expose-Headers: X-Sentry-Rate-Limits, Retry-After`, because a different SDK or a tunnel-less setup with `X-Sentry-Auth` or `application/x-sentry-envelope` triggers one. Send `Access-Control-Allow-Origin` on the `POST` answer too.

## Not checked here

- **The Android SDK itself** (see above): sessions, device context and ids, cached-crash delivery, ANR, profiling, screenshots; the emulator never finished booting.
- Sentry's behaviour without `Access-Control-Allow-Origin` on the answer (the receiver always sent `*`); a real cross-origin browser on another host name; Chrome (only Edge was used).
- Browser 429 back-off; `tunnelRoute` (browser to the app, app to the receiver); Replay items; `transaction` items (this SDK version streams spans); source maps and debug IDs; Next.js dev mode and edge runtime.
- Laravel under PHP-FPM, queued jobs and Octane, `traces_sample_rate`, logs and metrics items; PHP back-off was measured inside one process only (across requests it depends on a cache).
- Go with tracing or `HTTPSyncTransport`; other Go, Node or PHP versions; Python, Ruby, .NET, Flutter and the rest.
- Oversize, malformed and slow-body requests; how the SDKs react to 400, 403 and 413; `sentry_secret` DSNs.
- Whether the browser flush on `visibilitychange`/unload uses `sendBeacon` or `keepalive` fetch (not triggered by headless `--dump-dom`).
