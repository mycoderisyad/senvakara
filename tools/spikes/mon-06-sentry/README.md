# MON-SPIKE-06: Sentry SDK compatibility

Throw-away receiver plus one sender per official SDK. The record is `../MON-SPIKE-06-sentry-sdk.md`.
Everything stays on 127.0.0.1 (the Android emulator reaches it as 10.0.2.2). Nothing is sent to sentry.io.
Run from this folder. `.tools/`, `.raw/`, `logs/`, `node_modules/`, `vendor/` and build output are ignored.

## Receiver

```sh
receiver/start.sh <name> [port]            # RATE_LIMIT_ONCE=1 answers the first envelope with 429
node receiver/summarize.mjs logs/<name>/receiver.jsonl
node receiver/make-fixture.mjs <name> <seq> <fixture>   # sanitised copy into fixtures/
```

`logs/<name>/receiver.jsonl` has one line per request; `.raw/<name>/NNNN.raw.bin` is the body as received and
`NNNN.body.bin` the decompressed envelope. Node 24, standard library only.

## Senders (DSN keys are made-up 32 hex strings)

- **Go** (`senders/go`, Go portable zip from go.dev unpacked into `.tools/go-dl`):
  `SENTRY_DSN=http://0123456789abcdef0123456789abcdef@127.0.0.1:8765/1 go run .` (add `BACKOFF=1` with a 429 receiver).
- **Laravel** (`senders/laravel`): `senders/laravel/setup.sh` builds the stock skeleton in `.tools/laravel-app`,
  then add `SENTRY_LARAVEL_DSN=http://fedcba9876543210fedcba9876543210@127.0.0.1:8766/1` to its `.env`,
  `php artisan serve --port=8099`, and `curl /spike/throw` and `/spike/message`.
  `senders/php/backoff.php` checks the 429 back-off of plain `sentry/sentry`.
- **Next.js** (`senders/nextjs`): `npm install`, then `next build` and `next start -H 127.0.0.1 -p 3055` with
  `SENTRY_DSN` and `NEXT_PUBLIC_SENTRY_DSN` set to `http://aabbccddeeff00112233445566778899@127.0.0.1:8767/1`
  (the public one is inlined at build time, so set both for the build too). Open `http://127.0.0.1:3055/` in
  `msedge --headless=new --virtual-time-budget=20000 --dump-dom`. `backoff-node.mjs` checks the 429 back-off of `@sentry/node`.
- **Android** (`senders/android`): the app builds (Gradle 9.9.4, AGP 9.5.3, JDK 17, `GRADLE_USER_HOME=.tools/gradle-home`, `gradle :app:assembleDebug`)
  but was NOT run: the emulator never finished booting and the run stopped at the disk limit (see the record).
  Intended run: AVD in `.tools/avd` (`ANDROID_AVD_HOME`), `emulator -avd <name> -no-window`, `adb install`,
  `am start -n dev.senvakara.spike/.MainActivity --ez crash true`, then start it again so the cached crash is sent. DSN host is 10.0.2.2:8768.
- **JVM stand-in for Android** (`senders/jvm`): `io.sentry:sentry` 8.68.0 jar from Maven Central into `.tools/jvm`,
  `java -cp .tools/jvm/sentry-8.68.0.jar senders/jvm/Main.java <dsn>` (`Backoff.java` for the 429 check).
