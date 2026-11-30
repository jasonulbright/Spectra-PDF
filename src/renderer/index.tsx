import { adoptStyleNonce } from './lib/style-nonce';
import React from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';
import { app } from './lib/tauri-bridge';
import { initBackdrop } from './lib/backdrop';
import { loadPlatformCapabilities } from './lib/platform-capabilities';
import { watchWindowCompose } from './lib/compose-settle';
import { signalFirstPaint } from './lib/first-paint';
import { stampInitialTheme } from './lib/theme-boot';
import { installEditingMarker } from './lib/editing-marker';
import { warmPdfWorker } from './lib/pdfRenderer';
import { i18nReady } from './i18n'; // Initializes i18next before anything renders a string
import { initializeUpdateTrialStartup } from './lib/update-trial-startup';
import './styles.css';

// The shell CSS keys on BOTH [data-theme] and [data-backdrop], so both are
// stamped before the first render. Theme resolves synchronously; the backdrop
// signal is one IPC round-trip, timeout-guarded so a wedged bridge degrades to
// the solid look instead of a window that never mounts.
//
// The window is hidden until `signalFirstPaint` reports, so everything above
// happens off screen: there is no unstyled frame and no opaque-to-translucent
// pop-in to see.
/**
 * Reports the first paint from a committed effect, so the signal is anchored
 * to React having actually mounted the shell rather than to `render` having
 * been called — the initial render is scheduled, not synchronous.
 */
function FirstPaintSignal(): null {
  React.useEffect(() => {
    signalFirstPaint();
    // The first document's pdf.js worker boots from here, behind the shell's
    // first frame and ahead of the user's file pick, instead of inside the
    // open itself.
    warmPdfWorker();
  }, []);
  return null;
}

/**
 * Keeps the webview's rectangle tied to the window's client area for the life
 * of the window. Mounted alongside the first-paint signal because it guards
 * the same thing from the other end: that one gets the window on screen only
 * once there is something to see, this one keeps what is on screen from
 * collapsing into a corner later.
 */
function ComposeSettle(): null {
  React.useEffect(() => watchWindowCompose(), []);
  return null;
}

// The safety net, deliberately console-only. A promise nobody caught used to
// die with no trace at all; it is now logged. It is NOT a user surface: a
// rejection reaching here has no file, no operation and no recourse to offer,
// and inventing a message for it would be the noise the open path does not
// have. The surfaces that CAN say something useful catch at their own seam.
window.addEventListener('unhandledrejection', (event) => {
  console.error('Unhandled promise rejection:', event.reason);
});

installEditingMarker(document, window);

adoptStyleNonce();
stampInitialTheme();
// The capability report is read before the first render: menus and commands
// resolve their platform-bound entries against it, and an entry must never
// appear and then vanish. The UI language's catalog is waited for in the
// same breath, so the first frame is already in that language.
void Promise.all([
  initBackdrop(),
  loadPlatformCapabilities(),
  i18nReady,
  app.updateTrialRunId().catch(() => null),
]).then(([, , , trialRunId]) => {
  // The update candidate uses the real WebView2 profile to prove it can boot,
  // but its startup writes must not escape until the SYSTEM commit is durable.
  // If the browser cannot fence its storage, leave this candidate unready so
  // SYSTEM rolls it back with the old profile untouched.
  initializeUpdateTrialStartup(trialRunId, window.localStorage);
  const root = createRoot(document.getElementById('root')!);
  root.render(
    <>
      <App />
      <FirstPaintSignal />
      <ComposeSettle />
    </>,
  );
}).catch((error: unknown) => {
  console.error('The app could not initialize its update-trial storage fence:', error);
});
