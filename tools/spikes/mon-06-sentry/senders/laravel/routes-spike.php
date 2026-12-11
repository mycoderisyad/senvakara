
// MON-SPIKE-06: appended to routes/web.php of the stock Laravel skeleton.
Route::get('/spike/throw', function () {
    throw new RuntimeException('spike laravel unhandled exception');
});
Route::get('/spike/message', function () {
    \Sentry\captureMessage('spike laravel captured message');
    return 'ok';
});
