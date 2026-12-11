package dev.senvakara.spike;

import android.app.Activity;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import io.sentry.Sentry;

public class MainActivity extends Activity {
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        Sentry.captureMessage("spike android captured message");
        if (getIntent().getBooleanExtra("crash", false)) {
            // unhandled exception on the main thread, 4 s later so the message goes out first
            new Handler(Looper.getMainLooper()).postDelayed(() -> {
                throw new IllegalStateException("spike android unhandled exception");
            }, 4000);
        }
    }
}
