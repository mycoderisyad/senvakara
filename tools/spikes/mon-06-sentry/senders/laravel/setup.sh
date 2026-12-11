#!/usr/bin/env bash
# Builds the Laravel app in ../../.tools/laravel-app (ignored). Run from this directory.
set -e
export COMPOSER_HOME="$PWD/../../.tools/composer-home" COMPOSER_CACHE_DIR="$PWD/../../.tools/composer-cache"
cd ../../.tools
[ -f composer.phar ] || curl -sL https://getcomposer.org/download/latest-stable/composer.phar -o composer.phar
[ -d laravel-app ] || php composer.phar create-project laravel/laravel laravel-app --prefer-dist --no-interaction
cd laravel-app
php ../composer.phar require sentry/sentry-laravel --no-interaction
cp ../../senders/laravel/bootstrap-app.php bootstrap/app.php
grep -q spike/throw routes/web.php || cat ../../senders/laravel/routes-spike.php >> routes/web.php
