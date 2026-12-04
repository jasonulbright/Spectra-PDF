// The renderer's ONE Ghostscript answer (lib/gs-capability), and the
// decisions the 25 gs-bearing surfaces take from it.
//
// Three resolvers used to answer this question independently and each
// returned a PATH — a string a spawn can fail on rather than an answer a
// surface can render. What is tested here is the collapse: one probe per
// session, one refusal, one live answer.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../src/renderer/lib/tauri-bridge', () => ({
  app: { gsCapability: vi.fn(), refreshGsCapability: vi.fn() },
}));

import { app } from '../src/renderer/lib/tauri-bridge';
import {
  GS_NOT_CONFIGURED,
  GS_NOT_EXECUTABLE,
  GS_PROBE_FAILED,
  GS_SOURCE_BUNDLED,
  GS_SOURCE_REGISTRY,
  GS_UNRESOLVED,
  GS_VERSION_BELOW_MINIMUM,
  GsUnavailableError,
  ensureGsCapability,
  gsBlocked,
  gsCapability,
  gsOriginKey,
  gsPathIfAvailable,
  pinGsCapability,
  gsStateKey,
  openGsSetup,
  refreshGsCapability,
  registerGsSetupOpener,
  gsNeedsLaunchPrompt,
  recoverGsCapability,
  requireGsPath,
  resetGsCapability,
  suppressGsLaunchPrompt,
  takeGsLaunchPrompt,
  subscribeGsCapability,
} from '../src/renderer/lib/gs-capability';

const probe = vi.mocked(app.gsCapability);
const reprobe = vi.mocked(app.refreshGsCapability);

const ready = {
  available: true,
  path: 'C:\\Program Files\\gs\\gs10.07.1\\bin\\gswin64c.exe',
  version: '10.07.1',
  reason: '',
  detail: '',
};
const absent = { available: false, path: '', version: '', reason: GS_NOT_CONFIGURED, detail: '' };

const store = new Map<string, string>();
beforeEach(() => {
  store.clear();
  vi.stubGlobal('localStorage', {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => store.set(k, v),
    removeItem: (k: string) => store.delete(k),
  });
  resetGsCapability();
  probe.mockReset();
  reprobe.mockReset();
});
afterEach(() => vi.unstubAllGlobals());

describe('a slow earlier probe', () => {
  it('does not overwrite the answer of a refresh that started after it', async () => {
    let finishSlow: (v: typeof absent) => void = () => {};
    probe.mockReturnValue(new Promise((resolve) => (finishSlow = resolve)));
    reprobe.mockResolvedValue(ready);

    const slow = ensureGsCapability();
    await refreshGsCapability();
    expect(gsCapability().available).toBe(true);

    finishSlow(absent);
    await slow;
    expect(gsCapability().available).toBe(true);
    expect(gsCapability().path).toBe(ready.path);
  });

  it('does not overwrite a pinned answer when an earlier probe settles', async () => {
    let finishProbe: (v: typeof ready) => void = () => {};
    probe.mockReturnValue(new Promise((resolve) => (finishProbe = resolve)));

    const slow = ensureGsCapability();
    pinGsCapability(absent);
    expect(gsCapability().available).toBe(false);
    expect(gsCapability().reason).toBe(GS_NOT_CONFIGURED);

    finishProbe(ready);
    await slow;
    expect(gsCapability().available).toBe(false);
    expect(gsCapability().reason).toBe(GS_NOT_CONFIGURED);
  });
});

