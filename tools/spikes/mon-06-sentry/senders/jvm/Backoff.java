// io.sentry:sentry back-off after a 429. run: java -cp .tools/jvm/sentry-8.68.0.jar senders/jvm/Backoff.java <dsn>
import io.sentry.Sentry;

public class Backoff {
    public static void main(String[] args) throws Exception {
        Sentry.init(o -> o.setDsn(args[0]));
        for (int wait : new int[] {0, 3, 10}) {
            Thread.sleep(wait * 1000L);
            Sentry.captureMessage("backoff probe at +" + wait + "s");
            Sentry.flush(2000);
        }
        Sentry.close();
    }
}
