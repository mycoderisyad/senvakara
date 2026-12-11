import * as Sentry from '@sentry/nextjs';

export async function GET() {
  Sentry.captureMessage('spike nextjs server captured message');
  await Sentry.flush(2000);
  return Response.json({ ok: true });
}