describe('the session answer', () => {
  it('starts UNRESOLVED, and unresolved is not a refusal', () => {
    // A surface disabled on a pending answer flashes disabled on every
    // launch and then ungrays — so pending must not read as absent.
    expect(gsCapability().pending).toBe(true);
    expect(gsCapability().reason).toBe(GS_UNRESOLVED);
    expect(gsBlocked()).toBe(false);
    expect(gsStateKey()).toBeNull();
  });

  it('probes ONCE for a whole session, however many surfaces ask', async () => {
    probe.mockResolvedValue(ready);
    const answers = await Promise.all([
      ensureGsCapability(),
      ensureGsCapability(),
      ensureGsCapability(),
    ]);
    expect(probe).toHaveBeenCalledTimes(1);
    for (const a of answers) expect(a.available).toBe(true);
    expect(await ensureGsCapability()).toBe(gsCapability()); // settled: no IPC
    expect(probe).toHaveBeenCalledTimes(1);
  });

  it('RETRIES after a failed probe rather than caching the failure', async () => {
    // The fixed regression this inherits: one early IPC hiccup used to leave
    // a permanently rejected promise that killed every gs feature for the
    // rest of the session.
    probe.mockRejectedValueOnce(new Error('ipc died'));
    expect((await ensureGsCapability()).pending).toBe(true);
    probe.mockResolvedValueOnce(ready);
    expect((await ensureGsCapability()).available).toBe(true);
    expect(probe).toHaveBeenCalledTimes(2);
  });

  it('asks about the CONFIGURED path, and about discovery when there is none', async () => {
    probe.mockResolvedValue(ready);
    await ensureGsCapability();
    // Nothing configured asks for the default; the resolver, not the
    // renderer, decides between the included copy and discovery.
    expect(probe).toHaveBeenLastCalledWith(undefined);

    resetGsCapability();
    store.set('spectra-settings', JSON.stringify({ gsPath: 'D:\\gs\\gswin64c.exe' }));
    await ensureGsCapability();
    expect(probe).toHaveBeenLastCalledWith('D:\\gs\\gswin64c.exe');
  });
});

describe('where the answer came from', () => {
  const bundled = {
    ...ready,
    path: 'C:\\Program Files\\Spectra PDF\\ghostscript\\gswin64c.exe',
    version: '10.08.0',
    source: GS_SOURCE_BUNDLED,
  };

  it('passes the resolver source through a first probe', async () => {
    probe.mockResolvedValue(bundled);
    expect((await ensureGsCapability()).source).toBe(GS_SOURCE_BUNDLED);
  });

  it('passes it through a refresh', async () => {
    reprobe.mockResolvedValue({ ...ready, source: GS_SOURCE_REGISTRY });
    expect((await refreshGsCapability()).source).toBe(GS_SOURCE_REGISTRY);
    expect(gsCapability().source).toBe(GS_SOURCE_REGISTRY);
  });

  it('reads a missing or malformed field as no source', async () => {
    probe.mockResolvedValue(ready);
    expect((await ensureGsCapability()).source).toBe('');
    resetGsCapability();
    probe.mockResolvedValue({ ...ready, source: 7 as unknown as string });
    expect((await ensureGsCapability()).source).toBe('');
  });

  it('starts with no source while pending, and a failed refresh carries none', async () => {
    expect(gsCapability().source).toBe('');
    reprobe.mockRejectedValue(new Error('no'));
    expect((await refreshGsCapability('X:\\nothing.exe')).source).toBe('');
  });

  it('keeps the source of a pinned answer', () => {
    expect(pinGsCapability(bundled).source).toBe(GS_SOURCE_BUNDLED);
    expect(pinGsCapability({ ...absent }).source).toBe('');
  });

  it('names the origin: chosen, included, or found', () => {
    const settle = (answer: object) => pinGsCapability(answer as typeof ready);
    expect(gsOriginKey(false, settle(bundled))).toBe('panel.settings.gsBundled');
    expect(gsOriginKey(false, settle({ ...ready, source: GS_SOURCE_REGISTRY }))).toBe(
      'panel.settings.gsDiscovered',
    );
    expect(gsOriginKey(false, settle(ready))).toBe('panel.settings.gsDiscovered');
    // A chosen path is named as chosen whether or not it runs.
    expect(gsOriginKey(true, settle(bundled))).toBe('panel.settings.gsChosen');
    expect(gsOriginKey(true, settle({ ...absent, reason: GS_NOT_EXECUTABLE }))).toBe(
      'panel.settings.gsChosen',
    );
  });

  it('names no origin when nothing resolved', () => {
    expect(gsOriginKey(false, pinGsCapability(absent))).toBeNull();
    expect(gsOriginKey(false, pinGsCapability({ ...absent, reason: GS_PROBE_FAILED }))).toBeNull();
  });
});

