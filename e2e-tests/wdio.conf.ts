/**
 * WebdriverIO config for Spectra PDF end-to-end tests.
 *
 * Runs against the debug build of the Tauri binary, driven by tauri-driver
 * which proxies to msedgedriver to control the embedded WebView2.
 *
 * WebView2 is Chromium-based and Windows Update bumps it roughly monthly —
 * msedgedriver only talks to the exact major version it was built for, so
 * ANY pinned copy (a stale `cargo install`-managed global, or a checked-in
 * binary) goes stale on its own schedule, not ours. There is no version to
 * pin here, minimum or otherwise: `onPrepare` below always re-resolves the
 * driver against whatever WebView2 is installed RIGHT NOW, by re-running
 * `msedgedriver-tool` at the start of every run. `--native-driver` then
 * points tauri-driver at that freshly-resolved copy instead of trusting PATH
 * to already have a correctly-versioned one.
 *
 * Prereqs (one-time per machine):
 *   cargo install tauri-driver --locked
 *   cargo install --git https://github.com/chippers/msedgedriver-tool
 *
 * Build the app harness with (from the repo root):
 *   VITE_E2E=1 npx tauri build --debug --no-bundle --features e2e-net-private
 *
 * The feature compiles in the loopback carve-out the network spec needs
 * (src-tauri/src/net.rs); a build without it ignores SPECTRA_NET_ALLOW_PRIVATE
 * and SPECTRAPDF_E2E for network policy, which is how a release artifact is
 * kept incapable of the bypass.
 *
 * NOT with a bare `cargo build`: tauri-build re-runs whenever dist changes,
 * and outside the tauri CLI it bakes a DEV context into the binary — the
 * webview then points at http://localhost:5173 (no dev server = blank page)
 * and every spec fails with "Test harness never appeared on window". CDP's
 * /json endpoint exposes the incorrect localhost URL for diagnosis.
 *
 * Then: npm test
 */
import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';
import { createServer } from 'node:net';
import { existsSync, mkdirSync, readdirSync, writeFileSync } from 'node:fs';
import { scanText } from './scan-run-log.js';
import { launchOwnedProcess } from './support/owned-process.js';
import { APP_BINARY, APP_DATA_ROOT, resetLaunchRestoreState } from './support/app-data.js';

const NATIVE_DRIVER = resolve(__dirname, 'msedgedriver.exe');
const TAURI_DRIVER_PORT = 4444;
const RUN_LOG_DIR = resolve(__dirname, 'logs');
const RUN_LOG = resolve(RUN_LOG_DIR, 'last-run.log');

let tauriDriver: ReturnType<typeof launchOwnedProcess> | null = null;
const reportedCspRows = new Set<string>();

// The driver-level WARN/ERROR rows are emitted inside the worker processes and
// reach the launcher only as forwarded output, so no launcher-side logger hook
// can see them; teeing those streams is the only point at which a run can
// collect its own rows. Both streams are needed: the logger's rows arrive on
// stderr while the spec/runner lines that attribute them arrive on stdout.
// Held in memory as well as written to disk so `onComplete` scans what it
// already has rather than racing a file flush.
type StreamWrite = typeof process.stdout.write;
let capturedOutput = '';
const restorers: (() => void)[] = [];

function captureStream(stream: NodeJS.WriteStream): void {
  const original: StreamWrite = stream.write.bind(stream) as StreamWrite;
  const tee = ((chunk: string | Uint8Array, ...rest: unknown[]) => {
    capturedOutput += typeof chunk === 'string' ? chunk : Buffer.from(chunk).toString('utf-8');
    return (original as unknown as (...args: unknown[]) => boolean)(chunk, ...rest);
  }) as StreamWrite;
  stream.write = tee;
  restorers.push(() => {
    stream.write = original;
  });
}

function captureOutput(): void {
  if (restorers.length > 0) return;
  captureStream(process.stdout);
  captureStream(process.stderr);
}

/** Print the run's WARN/ERROR inventory. A report only: nothing here changes
 * the exit code, which stays WebdriverIO's verdict. */
