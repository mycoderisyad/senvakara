import { withSentryConfig } from '@sentry/nextjs/config';

// No org/project/auth token: no source map upload, nothing leaves the machine.
export default withSentryConfig({}, { silent: true, telemetry: false });