describe('the refusal', () => {
  it('requireGsPath throws a NAMED refusal carrying the reason', async () => {
    probe.mockResolvedValue({ ...absent, reason: GS_NOT_EXECUTABLE });
    await expect(requireGsPath()).rejects.toBeInstanceOf(GsUnavailableError);
    await requireGsPath().catch((e: GsUnavailableError) => {
      expect(e.reason).toBe(GS_NOT_EXECUTABLE);
      expect(e.message).toContain('Ghostscript');
    });
  });

  it('requireGsPath returns the PROBED path when there is one', async () => {
    probe.mockResolvedValue(ready);
    expect(await requireGsPath()).toBe(ready.path);
  });

  it("gsPathIfAvailable is '' rather than a throw — the PARTIAL doors", async () => {
    // Create PDF's images, Compare's text mode, Preflight's structural
    // checks: the operation runs, and only its gs leg is refused.
    probe.mockResolvedValue(absent);
    expect(await gsPathIfAvailable()).toBe('');
    resetGsCapability();
    probe.mockResolvedValue(ready);
    expect(await gsPathIfAvailable()).toBe(ready.path);
  });

  it('names each failure state with its OWN key', async () => {
    const key = async (reason: string): Promise<string | null> => {
      resetGsCapability();
      probe.mockResolvedValue({ ...absent, reason });
      return gsStateKey(await ensureGsCapability());
    };
    expect(await key(GS_NOT_CONFIGURED)).toBe('panel.common.gsRequired');
    expect(await key(GS_NOT_EXECUTABLE)).toBe('panel.common.gsNotExecutable');
    expect(await key(GS_PROBE_FAILED)).toBe('panel.common.gsProbeFailed');
    expect(await key(GS_VERSION_BELOW_MINIMUM)).toBe('panel.common.gsTooOld');
  });

  it('blocks only a SETTLED absence', async () => {
    probe.mockResolvedValue(absent);
    await ensureGsCapability();
    expect(gsBlocked()).toBe(true);
    expect(gsStateKey()).toBe('panel.common.gsRequired');
  });
});

// A configured path is the whole answer: the engine searches only on '', so a
// partial door that handed '' for a Preferences path that does not run would
// let the engine decode with a Ghostscript the user never named.
describe('a partial door and the configured path', () => {
  const chosen = 'D:\\gs\\bin\\gswin64c.exe';
  const configure = (gsPath: string) =>
    store.set('spectra-settings', JSON.stringify({ gsPath }));

  it('hands the engine a configured path that does not resolve', async () => {
    configure(chosen);
    for (const reason of [GS_NOT_EXECUTABLE, GS_PROBE_FAILED, GS_VERSION_BELOW_MINIMUM]) {
      resetGsCapability();
      probe.mockResolvedValue({ ...absent, reason, path: chosen });
      expect(await gsPathIfAvailable()).toBe(chosen);
    }
    expect(probe).toHaveBeenLastCalledWith(chosen);
  });

  it('hands it trimmed, the way the probe was asked', async () => {
    configure(`  ${chosen}  `);
    probe.mockResolvedValue({ ...absent, reason: GS_NOT_EXECUTABLE, path: chosen });
    expect(await gsPathIfAvailable()).toBe(chosen);
  });

  it('still refuses a FULL door on that path, by the probe reason', async () => {
    configure(chosen);
    probe.mockResolvedValue({ ...absent, reason: GS_NOT_EXECUTABLE, path: chosen });
    await expect(requireGsPath()).rejects.toMatchObject({ reason: GS_NOT_EXECUTABLE });
  });

  it("hands '' when nothing is configured, even past a failing discovered candidate", async () => {
    probe.mockResolvedValue({
      ...absent,
      reason: GS_VERSION_BELOW_MINIMUM,
      path: 'C:\\Program Files\\gs\\gs9.50\\bin\\gswin64c.exe',
      version: '9.50',
    });
    expect(await gsPathIfAvailable()).toBe('');
  });

  it("reads a blank setting as nothing configured", async () => {
    configure('   ');
    probe.mockResolvedValue(absent);
    expect(await gsPathIfAvailable()).toBe('');
    expect(probe).toHaveBeenLastCalledWith(undefined);
  });

  it('hands the PROBED path when the configured one resolves', async () => {
    // A bare name resolves through PATH; the engine gets what was probed.
    configure('gswin64c');
    probe.mockResolvedValue(ready);
    expect(await gsPathIfAvailable()).toBe(ready.path);
  });

  it('hands the configured path while no probe has landed', async () => {
    configure(chosen);
    probe.mockRejectedValue(new Error('ipc died'));
    expect(await gsPathIfAvailable()).toBe(chosen);
    store.clear();
    resetGsCapability();
    expect(await gsPathIfAvailable()).toBe('');
  });

  it('probes again before handing the engine its narrower search', async () => {
    // Nothing configured, and the first probe never reached the resolver.
    // The resolver's discovery reads the registry; the engine's on '' does
    // not, so a registry-only install is found only through a second probe.
    const registered = { ...ready, path: 'C:\\Program Files\\gs\\gs10.08.0\\bin\\gswin64c.exe' };
    probe.mockRejectedValueOnce(new Error('ipc hiccup')).mockResolvedValueOnce(registered);
    expect(await gsPathIfAvailable()).toBe(registered.path);
    expect(probe).toHaveBeenCalledTimes(2);
  });

  it('asks once when the first probe lands', async () => {
    probe.mockResolvedValue(absent);
    expect(await gsPathIfAvailable()).toBe('');
    expect(probe).toHaveBeenCalledTimes(1);
  });
});

