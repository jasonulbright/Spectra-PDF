// Is a usable Ghostscript configured? — the renderer's ONE answer.
//
// Resolution order lives in Rust (`src-tauri/src/gs.rs`): an explicit path,
// the environment, the copy included with the app, the registry, then PATH.
// A configured path that fails is the whole answer and never falls through.
// Three resolvers used to answer this question independently — the
// settings panel's `ensureGsPath`, `ocr-recognize.ghostscriptPath`, and a
// direct `app.getGsPath()` in the scan dialog — and each returned a PATH,
// which is a string a spawn can fail on rather than an answer a surface can
// render. This module returns the capability instead, and every gs-bearing
// surface asks it.
//
// It is a LEAF module for the same reason `app-settings.ts` is one: the OCR
// door, the command registry's `when` predicates and the batch tier all need
// the answer, and importing a panel component for it drags module-level
// theme and IPC side effects into the command layer and into vitest, which
// has no `window`. Nothing here may touch React, the DOM, or a component.
//
// The answer is LIVE: pointing the setting at a working Ghostscript lights
// every dependent surface up in place. Two halves make that work — a
// synchronous snapshot for render-time and `when`-predicate reads, and a
// subscription every surface re-renders on when a probe lands.

import { app } from './tauri-bridge';
import { loadSettings, saveSettings } from './app-settings';

/** The named reasons, mirroring `src-tauri/src/gs.rs` and
 * `engine/gs_capability.py`. Control flow matches these, never a message. */
export const GS_NOT_CONFIGURED = 'not-configured';
export const GS_NOT_EXECUTABLE = 'not-executable';
export const GS_PROBE_FAILED = 'probe-failed';
export const GS_VERSION_BELOW_MINIMUM = 'version-below-minimum';
/** The detail Rust and the engine give when an explicit path does not name
 * Ghostscript. It is English for the command line; the panel shows its own
 * translated line in its place. */
export const GS_NOT_GHOSTSCRIPT_NAME = 'this program name is not a Ghostscript name';
/** No probe has landed yet this session — not a refusal. */
export const GS_UNRESOLVED = 'unresolved';

/** Which resolver candidate answered, mirroring `GsAnswer.source` in
 * `src-tauri/src/gs.rs`. Empty when nothing resolved. */
export const GS_SOURCE_EXPLICIT = 'explicit';
export const GS_SOURCE_ENVIRONMENT = 'environment';
export const GS_SOURCE_BUNDLED = 'bundled';
export const GS_SOURCE_REGISTRY = 'registry';
export const GS_SOURCE_PATH = 'path';

/** One validated answer about Ghostscript. The Rust command's shape plus
 * `pending`, which the renderer alone knows: whether a probe has landed. */
export interface GsCapability {
  available: boolean;
  path: string;
  version: string;
  /** One of the named reasons above; empty when `available`. */
  reason: string;
  /** Probe output for the settings surface; never matched on. */
  detail: string;
  /** One of the `GS_SOURCE_*` values; empty when nothing resolved or when
   * the bridge predates the field. */
  source: string;
  /** True until the first probe of this session resolves. A pending answer
   * is NOT an absent one: a surface disabled on it would flash disabled on
   * every launch, and a run started in that window is refused by name by
   * `requireGsPath` instead. */
  pending: boolean;
}

const UNRESOLVED: GsCapability = {
  available: false,
  path: '',
  version: '',
  reason: GS_UNRESOLVED,
  detail: '',
  source: '',
  pending: true,
};

type BridgeAnswer = Omit<GsCapability, 'pending' | 'source'> & { source?: string };

let current: GsCapability = UNRESOLVED;
let inFlight: Promise<GsCapability> | null = null;
/** Stamps each probe; only the newest probe may publish its answer. */
let probeSeq = 0;

/** What a superseded probe hands back: the newest probe's answer, so a caller
 * that asked first is not told "unresolved" while a newer probe is still
 * running. */
