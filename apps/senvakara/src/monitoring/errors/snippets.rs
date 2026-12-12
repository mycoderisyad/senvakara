//! What to put into an application so that its errors reach a project: the least setup of
//! the Sentry SDK of each framework in scope, with the project's DSN in place.
//!
//! The hub takes errors only, so the snippets turn on nothing else (no tracing, no replay).
//! They follow the SDKs' own setup guides (docs.sentry.io, read 2026-12-12).

/// The frameworks, in the order of the choice.
pub(super) const FRAMEWORKS: [&str; 4] = ["Next.js", "Laravel", "Go", "Android"];

/// What stands where the DSN goes while the hub's public address is not known.
pub(super) const DSN_PLACEHOLDER: &str = "<the DSN of this project>";

/// The snippet of the framework at `index` in [`FRAMEWORKS`] with `dsn` in place.
pub(super) fn snippet(index: usize, dsn: &str) -> String {
    match index {
        1 => format!(
            "composer require sentry/sentry-laravel\n\
             \n\
             # .env\n\
             SENTRY_LARAVEL_DSN={dsn}\n\
             \n\
             // bootstrap/app.php\n\
             use Sentry\\Laravel\\Integration;\n\
             \n\
             ->withExceptions(function (Exceptions $exceptions) {{\n\
             \x20   Integration::handles($exceptions);\n\
             }})"
        ),
        2 => format!(
            "go get github.com/getsentry/sentry-go\n\
             \n\
             // main.go\n\
             err := sentry.Init(sentry.ClientOptions{{\n\
             \tDsn: \"{dsn}\",\n\
             }})\n\
             if err != nil {{\n\
             \tlog.Fatalf(\"sentry.Init: %s\", err)\n\
             }}\n\
             defer sentry.Flush(2 * time.Second)"
        ),
        3 => format!(
            "// build.gradle of the app: add the SDK in its current version\n\
             implementation 'io.sentry:sentry-android:<version>'\n\
             \n\
             <!-- AndroidManifest.xml, inside <application> -->\n\
             <meta-data android:name=\"io.sentry.dsn\" android:value=\"{dsn}\" />"
        ),
        _ => format!(
            "npm install @sentry/nextjs\n\
             \n\
             // instrumentation-client.ts and sentry.server.config.ts\n\
             import * as Sentry from \"@sentry/nextjs\";\n\
             \n\
             Sentry.init({{\n\
             \x20 dsn: \"{dsn}\",\n\
             }});\n\
             \n\
             // The manual setup of @sentry/nextjs lists the other files it needs."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_framework_has_a_snippet_that_carries_the_dsn() {
        let dsn = "https://abc123@hub.example.org/4";
        for (index, name) in FRAMEWORKS.iter().enumerate() {
            let text = snippet(index, dsn);
            assert!(text.contains(dsn), "{name}");
            assert!(!text.contains("tracesSampleRate"), "{name}");
        }
        assert!(snippet(0, dsn).contains("@sentry/nextjs"));
        assert!(snippet(1, dsn).contains("SENTRY_LARAVEL_DSN=https://abc123@hub.example.org/4"));
        assert!(snippet(2, dsn).contains("sentry.Init(sentry.ClientOptions{"));
        assert!(snippet(3, dsn).contains("io.sentry.dsn"));
    }

    #[test]
    fn a_place_outside_the_choice_falls_back_to_the_first_framework() {
        assert_eq!(snippet(9, "x"), snippet(0, "x"));
    }
}
