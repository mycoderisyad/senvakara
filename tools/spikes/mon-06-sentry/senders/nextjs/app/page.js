'use client';
import { useEffect } from 'react';
import * as Sentry from '@sentry/nextjs';

export default function Page() {
  useEffect(() => {
    Sentry.captureMessage('spike nextjs browser captured message');
    // unhandled: thrown outside any try/catch, reaches window.onerror
    setTimeout(() => {
      throw new Error('spike nextjs browser unhandled exception');
    }, 500);
    // server side: route handler throws, then one captured message
    fetch('/api/boom').catch(() => {});
    fetch('/api/msg').catch(() => {});
  }, []);
  return <p>sentry spike</p>;
}