function newest(): Promise<GsCapability> {
  return inFlight ?? Promise.resolve(current);
}
let pinned: GsCapability | null = null;
const listeners = new Set<() => void>();

function publish(next: GsCapability): GsCapability {
  current = next;
  for (const listener of [...listeners]) listener();
  return next;
}

function settled(answer: BridgeAnswer): GsCapability {
  return {
    available: !!answer.available,
    path: answer.path ?? '',
    version: answer.version ?? '',
    reason: answer.available ? '' : (answer.reason || GS_PROBE_FAILED),
    detail: answer.detail ?? '',
    source: typeof answer.source === 'string' ? answer.source : '',
    pending: false,
  };
}

/** The explicit path the user configured, or undefined for discovery
 * (environment → included copy → registry → PATH). */
function configuredPath(): string | undefined {
  const stored = loadSettings().gsPath.trim();
  return stored === '' ? undefined : stored;
}

/**
 * The answer as of now, without waiting.
 *
 * What a render pass and a `when` predicate read. It is `pending` until the
 * first probe lands; every caller that can wait should await
 * `ensureGsCapability` instead.
 */
export function gsCapability(): GsCapability {
  return current;
}

/** Re-render on a landing probe. Returns the unsubscribe. */
export function subscribeGsCapability(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * The answer, probed if this session has not probed yet.
 *
 * A failed attempt is NOT cached as a failure: one early IPC hiccup used to
 * leave a permanently rejected promise that killed every gs feature for the
 * whole session (a fixed regression, kept fixed here) — the next call
 * re-probes.
 */
export function ensureGsCapability(): Promise<GsCapability> {
  if (pinned) return Promise.resolve(pinned);
  if (!current.pending) return Promise.resolve(current);
  if (!inFlight) {
    const seq = ++probeSeq;
    const probe: Promise<GsCapability> = app
      .gsCapability(configuredPath())
      // A probe started after this one owns the answer: a slow first probe
      // must not land over a newer refresh.
      .then((answer) => (seq === probeSeq ? publish(settled(answer)) : newest()))
      .catch(() => {
        // The IPC itself failed. Stay pending so the next ask re-probes
        // rather than reporting an absent Ghostscript that was never asked
        // about.
        return seq === probeSeq ? current : newest();
      })
      .finally(() => {
        if (inFlight === probe) inFlight = null;
      });
    inFlight = probe;
  }
  return inFlight;
}

/**
 * Probe again and publish — after the user browses to a Ghostscript, clears
 * the path, or installs one while the app is open.
 *
 * `path` is the candidate being TRIED, which is not yet what is stored: the
 * settings surface validates before it saves.
 */
export function refreshGsCapability(path?: string): Promise<GsCapability> {
  if (pinned) return Promise.resolve(pinned);
  const candidate = path === undefined ? configuredPath() : (path.trim() || undefined);
  const seq = ++probeSeq;
  const probe = app
    .refreshGsCapability(candidate)
    .then((answer) => (seq === probeSeq ? publish(settled(answer)) : newest()))
    .catch(() =>
      seq === probeSeq
        ? publish({ ...UNRESOLVED, pending: false, reason: GS_PROBE_FAILED })
        : newest(),
    );
  inFlight = probe;
  probe.finally(() => {
    if (inFlight === probe) inFlight = null;
  }).catch(() => {});
  return probe;
}

/** Thrown by `requireGsPath` when no usable Ghostscript is configured. The
 * REASON is the structured half; the message is the honest English backstop
 * for a surface that only renders a caught error's text. */
export class GsUnavailableError extends Error {
  readonly reason: string;

  constructor(capability: GsCapability) {
    super(GS_REQUIRED_MESSAGE);
    this.name = 'GsUnavailableError';
    this.reason = capability.reason;
  }
}

/** The one sentence, in English, for a thrown refusal. The rendered surfaces
 * use the catalog key (`panel.common.gsRequired`); this is what reaches a
 * caller that can only show `String(error)`. */
export const GS_REQUIRED_MESSAGE =
  'This feature needs a working Ghostscript, and none is available. ' +
  'Reinstall Spectra PDF, or choose a Ghostscript program in Preferences ▸ Engine.';

/**
 * The gs path for a call that cannot proceed without one.
 *
 * Every full-Ghostscript door calls this instead of reading a path: the
 * refusal is named here, once, rather than arriving as a spawn failure from
 * whichever subprocess ran first.
 */
export async function requireGsPath(): Promise<string> {
  const capability = await ensureGsCapability();
  if (!capability.available) throw new GsUnavailableError(capability);
  return capability.path;
}

/**
 * The gs path for a PARTIAL door whose gs leg is one branch of several
 * (Create PDF's PostScript sources, Export's slide format, Compare's visual
 * mode, a JBIG2 scan under a redaction). The branch itself is gated by the
 * surface; this never makes the whole operation refuse.
 *
 * The probed path when Ghostscript is usable. Otherwise the CONFIGURED path:
 * the engine searches only on `''`, so handing `''` for a Preferences path
 * that does not run would let the engine use a Ghostscript the user did not
 * name, where the configured path makes the one input that needs Ghostscript
 * refuse by that path's name. `''` only when nothing is configured.
 *
 * A pending answer means no probe reached the resolver, whose search also
 * reads the registry; the engine's own search on `''` reads only the
 * environment, the included copy and PATH. So a second probe runs before
 * `''` is handed over.
 */
export async function gsPathIfAvailable(): Promise<string> {
  let capability = await ensureGsCapability();
  if (capability.pending) capability = await ensureGsCapability();
  if (capability.available) return capability.path;
  return configuredPath() ?? '';
}

// ── Decisions the surfaces share ─────────────────────────────────────────

/**
 * Does this surface refuse right now?
 *
 * The one predicate 25 surfaces share, so "disabled" cannot mean one thing
 * in a panel and another in a dialog. Pending is NOT blocked — see
 * `GsCapability.pending`.
 */
export function gsBlocked(capability: GsCapability = current): boolean {
  return !capability.available && !capability.pending;
}

/** The catalog key explaining the state, or null when nothing is wrong.
 * Callers render it through `tChrome`; this module holds no strings that
 * reach the screen. */
export function gsStateKey(capability: GsCapability = current): string | null {
  if (capability.available || capability.pending) return null;
  switch (capability.reason) {
    case GS_NOT_EXECUTABLE:
      return 'panel.common.gsNotExecutable';
    case GS_PROBE_FAILED:
      return 'panel.common.gsProbeFailed';
    case GS_VERSION_BELOW_MINIMUM:
      return 'panel.common.gsTooOld';
    default:
      return 'panel.common.gsRequired';
  }
}

/**
 * The catalog key naming where the Ghostscript in use comes from, or null when
 * there is nothing to name.
 *
 * A configured path is the user's choice whether or not it runs. Without one,
 * an origin is named only for a copy that resolved: an unresolved answer has
 * no source, and "found on this PC" beside "not set up" would contradict it.
 */
export function gsOriginKey(configured: boolean, capability: GsCapability = current): string | null {
  if (configured) return 'panel.settings.gsChosen';
  if (!capability.available) return null;
  return capability.source === GS_SOURCE_BUNDLED
    ? 'panel.settings.gsBundled'
    : 'panel.settings.gsDiscovered';
}

// ── Launch recovery ─────────────────────────────────────────────────────

/**
 * The launch answer, after a stale configured path is recovered.
 *
 * An upgrade or uninstall removes the executable a saved path names, and the
 * saved path then refuses every Ghostscript surface by that path's name while
 * the included copy or another install still works. A configured path whose
 * probe reports `not-executable` is therefore replaced by what Preferences ▸
 * Engine "Use the default Ghostscript" stores — the empty path, which
 * resolves by discovery — and discovery is probed at once. A configured path
 * that probes usable, or that exists but refuses for another reason, is kept.
 * When discovery finds nothing, the stored path is empty, so the launch offer
 * applies exactly as it does to a copy that never had a path.
 */
export async function recoverGsCapability(): Promise<GsCapability> {
  const capability = await ensureGsCapability();
  if (pinned || capability.pending || capability.available) return capability;
  if (capability.reason !== GS_NOT_EXECUTABLE) return capability;
  const stale = configuredPath();
  if (stale === undefined || stale !== capability.path.trim()) return capability;
  saveSettings({ ...loadSettings(), gsPath: '' });
  return refreshGsCapability(undefined);
}

// ── The launch offer ────────────────────────────────────────────────────
//
// A copy with no Ghostscript anywhere gates ten features, and nothing said
// so until the user opened Preferences ▸ Engine unprompted. The offer is made
// ONCE per launch and only where resolution failed EVERYWHERE — a path the
// user chose themselves is an answer they already know about, and re-asking
// about it would be arguing with a decision rather than reporting a gap.

let launchPromptTaken = false;

/**
 * Should the launch offer open?
 *
 * False while pending — a launch must not flash a question the landing probe
 * is about to withdraw. False once taken, so a remount cannot ask twice.
 */
export function gsNeedsLaunchPrompt(capability: GsCapability = current): boolean {
  if (!gsBlocked(capability)) return false;
  if (loadSettings().gsPath.trim() !== '') return false;
  return loadSettings().promptGhostscriptOnLaunch;
}

/**
 * Claim the one offer this launch gets. True exactly once, for the caller
 * that may open the dialog; every later caller gets false.
 */
export function takeGsLaunchPrompt(capability: GsCapability = current): boolean {
  if (launchPromptTaken) return false;
  if (!gsNeedsLaunchPrompt(capability)) return false;
  launchPromptTaken = true;
  return true;
}

/** Persist the dialog's "Don't ask again". */
export function suppressGsLaunchPrompt(): void {
  saveSettings({ ...loadSettings(), promptGhostscriptOnLaunch: false });
}

// ── The set-up affordance ────────────────────────────────────────────────
//
// The module-level slot idiom the command context uses: App registers the
// opener while it is mounted, and every disabled surface calls one function
// rather than each holding its own route into Preferences.

type SetupOpener = () => void;
let setupOpener: SetupOpener | null = null;

export function registerGsSetupOpener(opener: SetupOpener | null): void {
  setupOpener = opener;
}

/** Open Preferences ▸ Engine. A no-op before App mounts, which is not
 * reachable from a rendered control. */
export function openGsSetup(): void {
  setupOpener?.();
}

/**
 * Test seam: hold this answer for the session, whatever the machine has.
 *
 * The end-to-end suite has to walk the absent surfaces with a working
 * Ghostscript beside the binary, and there is no way to arrange the absence
 * from outside: the included copy resolves before the registry and PATH are
 * read, so only deleting files from the build would remove it, and no suite
 * may do that. A pinned answer is therefore the seam, and it sits at the same
 * place `setTabOrderChannel` does: the module the shipped code already reads,
 * reached only from the harness, which exists only in a `VITE_E2E` build.
 *
 * Pinning wins over both probe paths, so a surface's own `refresh` cannot
 * lift it. `null` unpins and leaves the session UNRESOLVED — the next ask
 * probes for real, which is how a spec proves that a Ghostscript that starts
 * resolving lights the surfaces up without a restart.
 */
export function pinGsCapability(answer: BridgeAnswer | null): GsCapability {
  // A resolver call started before the pin must not publish over it when it
  // eventually settles. In particular, the E2E absent-capability seam can be
  // reached while the launch probe is still in flight.
  probeSeq++;
  inFlight = null;
  if (answer === null) {
    pinned = null;
    return publish(UNRESOLVED);
  }
  pinned = settled(answer);
  return publish(pinned);
}

/** Test seam: forget the session's answer and its subscribers. */
export function resetGsCapability(): void {
  current = UNRESOLVED;
  inFlight = null;
  pinned = null;
  listeners.clear();
  setupOpener = null;
  launchPromptTaken = false;
}