function reportRunLog(): void {
  for (const restore of restorers.splice(0)) restore();
  try {
    mkdirSync(RUN_LOG_DIR, { recursive: true });
    writeFileSync(RUN_LOG, capturedOutput);
    process.stdout.write(`\n${scanText(capturedOutput, RUN_LOG)}\n`);
  } catch (err) {
    process.stdout.write(`\ne2e log inventory unavailable: ${String(err)}\n`);
  }
}

async function reapTestProcesses(): Promise<void> {
  const owned = tauriDriver;
  if (!owned) return; // Launcher has no worker-owned job to reap.
  await owned.stop();
  tauriDriver = null;
}

async function requireFreeDriverPort(): Promise<void> {
  await new Promise<void>((resolvePort, reject) => {
    const server = createServer();
    server.once('error', () => reject(new Error(`E2E port ${TAURI_DRIVER_PORT} is already in use; no existing process was stopped`)));
    server.listen({ host: '127.0.0.1', port: TAURI_DRIVER_PORT, exclusive: true }, () => server.close(error => error ? reject(error) : resolvePort()));
  });
}

export const config: WebdriverIO.Config = {
  runner: 'local',
  // Retained local probes are opt-in via --spec, never implicit release gates.
  // Discover recursively so every ordinary spec remains in the full suite.
  specs: readdirSync(resolve(__dirname, 'specs'), { recursive: true, encoding: 'utf8' })
    .filter(name => name.endsWith('.spec.ts') && !name.includes('.local.'))
    .map(name => resolve(__dirname, 'specs', name)),
  maxInstances: 1,
  capabilities: [
    {
      maxInstances: 1,
      'tauri:options': { application: APP_BINARY },
    } as WebdriverIO.Capabilities,
  ],
  hostname: '127.0.0.1',
  port: TAURI_DRIVER_PORT,
  logLevel: 'warn',
  bail: 0,
  waitforTimeout: 10_000,
  connectionRetryTimeout: 90_000,
  connectionRetryCount: 1,
  framework: 'mocha',
  reporters: ['spec'],
  mochaOpts: { ui: 'bdd', timeout: 60_000 },
  onPrepare: () => {
    captureOutput();
    if (!existsSync(APP_BINARY)) {
      throw new Error(
        `App binary not found at ${APP_BINARY}. Run \`npm run build:app\` first.`,
      );
    }
    // The harness binary runs from a FOLDER, which is exactly the portable
    // container's shape — the app finds no `install-record.json` beside it and
    // correctly concludes it was not installed. A portable copy with no
    // colour-profile answer on record presents its licence dialog on first
    // run, which would stand in front of every spec in the battery.
    //
    // So the battery's baseline is an ANSWERED copy, seeded here once, the way
    // a fixture is: the answer is a file the product itself writes, in the
    // place the product itself reads. The spec that exercises the first-run
    // presentation removes this file (or drives the state through the
    // harness's pin) and puts it back, so the unanswered state stays reachable
    // for the one spec that is about it.
    const portableData = APP_DATA_ROOT;
    mkdirSync(portableData, { recursive: true });
    writeFileSync(
      resolve(portableData, 'icc-assent.json'),
      '{\n  "adobeIccEulaAccepted": true\n}\n',
    );

    // Always re-resolve against whatever WebView2 is installed right now —
    // never trust a previously-downloaded copy to still match (see header).
    const result = spawnSync('msedgedriver-tool', [], { cwd: __dirname, shell: true, stdio: 'pipe' });
    if (result.error || result.status !== 0 || !existsSync(NATIVE_DRIVER)) {
      throw new Error(
        `msedgedriver-tool failed to resolve a matching msedgedriver.exe into ${__dirname}: ` +
          `${result.stdout?.toString() ?? ''}${result.stderr?.toString() ?? ''}`,
      );
    }
  },
  beforeSession: async (_config, _caps, specs: string[]) => {
      await reapTestProcesses();
      await requireFreeDriverPort();
      // `browser.reloadSession()` does not re-run this hook, so a spec's own relaunches keep the restore flag it set.
      resetLaunchRestoreState();

      // Set SPECTRAPDF_E2E so the Tauri binary skips single-instance + tray —
      // each WDIO session needs a clean launch and a clean exit.
      const env: NodeJS.ProcessEnv = { ...process.env, SPECTRAPDF_E2E: '1' };
      // The fallback spec's session launches the app with the backdrop forced
      // OFF (an e2e-gated lever in lib.rs), so the opaque presentation —
      // otherwise unreachable on a machine where Mica composes — runs live.
      if (specs?.some((s) => s.includes('backdrop-fallback'))) {
        env.SPECTRAPDF_E2E_FORCE_OPAQUE = '1';
      }
      tauriDriver = launchOwnedProcess(
        resolve(__dirname, 'support', 'owned-process.ps1'),
        'tauri-driver',
        ['--port', String(TAURI_DRIVER_PORT), '--native-driver', NATIVE_DRIVER],
        env,
      );
      await tauriDriver.ready;
      // Fail startup if the owned driver exits rather than connecting WDIO to
      // a different process which raced for the same port.
      await Promise.race([
        new Promise<void>(resolveSession => setTimeout(resolveSession, 1500)),
        tauriDriver.closed.then(code => { throw new Error(`Owned E2E driver exited during startup (${code})`); }),
      ]);
    },
  before: async () => {
    // The binary under test must carry the `e2e-net-private` feature: without
    // it every request the network spec makes to 127.0.0.1 is refused as a
    // private destination, which reads as a product defect rather than as a
    // build that omitted a flag. The command is compiled unconditionally and
    // answers what the feature did, so a `false` is a build verdict.
    let compiled: unknown = 'no-ipc';
    await browser.waitUntil(async () => {
      compiled = await browser.execute(async () => {
        const invoke = (window as unknown as {
          __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: unknown) => Promise<unknown> };
        }).__TAURI_INTERNALS__?.invoke;
        if (!invoke) return 'no-ipc';
        try {
          return (await invoke('net_private_carveout_compiled')) === true;
        } catch (err) {
          return `probe-failed: ${String(err)}`;
        }
      });
      return compiled === true || compiled === false;
    },
    {
      timeout: 10_000,
      interval: 100,
      timeoutMsg: `The app did not expose its E2E network-feature probe (last response: ${JSON.stringify(compiled)})`,
    });
    if (compiled !== true) {
      throw new Error(
        `The app binary at ${APP_BINARY} was not built with the \`e2e-net-private\` Cargo ` +
          `feature (probe answered ${JSON.stringify(compiled)}). Rebuild with ` +
          '`npm run build:app` (VITE_E2E=1 npx tauri build --debug --no-bundle ' +
          '--features e2e-net-private) — without it the loopback carve-out in ' +
          'src-tauri/src/net.rs is compiled out and every network spec request to ' +
          '127.0.0.1 is refused as a private destination.',
      );
    }
    // Remembered reading views persist in shared localStorage across sessions: a spec's zoom or page must not leak into the next spec file's open.
    await browser.execute(() => localStorage.removeItem('spectra-view-history'));
    // `beforeSession` resets startup.json before launch; the preferences dialog reads spectra-settings, which only a window can reach.
    await browser.execute(() => {
      try {
        const raw = localStorage.getItem('spectra-settings');
        const settings = raw ? (JSON.parse(raw) as Record<string, unknown>) : null;
        if (settings && settings.restoreWindowsOnLaunch === true) {
          settings.restoreWindowsOnLaunch = false;
          localStorage.setItem('spectra-settings', JSON.stringify(settings));
        }
      } catch {
        /* an unreadable record loads as the defaults, where restore is off */
      }
    });
  },
  // Every refusal the webview's content security policy raised during a test
  // becomes an ERROR row in the run log, so the inventory lists it as
  // UNEXPLAINED against the spec that triggered it. The log is cumulative per
  // document, so each row is printed once.
  afterTest: async () => {
    let refused: string[] | null = null;
    try {
      refused = await browser.execute(function () {
        const h = (window as any).__SPECTRA_TEST__;
        return h && typeof h.cspViolations === 'function' ? (h.cspViolations() as string[]) : null;
      });
    } catch {
      return;
    }
    for (const row of refused ?? []) {
      if (reportedCspRows.has(row)) continue;
      reportedCspRows.add(row);
      process.stderr.write(`${new Date().toISOString()} ERROR csp: ${row}\n`);
    }
  },
  afterSession: async () => {
    await reapTestProcesses();
  },
  onComplete: async () => {
    try { await reapTestProcesses(); } finally { reportRunLog(); }
  },
};

export const FIXTURES_DIR = resolve(__dirname, 'fixtures');
