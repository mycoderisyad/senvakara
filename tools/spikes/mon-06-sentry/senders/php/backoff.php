<?php
// Plain sentry/sentry (what sentry-laravel wraps): does it back off after a 429 within one process?
// usage: php backoff.php <path to vendor/autoload.php> <dsn>
require $argv[1];
\Sentry\init(['dsn' => $argv[2]]);
foreach ([0, 3, 10] as $wait) {
    sleep($wait);
    \Sentry\captureMessage("backoff probe at +{$wait}s");
}