describe('the answer is LIVE', () => {
  it('a refresh publishes to every subscriber — no restart', async () => {
    probe.mockResolvedValue(absent);
    await ensureGsCapability();
    expect(gsBlocked()).toBe(true);

    const seen: boolean[] = [];
    const stop = subscribeGsCapability(() => seen.push(gsCapability().available));
    reprobe.mockResolvedValue(ready);
    // Installing Ghostscript and pointing the setting at it lights the
    // disabled surfaces up in place.
    await refreshGsCapability(ready.path);
    expect(seen).toEqual([true]);
    expect(gsBlocked()).toBe(false);
    expect(gsCapability().version).toBe('10.07.1');

    stop();
    reprobe.mockResolvedValue(absent);
    await refreshGsCapability('');
    expect(seen).toEqual([true]); // unsubscribed
    expect(gsBlocked()).toBe(true); // ...and it can go BACK
  });

  it('a refresh with no argument re-reads the configured path', async () => {
    store.set('spectra-settings', JSON.stringify({ gsPath: 'E:\\gs.exe' }));
    reprobe.mockResolvedValue(ready);
    await refreshGsCapability();
    expect(reprobe).toHaveBeenLastCalledWith('E:\\gs.exe');
  });

  it('a refresh whose IPC fails reports a probe failure, not a pending answer', async () => {
    reprobe.mockRejectedValue(new Error('no'));
    const answer = await refreshGsCapability('X:\\nothing.exe');
    expect(answer.pending).toBe(false);
    expect(answer.reason).toBe(GS_PROBE_FAILED);
  });
});

describe('the set-up affordance', () => {
  it('routes every disabled surface to the ONE opener App registers', () => {
    const open = vi.fn();
    registerGsSetupOpener(open);
    openGsSetup();
    expect(open).toHaveBeenCalledTimes(1);
    registerGsSetupOpener(null);
    openGsSetup(); // an unmounted App is a no-op, never a throw
    expect(open).toHaveBeenCalledTimes(1);
  });
});

