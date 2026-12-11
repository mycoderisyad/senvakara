// MON-SPIKE-06 JVM sender: io.sentry:sentry (Java core under the Android SDK). NOT the Android SDK.
// run: java -cp .tools/jvm/sentry-8.68.0.jar senders/jvm/Main.java <dsn>
import io.sentry.Sentry;

public class Main {
    public static void main(String[] args) throws Exception {
        Sentry.init(o -> {
            o.setDsn(args[0]);
            o.setDebug(true);
            o.setRelease("spike@0.0.1");
            o.setEnableAutoSessionTracking(true);
        });
        Sentry.captureMessage("spike jvm captured message");
        // unhandled: uncaught exception in a thread, picked up by the UncaughtExceptionHandler integration
        Thread t = new Thread(() -> { throw new IllegalStateException("spike jvm unhandled exception"); });
        t.start();
        t.join();
        Thread.sleep(1500);
        Sentry.close(); // flushes and ends the session
    }
}
