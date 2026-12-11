// MON-SPIKE-06 Go sender: one recovered panic (unhandled exception) and one captured message.
package main

import (
	"fmt"
	"os"
	"time"

	"github.com/getsentry/sentry-go"
)

func boom() {
	var m map[string]int
	m["x"] = 1 // panics: assignment to entry in nil map
}

func main() {
	err := sentry.Init(sentry.ClientOptions{
		Dsn:     os.Getenv("SENTRY_DSN"),
		Debug:   true,
		Release: "spike@0.0.1",
	})
	if err != nil {
		fmt.Println("init:", err)
		os.Exit(1)
	}
	defer sentry.Flush(5 * time.Second)

	if os.Getenv("BACKOFF") == "1" {
		// t=0 answered 429 (Retry-After 10), t=3 should be dropped by the SDK, t=13 should go out
		for _, d := range []time.Duration{0, 3, 10} {
			time.Sleep(d * time.Second)
			sentry.CaptureMessage(fmt.Sprintf("backoff probe at +%ds", d))
			sentry.Flush(2 * time.Second)
		}
		return
	}

	sentry.CaptureMessage("spike go captured message")

	func() {
		defer sentry.Recover()
		boom()
	}()
	fmt.Println("done")
}