// The launch offer. A copy with no Ghostscript anywhere is told once — and
// only where resolution failed EVERYWHERE, because a path the user chose
// themselves is an answer they already know about.
describe('the launch offer', () => {
  const settle = async (answer: typeof absent) => {
    probe.mockResolvedValue(answer);
    return ensureGsCapability();
  };

  it('offers once, and never again in the same session', async () => {
    const capability = await settle(absent);
    expect(gsNeedsLaunchPrompt(capability)).toBe(true);
    expect(takeGsLaunchPrompt(capability)).toBe(true);
    expect(takeGsLaunchPrompt(capability)).toBe(false);
  });

  it('says nothing while the probe is still pending', () => {
    expect(gsCapability().pending).toBe(true);
    expect(gsNeedsLaunchPrompt()).toBe(false);
    expect(takeGsLaunchPrompt()).toBe(false);
  });

  it('says nothing when Ghostscript is usable', async () => {
    probe.mockResolvedValue(ready);
    const capability = await ensureGsCapability();
    expect(gsNeedsLaunchPrompt(capability)).toBe(false);
    expect(takeGsLaunchPrompt(capability)).toBe(false);
  });

  it('says nothing about a path the user chose themselves', async () => {
    const chosen = 'C:\\gs\\gswin64c.exe';
    store.set('spectra-settings', JSON.stringify({ gsPath: chosen }));
    const capability = await settle({
      ...absent,
      reason: GS_NOT_EXECUTABLE,
      path: chosen,
    });
    expect(gsBlocked(capability)).toBe(true);
    expect(gsNeedsLaunchPrompt(capability)).toBe(false);
  });

  it('“Don’t ask again” persists, and is honoured at the next launch', async () => {
    const capability = await settle(absent);
    suppressGsLaunchPrompt();
    expect(JSON.parse(store.get('spectra-settings') ?? '{}').promptGhostscriptOnLaunch).toBe(false);
    // A fresh session reading the same stored settings.
    resetGsCapability();
    expect(gsNeedsLaunchPrompt(capability)).toBe(false);
    expect(takeGsLaunchPrompt(capability)).toBe(false);
  });
});

describe('launch recovery of a stale configured path', () => {
  const stale = 'C:\\old\\gs\\bin\\gswin64c.exe';
  const configure = (gsPath: string) =>
    store.set('spectra-settings', JSON.stringify({ gsPath }));
  const storedPath = () => JSON.parse(store.get('spectra-settings') ?? '{}').gsPath;
  const missing = { available: false, path: stale, version: '', reason: GS_NOT_EXECUTABLE, detail: '' };

  it('adopts a discovered install when the saved executable is gone', async () => {
    configure(stale);
    probe.mockResolvedValue(missing);
    reprobe.mockResolvedValue(ready);
    const answer = await recoverGsCapability();
    expect(probe).toHaveBeenCalledWith(stale);
    expect(reprobe).toHaveBeenCalledWith(undefined);
    expect(answer.available).toBe(true);
    expect(gsCapability().path).toBe(ready.path);
    expect(storedPath()).toBe('');
    expect(takeGsLaunchPrompt(answer)).toBe(false);
  });

  it('falls into the launch offer when discovery finds nothing', async () => {
    configure(stale);
    probe.mockResolvedValue(missing);
    reprobe.mockResolvedValue(absent);
    const answer = await recoverGsCapability();
    expect(storedPath()).toBe('');
    expect(gsBlocked(answer)).toBe(true);
    expect(takeGsLaunchPrompt(answer)).toBe(true);
  });

  it('keeps a saved path that still works', async () => {
    configure(ready.path);
    probe.mockResolvedValue(ready);
    const answer = await recoverGsCapability();
    expect(answer.available).toBe(true);
    expect(reprobe).not.toHaveBeenCalled();
    expect(storedPath()).toBe(ready.path);
  });

  it('keeps a saved path that exists but refuses for another reason', async () => {
    configure(stale);
    probe.mockResolvedValue({ ...missing, reason: GS_VERSION_BELOW_MINIMUM });
    await recoverGsCapability();
    expect(reprobe).not.toHaveBeenCalled();
    expect(storedPath()).toBe(stale);
  });

  it('does nothing when no path is configured', async () => {
    probe.mockResolvedValue(absent);
    await recoverGsCapability();
    expect(reprobe).not.toHaveBeenCalled();
  });
});
