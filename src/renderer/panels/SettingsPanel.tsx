import React, { useState, useEffect, useCallback, useRef } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  app,
  audiveris,
  batch,
  dialog,
  shellMenu,
  virtualPrinter,
  type GsAnswer,
  type ShellMenuStatus,
  type VirtualPrinterStatus,
} from '../lib/tauri-bridge';
import { contractCall, explorerMenuView } from '../lib/shell-action';
import { GS_NOT_GHOSTSCRIPT_NAME, gsBlocked, gsOriginKey, gsStateKey, refreshGsCapability } from '../lib/gs-capability';
import { GsRequiredNotice } from '../components/GsRequiredNotice';
import { useGsCapability } from '../hooks/useGsCapability';
import { useAudiverisStatus } from '../hooks/useAudiverisStatus';
import {
  AUDIVERIS_MINIMUM_VERSION,
  AUDIVERIS_NOT_AUDIVERIS_NAME,
  audiverisOriginKey,
  audiverisReady,
  audiverisStateKey,
  recheckAudiverisStatus,
  setAudiverisPath,
  takeAudiverisFocusRequest,
} from '../lib/audiveris-status';
import { deriveAccentVars, type ThemeName } from '../lib/accent';
import { hostOs, platformCapability } from '../lib/platform-capabilities';
import { preferenceAvailable } from '../commands/platform';
import { StatusBar } from '../components/StatusBar';
import { commitViewZoomPercentDraft, loadSettings, saveSettings, type Settings } from '../lib/app-settings';
import {
  LAYOUT_MODES,
  READING_ZOOM_PERCENT_MAX,
  READING_ZOOM_PERCENT_MIN,
  SCROLL_MODES,
  type ZoomMode,
} from '../lib/reading-view-types';
import { clampSnapshotDpi, MAX_SNAPSHOT_DPI, MIN_SNAPSHOT_DPI } from '../lib/snapshot-image';
import { useFieldScriptsAllowed } from '../hooks/useFieldScriptsAllowed';
import { useTranslation } from 'react-i18next';
import { formattingLocale, tChrome, tOcrLanguage, setAppLanguage, SHIPPED_LOCALES, LOCALE_NATIVE_NAMES } from '../i18n';
import { OCR_LANGUAGES } from '../ocr/languages';
import { AUTO_OCR_LANGUAGE } from '../ocr/language-selection';
import type { PanelKey } from '../i18n-panels';
import { jobReportLine } from '../lib/virtual-printer-report';
import { useUpdateStatus } from '../hooks/useUpdateStatus';
// Re-exported for the ~6 existing panel consumers; the implementation is the
// leaf module (the keymap reads it too — see lib/app-settings.ts).
export { getSettings } from '../lib/app-settings';


function getSystemTheme(): string {
  return window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
}


// Ghostscript resolution used to live here — a module-level probe at import
// plus `ensureGsPath()`, which returned a PATH and wrote the bundled one into
// the settings whether or not anything was there. The answer is a CAPABILITY
// now, it is produced by the leaf `lib/gs-capability`, and no path is ever
// written without a passing probe. This panel is one of its consumers, not
// its owner.


/**
 * Theme application is a GENERATION, not a sequence of independent writes.
 *
 * Three asynchronous things used to race here: the window `setTheme` IPC (the
 * System branch stamped `data-theme` only inside its `.then()`, frames after
 * the user asked), the accent read, and the focus-change re-read — none of
 * them carrying which theme they were issued for. Whichever callback landed
 * last won, so a live swap could leave the shell stamped for one theme and
 * the accent derived for another, intermittently and only on some
 * transitions. Every apply now takes a token; a callback that arrives after
 * a newer apply is DROPPED rather than allowed to write stale state.
 */
let themeGeneration = 0;

/** The last accent the OS gave us. Kept so a re-derivation on theme change
 * needs no IPC (the shell must never lag the attribute), and so a read that
 * fails or returns nothing leaves the previous palette intact instead of a
 * half-set one — a partial set is how surfaces end up on different blues. */
let lastAccentHex: string | null = null;

/** The shell a stored setting resolves to. 'system' follows the OS; the three
 * explicit themes are themselves. */
function effectiveTheme(setting: string): ThemeName {
  if (setting === 'light' || setting === 'dark' || setting === 'high-contrast') return setting;
  return getSystemTheme() === 'light' ? 'light' : 'dark';
}

/** The shell currently stamped — the attribute IS the mechanism, so it is
 * also the authority on which theme a derivation must target. */
function stampedTheme(): ThemeName {
  const attr = document.documentElement.getAttribute('data-theme');
  return attr === 'light' || attr === 'high-contrast' ? attr : 'dark';
}

/** Apply the theme to the document root and window title bar. */
export function applyTheme(theme?: string): void {
  const setting = theme ?? loadSettings().theme;
  const generation = ++themeGeneration;
  const effective = effectiveTheme(setting);

  // Stamp SYNCHRONOUSLY, in every branch. The attribute is what the shell CSS
  // keys on; making it wait on an IPC round-trip showed the outgoing theme
  // until the round-trip finished.
  stampTheme(effective, generation);

  // The window/title-bar theme follows; System resets it to the OS default and
  // re-reads matchMedia afterwards, because WebView2 can report the old value
  // until tao's set_theme has landed.
  getCurrentWindow()
    .setTheme(setting === 'system' ? null : effective === 'light' ? 'light' : 'dark')
    .then(() => {
      if (setting === 'system') stampTheme(effectiveTheme('system'), generation);
    })
    .catch(() => {});

  applyAccentColor(generation);
}

/** Stamp the shell and re-derive the accent for it, in that order — the
 * variables are a function of the theme, so they can never be applied for a
 * theme that is not the one on screen. No-op once superseded. */
function stampTheme(effective: ThemeName, generation: number): void {
  if (generation !== themeGeneration) return;
  document.documentElement.setAttribute('data-theme', effective);
  if (lastAccentHex) applyAccentVars(lastAccentHex, effective);
}

/**
 * Read the Windows accent and apply it for whatever theme is stamped.
 *
 * The product uses one accent in every theme. What is
 * theme-dependent is the DERIVATION, not the source: see lib/accent.ts. The
 * CSS tables carry the Windows-default blue when the read fails, so nothing
 * ever needs clearing.
 */
function applyAccentColor(generation: number): void {
  if (!platformCapability('accentColor')) return;
  app.getSystemAccentColor().then((hex) => {
    if (generation !== themeGeneration) return; // a newer theme owns the shell
    if (!hex) return; // keep the last good palette rather than a partial one
    lastAccentHex = hex;
    applyAccentVars(hex, stampedTheme());
  }).catch(() => {});
}

/** The theme the variables currently on :root were derived for. */
let derivedForTheme: ThemeName | null = null;

/** The ONE writer of the accent custom properties. */
function applyAccentVars(hex: string, theme: ThemeName): void {
  const vars = deriveAccentVars(hex, theme);
  if (!vars) return;
  const root = document.documentElement;
  root.style.setProperty('--accent', vars.accent);
  root.style.setProperty('--accent-hover', vars.hover);
  root.style.setProperty('--accent-muted', vars.muted);
  root.style.setProperty('--accent-subtle', vars.subtle);
  root.style.setProperty('--accent-fg', vars.fg);
  root.style.setProperty('--accent-text', vars.text);
  derivedForTheme = theme;
}

// Apply theme immediately on module load
applyTheme();

/**
 * `data-theme` IS the mechanism — so anything that writes it gets a matching
 * accent, not just applyTheme. theme-boot stamps it before this module loads,
 * and the e2e surface walk stamps it directly on purpose; without this, both
 * would render a shell whose accent was derived for a different one. Keying
 * the derivation off the attribute rather than off the call site is what makes
 * "the variables are a function of the stamped theme" an invariant instead of
 * a convention. Writing style properties never re-triggers this.
 */
new MutationObserver(() => {
  const theme = stampedTheme();
  if (theme === derivedForTheme || !lastAccentHex) return;
  applyAccentVars(lastAccentHex, theme);
}).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });

// Re-apply when system theme changes (only matters when theme === 'system')
window.matchMedia('(prefers-color-scheme: light)').addEventListener('change', () => {
  if (loadSettings().theme === 'system') applyTheme('system');
});

// Re-read accent color when app regains focus (user may have changed it in
// Windows Settings). Every theme consumes it — the one-accent rule. It rides
// the CURRENT generation, so a read still in flight when the theme changes is
// dropped by the newer apply instead of landing on the wrong shell.
getCurrentWindow().onFocusChanged(({ payload: focused }) => {
  if (focused) applyAccentColor(themeGeneration);
});

/**
 * Whether the OS is forcing its own palette on the window.
 *
 * The theme setting keeps its stored value while this is true — a transient OS
 * state must not overwrite a standing preference, and switching would change
 * nothing on screen because every colour in either theme is being replaced
 * anyway. What changes is that the picker says so.
 */
function useForcedColors(): boolean {
  const [forced, setForced] = useState(
    () => window.matchMedia('(forced-colors: active)').matches,
  );
  useEffect(() => {
    const mq = window.matchMedia('(forced-colors: active)');
    const onChange = () => setForced(mq.matches);
    mq.addEventListener('change', onChange);
    onChange();
    return () => mq.removeEventListener('change', onChange);
  }, []);
  return forced;
}

/**
 * Preferences ▸ Engine ▸ Ghostscript — the one surface that changes which
 * Ghostscript the app uses.
 *
 * The empty setting resolves the default: the included copy, else an install
 * discovery finds. A chosen path outranks it and is the whole answer, so a
 * path is only ever stored here after it PROBES usable, and a candidate that
 * fails is reported without disturbing the copy the app is currently using.
 */
function GhostscriptSection(): React.ReactElement {
  useTranslation();
  const capability = useGsCapability();
  const [configured, setConfigured] = useState(() => loadSettings().gsPath);
  const [candidate, setCandidate] = useState<GsAnswer | null>(null);
  const [promptOnLaunch, setPromptOnLaunch] = useState(() => loadSettings().promptGhostscriptOnLaunch);
  const [checking, setChecking] = useState(false);

  // A candidate is probed through the bridge rather than the shared store:
  // publishing a failed candidate would mark the whole app gs-less while a
  // working install is still configured.
  const adopt = useCallback(async (path: string | undefined) => {
    setChecking(true);
    try {
      if (path !== undefined) {
        const answer = await app.refreshGsCapability(path);
        if (!answer.available) {
          setCandidate(answer);
          return;
        }
      }
      const next = { ...loadSettings(), gsPath: path ?? '' };
      saveSettings(next);
      setConfigured(next.gsPath);
      setCandidate(null);
      await refreshGsCapability(next.gsPath || undefined);
    } catch {
      setCandidate({ available: false, path: path ?? '', version: '', reason: 'probe-failed', detail: '' });
    } finally {
      setChecking(false);
    }
  }, []);

  const recheck = useCallback(async () => {
    setChecking(true);
    setCandidate(null);
    try {
      await refreshGsCapability(loadSettings().gsPath || undefined);
    } finally {
      setChecking(false);
    }
  }, []);

  const browse = useCallback(() => {
    void dialog.pickAnyFile().then((picked) => {
      if (picked) void adopt(picked);
    });
  }, [adopt]);

  const shown = candidate ?? capability;
  const failureKey = candidate
    ? (gsStateKey({ ...candidate, source: '', pending: false }) as PanelKey | null)
    : (gsStateKey(capability) as PanelKey | null);
  const originKey = gsOriginKey(configured !== '', capability) as PanelKey | null;

  return (
    <div data-testid="prefs-gs">
      <label className="block text-sm text-neutral-400 mb-2">{tChrome('panel.settings.gsEngine')}</label>
      <div className="px-3 py-2 bg-neutral-800 border border-neutral-700 rounded text-sm flex flex-col gap-1">
        <div className="flex items-center gap-2">
          <span
            className={
              'px-2 py-0.5 rounded text-xs font-medium ' +
              (capability.available ? 'bg-green-800 text-green-100' : 'bg-neutral-700 text-neutral-300')
            }
            data-testid="prefs-gs-status"
            data-gs-available={capability.available ? 'yes' : 'no'}
          >
            {tChrome(capability.available ? 'panel.settings.gsStatusReady' : 'panel.settings.gsStatusMissing')}
          </span>
          {capability.available && (
            <span className="text-xs text-neutral-400">
              {tChrome('panel.settings.version', { version: capability.version })}
            </span>
          )}
          {originKey && (
            <span className="text-xs text-neutral-500" data-testid="prefs-gs-origin">
              {tChrome(originKey)}
            </span>
          )}
        </div>
        <div className="flex gap-2 text-xs text-neutral-400">
          <span className="shrink-0">{tChrome('panel.settings.gsPathLabel')}</span>
          <span className="break-all ltr-notation" data-testid="prefs-gs-path">
            {configured || capability.path || tChrome('panel.settings.gsNonePath')}
          </span>
        </div>
        {failureKey && (
          <span className="text-xs text-amber-300" data-testid="prefs-gs-problem">
            {tChrome(failureKey)}
          </span>
        )}
        {!shown.available && shown.detail !== '' && (
          <span className="text-xs text-neutral-500 break-all">
            {shown.detail === GS_NOT_GHOSTSCRIPT_NAME
              ? tChrome('panel.settings.gsNotGhostscriptName')
              : tChrome('panel.settings.gsDetail', { detail: shown.detail })}
          </span>
        )}
      </div>
      <div className="flex gap-2 mt-2">
        <button
          type="button"
          onClick={browse}
          disabled={checking}
          data-testid="prefs-gs-browse"
          className="px-3 py-1.5 rounded text-xs font-medium bg-neutral-700 hover:bg-neutral-600 text-neutral-200 disabled:opacity-60"
        >
          {tChrome('panel.settings.gsBrowse')}
        </button>
        {configured !== '' && (
          <button
            type="button"
            onClick={() => void adopt(undefined)}
            disabled={checking}
            data-testid="prefs-gs-clear"
            className="px-3 py-1.5 rounded text-xs font-medium bg-neutral-700 hover:bg-neutral-600 text-neutral-200 disabled:opacity-60"
          >
            {tChrome('panel.settings.gsUseDiscovered')}
          </button>
        )}
        <button
          type="button"
          onClick={() => void recheck()}
          disabled={checking}
          data-testid="prefs-gs-recheck"
          className="px-3 py-1.5 rounded text-xs font-medium bg-neutral-700 hover:bg-neutral-600 text-neutral-200 disabled:opacity-60"
        >
          {tChrome(checking ? 'panel.settings.gsChecking' : 'panel.settings.gsRecheck')}
        </button>
      </div>
      <label className="flex items-center gap-2 cursor-default mt-3">
        <input
          type="checkbox"
          data-testid="prefs-gs-prompt"
          checked={promptOnLaunch}
          onChange={() => {
            const next = !promptOnLaunch;
            saveSettings({ ...loadSettings(), promptGhostscriptOnLaunch: next });
            setPromptOnLaunch(next);
          }}
          className="rounded bg-neutral-800 border-neutral-700"
        />
        <span className="text-sm text-neutral-400">{tChrome('panel.settings.gsPromptOnLaunch')}</span>
      </label>
      <p className="text-xs text-neutral-500 mt-1.5">{tChrome('panel.settings.gsPromptOnLaunchHint')}</p>
      <p className="text-xs text-neutral-500 mt-2">{tChrome('panel.settings.gsUsedFor')}</p>
      <p className="text-xs text-neutral-500 mt-1">{tChrome('panel.settings.gsWhereToGet')}</p>
      <p className="text-xs text-neutral-500 mt-1">{tChrome('panel.settings.gsLicense')}</p>
    </div>
  );
}

/**
 * Preferences ▸ Engine ▸ Audiveris. Spectra PDF ships no copy: the section
 * names the program, shows what Rust resolved, and lets the user choose one.
 * The chosen path is stored in Rust and stays the whole answer, even when it
 * fails, until the user changes it.
 */
function AudiverisSection(): React.ReactElement {
  useTranslation();
  const status = useAudiverisStatus();
  const [checking, setChecking] = useState(false);
  const section = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (takeAudiverisFocusRequest()) {
      section.current?.scrollIntoView({ block: 'start' });
      section.current?.focus();
    }
  }, []);

  const apply = useCallback(async (change: () => Promise<unknown>) => {
    setChecking(true);
    try {
      await change();
    } catch {
      await recheckAudiverisStatus();
    } finally {
      setChecking(false);
    }
  }, []);

  const browse = useCallback(() => {
    void dialog.pickAnyFile().then((picked) => {
      if (picked) void apply(() => setAudiverisPath(picked));
    });
  }, [apply]);

  const ready = audiverisReady(status);
  const problemKey = audiverisStateKey(status) as PanelKey | null;
  const originKey = audiverisOriginKey(status) as PanelKey | null;
  const flatpak = status.launcher === 'flatpak';

  return (
    <div data-testid="pref-audiveris" ref={section} tabIndex={-1} className="outline-none">
      <label className="block text-sm text-neutral-400 mb-2">{tChrome('panel.settings.audiverisEngine')}</label>
      <div className="px-3 py-2 bg-neutral-800 border border-neutral-700 rounded text-sm flex flex-col gap-1">
        <div className="flex items-center gap-2">
          <span
            className={
              'px-2 py-0.5 rounded text-xs font-medium ' +
              (ready ? 'bg-green-800 text-green-100' : 'bg-neutral-700 text-neutral-300')
            }
            data-testid="pref-audiveris-status"
            data-audiveris-kind={status.pending ? 'pending' : status.kind}
          >
            {tChrome(
              checking || status.pending
                ? 'panel.settings.audiverisChecking'
                : ready
                  ? 'panel.settings.audiverisStatusReady'
                  : 'panel.settings.audiverisStatusMissing',
            )}
          </span>
          {ready && status.version && (
            <span className="text-xs text-neutral-400" data-testid="pref-audiveris-version">
              {tChrome('panel.settings.version', { version: status.version })}
            </span>
          )}
          {originKey && (
            <span className="text-xs text-neutral-500" data-testid="pref-audiveris-origin">
              {tChrome(originKey)}
            </span>
          )}
        </div>
        <div className="flex gap-2 text-xs text-neutral-400">
          <span className="shrink-0">{tChrome('panel.settings.audiverisPathLabel')}</span>
          <span className="break-all ltr-notation" data-testid="pref-audiveris-path">
            {flatpak
              ? tChrome('panel.settings.audiverisFlatpak')
              : status.path ?? tChrome('panel.settings.audiverisNonePath')}
          </span>
        </div>
        {problemKey && (
          <span className="text-xs text-amber-300" data-testid="pref-audiveris-problem">
            {tChrome(problemKey, { version: AUDIVERIS_MINIMUM_VERSION })}
          </span>
        )}
        {!ready && status.detail && (
          <span className="text-xs text-neutral-500 break-all" data-testid="pref-audiveris-detail">
            {status.detail === AUDIVERIS_NOT_AUDIVERIS_NAME
              ? tChrome('panel.settings.audiverisNotAudiverisName')
              : tChrome('panel.settings.audiverisDetail', { detail: status.detail })}
          </span>
        )}
        {ready && (
          <span className="text-xs text-neutral-400" data-testid="pref-audiveris-languages">
            {status.ocrLanguages.length > 0
              ? tChrome('panel.settings.audiverisOcrLanguages', {
                  languages: new Intl.ListFormat(formattingLocale(), { type: 'unit' }).format(
                    status.ocrLanguages.map((code) => tOcrLanguage(code)),
                  ),
                })
              : tChrome('panel.common.audiverisNoOcrLanguages')}
          </span>
        )}
      </div>
      <div className="flex flex-wrap gap-2 mt-2">
        <button
          type="button"
          onClick={browse}
          disabled={checking}
          data-testid="pref-audiveris-browse"
          className="px-3 py-1.5 rounded text-xs font-medium bg-neutral-700 hover:bg-neutral-600 text-neutral-200 disabled:opacity-60"
        >
          {tChrome('panel.settings.audiverisBrowse')}
        </button>
        {status.source === 'preferences' && (
          <button
            type="button"
            onClick={() => void apply(() => setAudiverisPath(null))}
            disabled={checking}
            data-testid="pref-audiveris-clear"
            className="px-3 py-1.5 rounded text-xs font-medium bg-neutral-700 hover:bg-neutral-600 text-neutral-200 disabled:opacity-60"
          >
            {tChrome('panel.settings.audiverisUseDiscovered')}
          </button>
        )}
        <button
          type="button"
          onClick={() => void apply(recheckAudiverisStatus)}
          disabled={checking}
          data-testid="pref-audiveris-recheck"
          className="px-3 py-1.5 rounded text-xs font-medium bg-neutral-700 hover:bg-neutral-600 text-neutral-200 disabled:opacity-60"
        >
          {tChrome(checking ? 'panel.settings.audiverisChecking' : 'panel.settings.audiverisRecheck')}
        </button>
      </div>
      <p className="text-xs text-neutral-500 mt-2" data-testid="pref-audiveris-used-for">
        {tChrome('panel.settings.audiverisUsedFor')}
      </p>
      <p className="text-xs text-neutral-500 mt-1" data-testid="pref-audiveris-license">
        {tChrome('panel.settings.audiverisLicense')}
      </p>
      <div className="flex flex-wrap items-center gap-2 mt-1">
        <p className="text-xs text-neutral-500" data-testid="pref-audiveris-where">
          {tChrome('panel.settings.audiverisWhereToGet')}
        </p>
        <button
          type="button"
          onClick={() => void audiveris.openReleases().catch(() => {})}
          data-testid="pref-audiveris-releases"
          className="px-2 py-1 rounded text-xs font-medium bg-neutral-700 hover:bg-neutral-600 text-neutral-200"
        >
          {tChrome('panel.settings.audiverisOpenReleases')}
        </button>
      </div>
    </div>
  );
}

/**
 * Preferences categories. Data, like every other list in the workbench:
 * the nav renders from it, so a category cannot exist in one and be missing
 * from the other. `Record<PrefCategory, …>` keeps the labels total.
 *
 * The flat scroll this replaces put Ghostscript, compression, theme, tray and
 * the licence notice in one column — fine at six settings, illegible at twenty,
 * and it gave Help ▸ Third-party Licenses nowhere to land except "the top of
 * the modal, scroll down".
 */
export const PREF_CATEGORIES = ['general', 'viewing', 'appearance', 'engine', 'tray', 'licenses'] as const;
export type PrefCategory = (typeof PREF_CATEGORIES)[number];

// Values are catalog KEYS; the nav renders tChrome(label).
export const PREF_CATEGORY_LABELS: Record<PrefCategory, PanelKey> = {
  general: 'panel.settings.catGeneral',
  viewing: 'panel.settings.catViewing',
  appearance: 'panel.settings.catAppearance',
  engine: 'panel.settings.catEngine',
  tray: 'panel.settings.catTray',
  licenses: 'panel.settings.catLicenses',
};

// The fits first: they are what a reader picks, the fixed zooms are exceptions.
const VIEW_ZOOM_MODE_ORDER: readonly ZoomMode[] = ['fitPage', 'fitWidth', 'fitHeight', 'actual', 'custom'];

/** The custom opening zoom. The text is a local draft while it is edited and
 * commits on blur or Enter only: a controlled numeric value rewrites an emptied
 * field to a number under the caret, and a per-keystroke save persists every
 * prefix ("5" on the way to "50"). */
function ViewZoomPercentInput({
  value,
  onCommit,
}: {
  value: number;
  onCommit: (percent: number) => void;
}): React.ReactElement {
  const [draft, setDraft] = useState(String(value));
  useEffect(() => {
    setDraft(String(value));
  }, [value]);
  const commit = (): void => {
    const next = commitViewZoomPercentDraft(draft, value);
    setDraft(String(next));
    if (next !== value) onCommit(next);
  };
  return (
    <input
      id="pref-view-zoom-percent"
      type="number"
      data-testid="pref-view-zoom-percent"
      min={READING_ZOOM_PERCENT_MIN}
      max={READING_ZOOM_PERCENT_MAX}
      step={1}
      value={draft}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === 'Enter') commit();
      }}
      className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm w-28"
    />
  );
}

export interface SettingsPanelProps {
  /** Which category to open on. Help ▸ Third-party Licenses lands on its own. */
  initialCategory?: PrefCategory;
}

export function SettingsPanel({ initialCategory = 'general' }: SettingsPanelProps = {}): React.ReactElement {
  // Re-render on language change (the Language select switches live).
  useTranslation();
  const [category, setCategory] = useState<PrefCategory>(initialCategory);
  const [settings, setSettings] = useState<Settings>(loadSettings);
  // The KEY, translated at render: a stored string would keep the language
  // that was current when it was set, after the Language select changes it.
  const [status, setStatus] = useState<PanelKey | null>(null);
  const [startWithWindows, setStartWithWindows] = useState(false);
  const forcedColors = useForcedColors();

  useEffect(() => {
    if (!preferenceAvailable('startWithSystem')) return;
    app.getStartupEnabled().then(([enabled]) => {
      setStartWithWindows(enabled);
    }).catch(() => {});
  }, []);

  const fieldScripts = useFieldScriptsAllowed();
  const updateStatus = useUpdateStatus();
  const updatesPolicyOff = updateStatus?.policyDisabled === true;
  const updatesNotifyOnly = updateStatus?.container === 'unsupported';
  const update = useCallback((key: keyof Settings, value: string | boolean | number) => {
    setSettings((prev) => {
      const next = { ...prev, [key]: value };
      saveSettings(next);
      return next;
    });
    if (key === 'theme') applyTheme(value as string);
    setStatus('panel.settings.saved');
  }, []);

  return (
    <div className="prefs">
      <nav className="prefs-nav" aria-label={tChrome('panel.settings.categoriesAria')}>
        {PREF_CATEGORIES.map((c) => (
          <button
            key={c}
            type="button"
            data-testid={`prefs-cat-${c}`}
            aria-pressed={category === c}
            className={'prefs-cat' + (category === c ? ' active' : '')}
            onClick={() => setCategory(c)}
          >
            {tChrome(PREF_CATEGORY_LABELS[c])}
          </button>
        ))}
      </nav>
      <div className="prefs-body flex flex-col gap-6" data-testid={`prefs-body-${category}`}>
      {category === 'engine' && <GhostscriptSection />}
      {category === 'engine' && <AudiverisSection />}

      {category === 'general' && (
      <>
      <div>
        <label className="block text-sm text-neutral-400 mb-1">{tChrome('panel.settings.identityName')}</label>
        <input
          type="text"
          data-testid="pref-identity-name"
          value={settings.identityName}
          onChange={(e) => update('identityName', e.target.value)}
          placeholder={tChrome('panel.settings.identityPlaceholder')}
          className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm w-72"
        />
        <p className="text-xs text-neutral-500 mt-1">
          {tChrome('panel.settings.identityHint')}
        </p>
      </div>
      <div>
        <label className="block text-sm text-neutral-400 mb-1" htmlFor="pref-snapshot-dpi">
          {tChrome('panel.settings.snapshotDpi')}
        </label>
        <input
          id="pref-snapshot-dpi"
          type="number"
          data-testid="pref-snapshot-dpi"
          min={MIN_SNAPSHOT_DPI}
          max={MAX_SNAPSHOT_DPI}
          value={settings.snapshotDpi}
          onChange={(e) => update('snapshotDpi', clampSnapshotDpi(e.target.value))}
          className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm w-28"
        />
        <p className="text-xs text-neutral-500 mt-1">
          {tChrome('panel.settings.snapshotDpiHint', { min: MIN_SNAPSHOT_DPI, max: MAX_SNAPSHOT_DPI })}
        </p>
      </div>
      <div>
        <label className="flex items-center gap-2 text-sm text-neutral-400">
          <input
            type="checkbox"
            data-testid="pref-spellcheck-as-you-type"
            checked={settings.spellCheckAsYouType}
            onChange={(e) => update('spellCheckAsYouType', e.target.checked)}
          />
          {tChrome('panel.settings.spellCheckAsYouType')}
        </label>
        <p className="text-xs text-neutral-500 mt-1">
          {tChrome('panel.settings.spellCheckAsYouTypeHint')}
        </p>
      </div>
      <div>
        <label className="flex items-center gap-2 text-sm text-neutral-400">
          <input
            type="checkbox"
            data-testid="pref-scan-select-recognition"
            checked={settings.scanSelectRecognition}
            onChange={(e) => update('scanSelectRecognition', e.target.checked)}
          />
          {tChrome('panel.settings.scanSelectRecognition')}
        </label>
        <p className="text-xs text-neutral-500 mt-1">
          {tChrome('panel.settings.scanSelectRecognitionHint')}
        </p>
        {/* Only while the recognizer is on: a model chosen for something that
            never runs is a preference that does nothing. */}
        {settings.scanSelectRecognition && (
          <div className="mt-2">
            <label className="block text-sm text-neutral-400 mb-1" htmlFor="pref-scan-select-language">
              {tChrome('panel.settings.scanSelectLanguage')}
            </label>
            <select
              id="pref-scan-select-language"
              data-testid="pref-scan-select-language"
              value={settings.scanSelectLanguage}
              onChange={(e) => update('scanSelectLanguage', e.target.value)}
              className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm"
            >
              <option value={AUTO_OCR_LANGUAGE}>
                {tChrome('panel.settings.scanSelectLanguageAuto')}
              </option>
              {OCR_LANGUAGES.map((l) => (
                <option key={l.code} value={l.code}>
                  {tOcrLanguage(l.code)}
                </option>
              ))}
            </select>
            <p className="text-xs text-neutral-500 mt-1">
              {tChrome('panel.settings.scanSelectLanguageHint')}
            </p>
          </div>
        )}
      </div>
      <div>
        <label className="block text-sm text-neutral-400 mb-1">{tChrome('panel.settings.compressionQuality')}</label>
        <select
          aria-label={tChrome('panel.settings.compressionQuality')}
          value={settings.compressionQuality}
          onChange={(e) => update('compressionQuality', e.target.value)}
          className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm"
        >
          <option value="screen">{tChrome('panel.compress.screen')}</option>
          <option value="ebook">{tChrome('panel.compress.ebook')}</option>
          <option value="printer">{tChrome('panel.compress.printer')}</option>
          <option value="prepress">{tChrome('panel.compress.prepress')}</option>
          {/* A user whose corpus is scans can make MRC the default. It is
              a quality of the same compress op, so it belongs in this list
              rather than in a setting of its own. */}
          <option value="mrc">{tChrome('panel.compress.mrc')}</option>
        </select>
      </div>
      <div>
        <label className="block text-sm text-neutral-400 mb-1">{tChrome('panel.settings.mrcPreset')}</label>
        <select
          aria-label={tChrome('panel.settings.mrcPreset')}
          value={settings.mrcPreset}
          onChange={(e) => update('mrcPreset', e.target.value)}
          className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm"
        >
          <option value="archival">{tChrome('panel.compress.mrcPresetArchival')}</option>
          <option value="balanced">{tChrome('panel.compress.mrcPresetBalanced')}</option>
          <option value="smallest">{tChrome('panel.compress.mrcPresetSmallest')}</option>
        </select>
      </div>
      <label className="flex items-center gap-2 cursor-default">
        <input
          type="checkbox"
          data-testid="pref-single-key"
          checked={settings.singleKeyAccelerators}
          onChange={() => update('singleKeyAccelerators', !settings.singleKeyAccelerators)}
        />
        <span className="text-sm text-neutral-300">
          {tChrome('panel.settings.singleKey')}
        </span>
      </label>
      <p className="text-xs text-neutral-500 -mt-3">
        {tChrome('panel.settings.singleKeyHint')}
      </p>
      <div data-testid="batch-log-pref">
        <label className="block text-sm text-neutral-400 mb-2">{tChrome('panel.settings.batchLogs')}</label>
        <label className="flex items-center gap-2 cursor-default">
          <input
            type="checkbox"
            data-testid="pref-batch-log"
            checked={settings.batchLogEnabled}
            onChange={() => update('batchLogEnabled', !settings.batchLogEnabled)}
            className="rounded bg-neutral-800 border-neutral-700"
          />
          <span className="text-sm text-neutral-300">{tChrome('panel.settings.batchLogWrite')}</span>
        </label>
        <div className="flex items-center gap-2 mt-2">
          <span className="text-sm text-neutral-400">{tChrome('panel.settings.keepLogsFor')}</span>
          <select
            aria-label={tChrome('panel.settings.keepLogsAria')}
            data-testid="pref-batch-log-retention"
            value={String(settings.batchLogRetentionDays)}
            disabled={!settings.batchLogEnabled}
            onChange={(e) => update('batchLogRetentionDays', Number(e.target.value))}
            className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm disabled:opacity-60"
          >
            <option value="7">{tChrome('panel.settings.days7')}</option>
            <option value="30">{tChrome('panel.settings.days30')}</option>
            <option value="90">{tChrome('panel.settings.days90')}</option>
            <option value="365">{tChrome('panel.settings.year1')}</option>
            <option value="0">{tChrome('panel.settings.keepForever')}</option>
          </select>
          <button
            type="button"
            data-testid="pref-batch-log-open"
            onClick={() => void batch.openLogFolder(settings.batchLogDir).catch(() => {})}
            className="px-3 py-1.5 text-xs bg-neutral-800 text-neutral-300 border border-neutral-700 hover:bg-neutral-700 rounded font-medium"
          >
            {tChrome('panel.settings.openLogFolder')}
          </button>
        </div>
        <div className="flex items-center gap-2 mt-2">
          <span className="text-sm text-neutral-400 shrink-0">{tChrome('panel.settings.location')}</span>
          <button
            type="button"
            data-testid="pref-batch-log-dir-pick"
            disabled={!settings.batchLogEnabled}
            onClick={() => {
              void dialog
                .pickFolder(tChrome('panel.settings.chooseLogFolder'))
                .then((path) => {
                  if (path) update('batchLogDir', path);
                })
                .catch(() => {});
            }}
            className="px-3 py-1.5 text-xs bg-neutral-800 text-neutral-300 border border-neutral-700 hover:bg-neutral-700 disabled:opacity-60 rounded font-medium shrink-0"
          >
            {tChrome('panel.settings.choose')}
          </button>
          <span
            data-testid="pref-batch-log-dir"
            className={`text-sm text-neutral-300 truncate${
              settings.batchLogDir ? ' ltr-notation' : ''
            }`}
            title={settings.batchLogDir || undefined}
          >
            {settings.batchLogDir || tChrome('panel.settings.defaultLogDir')}
          </span>
          {settings.batchLogDir !== '' && (
            <button
              type="button"
              data-testid="pref-batch-log-dir-reset"
              onClick={() => update('batchLogDir', '')}
              className="px-2 py-1 text-xs text-neutral-500 hover:text-neutral-300 shrink-0"
            >
              {tChrome('panel.settings.useDefault')}
            </button>
          )}
        </div>
        <p className="text-xs text-neutral-500 mt-1.5">
          {tChrome('panel.settings.batchLogHint')}
        </p>
        <p className="text-xs text-neutral-500 mt-1">
          {tChrome('panel.settings.batchLogSharedHint')}
        </p>
      </div>
      {platformCapability('virtualPrinter') && <VirtualPrinterBlock />}
      {preferenceAvailable('explorerMenu') && <ExplorerMenuBlock />}
      </>
      )}

      {category === 'viewing' && (
      <>
      <div>
        <label className="block text-sm text-neutral-300 mb-1">{tChrome('panel.settings.viewOpenAt')}</label>
        <p className="text-xs text-neutral-500">{tChrome('panel.settings.viewOpenAtHint')}</p>
      </div>
      <div>
        <label className="block text-sm text-neutral-400 mb-1" htmlFor="pref-view-zoom-mode">
          {tChrome('panel.settings.viewZoom')}
        </label>
        <select
          id="pref-view-zoom-mode"
          data-testid="pref-view-zoom-mode"
          value={settings.viewZoomMode}
          onChange={(e) => update('viewZoomMode', e.target.value)}
          className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm"
        >
          {VIEW_ZOOM_MODE_ORDER.map((mode) => (
            <option key={mode} value={mode}>
              {tChrome(`panel.settings.viewZoomMode.${mode}`)}
            </option>
          ))}
        </select>
        {settings.viewZoomMode === 'custom' && (
          <div className="mt-2">
            <label className="block text-sm text-neutral-400 mb-1" htmlFor="pref-view-zoom-percent">
              {tChrome('panel.settings.viewZoomPercent')}
            </label>
            <ViewZoomPercentInput
              value={settings.viewZoomPercent}
              onCommit={(percent) => update('viewZoomPercent', percent)}
            />
          </div>
        )}
      </div>
      <div>
        <label className="block text-sm text-neutral-400 mb-1" htmlFor="pref-view-layout-mode">
          {tChrome('panel.settings.viewLayout')}
        </label>
        <select
          id="pref-view-layout-mode"
          data-testid="pref-view-layout-mode"
          value={settings.viewLayoutMode}
          onChange={(e) => update('viewLayoutMode', e.target.value)}
          className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm"
        >
          {LAYOUT_MODES.map((mode) => (
            <option key={mode} value={mode}>
              {tChrome(`panel.settings.viewLayoutMode.${mode}`)}
            </option>
          ))}
        </select>
      </div>
      <div>
        <label className="block text-sm text-neutral-400 mb-1" htmlFor="pref-view-scroll-mode">
          {tChrome('panel.settings.viewScroll')}
        </label>
        <select
          id="pref-view-scroll-mode"
          data-testid="pref-view-scroll-mode"
          value={settings.viewScrollMode}
          onChange={(e) => update('viewScrollMode', e.target.value)}
          className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm"
        >
          {SCROLL_MODES.map((mode) => (
            <option key={mode} value={mode}>
              {tChrome(`panel.settings.viewScrollMode.${mode}`)}
            </option>
          ))}
        </select>
      </div>
      <div>
        <label className="flex items-center gap-2 text-sm text-neutral-400">
          <input
            type="checkbox"
            data-testid="pref-view-honour-initial"
            checked={settings.viewHonourDocumentView}
            onChange={(e) => update('viewHonourDocumentView', e.target.checked)}
          />
          {tChrome('panel.settings.viewHonourInitial')}
        </label>
        <p className="text-xs text-neutral-500 mt-1">
          {tChrome('panel.settings.viewHonourInitialHint')}
        </p>
      </div>
      </>
      )}

      {category === 'appearance' && (
      <>
      <div>
        <label className="block text-sm text-neutral-400 mb-1">{tChrome('panel.settings.theme')}</label>
        <select
          data-testid="prefs-theme"
          aria-label={tChrome('panel.settings.theme')}
          value={settings.theme}
          onChange={(e) => update('theme', e.target.value)}
          className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm"
        >
          <option value="system">{tChrome('panel.settings.themeSystem')}</option>
          <option value="dark">{tChrome('panel.settings.themeDark')}</option>
          <option value="light">{tChrome('panel.settings.themeLight')}</option>
          <option value="high-contrast">{tChrome('panel.settings.themeHighContrast')}</option>
        </select>
        {forcedColors && (
          <p
            data-testid="prefs-theme-forced-note"
            className="mt-1.5 text-xs text-neutral-400 max-w-prose"
          >
            {tChrome('panel.settings.themeForcedColors')}
          </p>
        )}
      </div>
      <div>
        {/* The UI language. Options show each locale's NATIVE name (the
            picker convention); 'system' re-resolves against the OS locale.
            The switch is LIVE — react-i18next re-renders hooked chrome. */}
        <label className="block text-sm text-neutral-400 mb-1">
          {tChrome('chrome.prefs.language')}
        </label>
        <select
          data-testid="prefs-language"
          aria-label={tChrome('chrome.prefs.language')}
          value={settings.language}
          onChange={(e) => {
            update('language', e.target.value);
            setAppLanguage(e.target.value);
          }}
          className="px-3 py-1.5 bg-neutral-800 border border-neutral-700 rounded text-sm"
        >
          <option value="system">{tChrome('chrome.prefs.languageSystem')}</option>
          {SHIPPED_LOCALES.map((l) => (
            <option key={l} value={l}>
              {LOCALE_NATIVE_NAMES[l] ?? l}
            </option>
          ))}
        </select>
      </div>
      </>
      )}

      {category === 'tray' && (
      <>
      {preferenceAvailable('minimizeToTray') && (
      <label className="flex items-center gap-2 cursor-default">
        <input
          type="checkbox"
          checked={settings.minimizeToTray}
          onChange={() => {
            const next = !settings.minimizeToTray;
            update('minimizeToTray', next);
            // If disabling tray, also disable start-minimized and update startup entry
            if (!next && settings.startMinimized) {
              update('startMinimized', false);
              app.setStartMinimized(false).catch(() => {});
              if (startWithWindows) {
                app.setStartupEnabled(true, false).catch(() => {});
              }
            }
          }}
          className="rounded bg-neutral-800 border-neutral-700"
        />
        <span className="text-sm text-neutral-400">{tChrome('panel.settings.minimizeToTray')}</span>
      </label>

      )}

      {preferenceAvailable('startMinimized') && settings.minimizeToTray && (
        <label className="flex items-center gap-2 cursor-default ms-4">
          <input
            type="checkbox"
            checked={settings.startMinimized}
            onChange={() => {
              const next = !settings.startMinimized;
              update('startMinimized', next);
              // Write to Rust-readable config file (no window flash on startup)
              app.setStartMinimized(next).catch(() => {});
              // Update startup registry entry if Start with Windows is enabled
              if (startWithWindows) {
                app.setStartupEnabled(true, next).catch(() => {});
              }
            }}
            className="rounded bg-neutral-800 border-neutral-700"
          />
          <span className="text-sm text-neutral-400">{tChrome('panel.settings.startMinimized')}</span>
        </label>
      )}

      {preferenceAvailable('startWithSystem') && (
      <label className="flex items-center gap-2 cursor-default">
        <input
          type="checkbox"
          checked={startWithWindows}
          onChange={() => {
            const next = !startWithWindows;
            setStartWithWindows(next);
            app.setStartupEnabled(next, next ? settings.startMinimized : false).catch(() => {});
            setStatus('panel.settings.saved');
          }}
          className="rounded bg-neutral-800 border-neutral-700"
        />
        <span className="text-sm text-neutral-400">
          {tChrome(hostOs() === 'linux' ? 'panel.settings.startAtSignIn' : 'panel.settings.startWithWindows')}
        </span>
      </label>
      )}

      <div data-testid="restore-windows-pref">
        <label className="flex items-center gap-2 cursor-default">
          <input
            type="checkbox"
            data-testid="pref-restore-windows"
            checked={settings.restoreWindowsOnLaunch}
            onChange={() => {
              const next = !settings.restoreWindowsOnLaunch;
              update('restoreWindowsOnLaunch', next);
              // Mirrored to the Rust-readable config: the windows are rebuilt
              // during startup, before a renderer exists to be asked.
              app.setRestoreWindowsOnLaunch(next).catch(() => {});
            }}
            className="rounded bg-neutral-800 border-neutral-700"
          />
          <span className="text-sm text-neutral-400">{tChrome('panel.settings.restoreWindows')}</span>
        </label>
        <p className="text-xs text-neutral-500 mt-1.5">
          {tChrome('panel.settings.restoreWindowsHint')}
        </p>
      </div>
      </>
      )}

      {category === 'licenses' && (
      <>
      <div data-testid="updates-pref" className="mb-4">
        <label className="block text-sm text-neutral-400 mb-2">{tChrome('panel.settings.updates')}</label>
        <label className="flex items-center gap-2 cursor-default">
          <input
            type="checkbox"
            data-testid="pref-check-updates"
            checked={settings.checkUpdatesOnLaunch}
            disabled={updatesPolicyOff}
            onChange={() => update('checkUpdatesOnLaunch', !settings.checkUpdatesOnLaunch)}
            className="rounded bg-neutral-800 border-neutral-700"
          />
          <span className="text-sm text-neutral-400">{tChrome('panel.settings.checkOnLaunch')}</span>
        </label>
        <label className="flex items-center gap-2 cursor-default mt-1.5">
          <input
            type="checkbox"
            data-testid="pref-apply-updates"
            checked={settings.applyUpdatesAutomatically}
            disabled={updatesPolicyOff || updatesNotifyOnly}
            onChange={() => update('applyUpdatesAutomatically', !settings.applyUpdatesAutomatically)}
            className="rounded bg-neutral-800 border-neutral-700"
          />
          <span className="text-sm text-neutral-400">{tChrome('panel.settings.applyAutomatically')}</span>
        </label>
        <p className="text-xs text-neutral-500 mt-1.5">
          {tChrome(updatesNotifyOnly ? 'panel.settings.updatesNotifyOnly' : 'panel.settings.updatesHint')}
        </p>
        {updatesPolicyOff && (
          <p data-testid="updates-policy" className="text-xs text-amber-300/80 mt-1.5">
            {tChrome('panel.settings.updatesPolicy')}
          </p>
        )}
      </div>
      <div data-testid="field-scripts-pref" className="mb-4">
        <label className="block text-sm text-neutral-400 mb-2">
          {tChrome('panel.settings.fieldScripts')}
        </label>
        <label className="flex items-center gap-2 cursor-default">
          <input
            type="checkbox"
            data-testid="pref-run-field-scripts"
            checked={settings.runUnrecognizedFieldScripts}
            disabled={fieldScripts.policyDisabled === true}
            onChange={() =>
              update('runUnrecognizedFieldScripts', !settings.runUnrecognizedFieldScripts)
            }
            className="rounded bg-neutral-800 border-neutral-700 disabled:opacity-60"
          />
          <span className="text-sm text-neutral-400">
            {tChrome('panel.settings.runFieldScripts')}
          </span>
        </label>
        <p className="text-xs text-neutral-500 mt-1.5">
          {tChrome('panel.settings.fieldScriptsHint')}
        </p>
        {fieldScripts.policyDisabled === true && (
          <p data-testid="field-scripts-policy" className="text-xs text-amber-300/80 mt-1.5">
            {tChrome('panel.settings.fieldScriptsPolicy')}
          </p>
        )}
      </div>
      <div data-testid="licenses-note">
        <label className="block text-sm text-neutral-400 mb-2">{tChrome('panel.settings.thirdParty')}</label>
        <div className="text-xs text-neutral-500 space-y-1.5">
          <p>{tChrome('panel.settings.gsLicense')}</p>
          <p>{tChrome('panel.settings.licensesP2')}</p>
          <p>{tChrome('panel.settings.licensesP3')}</p>
        </div>
        <div className="flex gap-2 mt-3">
          <button
            data-testid="licenses-open-aggregate"
            className="text-xs px-2 py-1 rounded border border-neutral-700 text-neutral-300 hover:bg-neutral-800"
            onClick={() => {
              app.openThirdPartyLicenses('THIRD-PARTY-LICENSES.md')
                .then(() => setStatus('panel.settings.openedLicenses'))
                .catch(() => setStatus('panel.settings.openLicensesFailed'));
            }}
          >
            {tChrome('panel.settings.openLicenses')}
          </button>
          <button
            data-testid="licenses-open-rust"
            className="text-xs px-2 py-1 rounded border border-neutral-700 text-neutral-300 hover:bg-neutral-800"
            onClick={() => {
              app.openThirdPartyLicenses('THIRD-PARTY-LICENSES-RUST.html')
                .then(() => setStatus('panel.settings.openedRust'))
                .catch(() => setStatus('panel.settings.openLicensesFailed'));
            }}
          >
            {tChrome('panel.settings.rustNotices')}
          </button>
        </div>
      </div>
      </>
      )}

      <StatusBar message={status ? tChrome(status) : ''} />
      </div>
    </div>
  );
}

/** The File Explorer context-menu commands. The registration is the source of
 * truth: the checkbox shows what Windows has, read on mount and after every
 * change, never a stored preference. */
function ExplorerMenuBlock(): React.JSX.Element {
  const [status, setStatus] = useState<ShellMenuStatus | null>(null);
  const [changed, setChanged] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    contractCall('get_shell_menu_status', () => shellMenu.getStatus()).then(
      (next) => { if (live) setStatus(next); },
      (e: unknown) => { if (live) setError(e instanceof Error ? e.message : String(e)); },
    );
    return () => { live = false; };
  }, []);

  const toggle = async (enabled: boolean): Promise<void> => {
    setBusy(true);
    setError(null);
    try {
      setStatus(await contractCall('set_shell_menu_enabled', () => shellMenu.setEnabled(enabled)));
      setChanged(true);
    } catch (e: unknown) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const view = status ? explorerMenuView(status, changed) : null;
  return (
    <div data-testid="explorer-menu-pref">
      <label className="flex items-center gap-2 cursor-default">
        <input
          type="checkbox"
          data-testid="pref-explorer-menu"
          checked={view?.checked ?? false}
          disabled={busy || view === null || view.disabled}
          onChange={() => void toggle(!(view?.checked ?? false))}
          className="rounded bg-neutral-800 border-neutral-700 disabled:opacity-60"
        />
        <span className="text-sm text-neutral-400">{tChrome('panel.settings.explorerMenu')}</span>
      </label>
      {(view?.notes ?? [{ key: 'panel.settings.explorerMenu.hint' as const }]).map((note) => (
        <p
          key={note.key}
          data-testid={`explorer-menu-note-${note.key.split('.').pop()}`}
          className={
            'text-xs mt-1.5 ' +
            (note.key === 'panel.settings.explorerMenu.failed' ||
            note.key === 'panel.settings.explorerMenu.blocked'
              ? 'text-amber-300/80'
              : 'text-neutral-500')
          }
        >
          {tChrome(note.key, 'vars' in note ? note.vars : undefined)}
        </p>
      ))}
      {error && (
        <p data-testid="explorer-menu-error" className="text-xs text-red-400 mt-1.5" aria-live="polite">
          {error}
        </p>
      )}
    </div>
  );
}

// Virtual printer: "Spectra PDF" in every app's print dialog. The
// receiver + install/remove orchestration live in Rust (print_to_pdf.rs);
// this block is the whole GUI surface. Install/Remove is ONE visible UAC
// elevation (printer ports are machine objects) — never silent; the receiver
// status and the last failed job are shown verbatim so a held receiver or a
// bad job is a named condition, not a mystery.
function VirtualPrinterBlock(): React.JSX.Element {
  // The printer's backend is the CLI's PostScript distiller, so installing
  // one without a Ghostscript would put a printer in every application's
  // print dialog that accepts jobs and produces nothing — a failure OUTSIDE
  // this app, where no notice of ours can reach it.
  const gs = useGsCapability();
  // The Linux printer takes most jobs as PDF, which open as received; a
  // PostScript job without Ghostscript stays staged under a named failure,
  // so Ghostscript is not a prerequisite there.
  const linux = hostOs() === 'linux';
  const needsGs = !linux;
  const [vpStatus, setVpStatus] = useState<VirtualPrinterStatus | null>(null);
  const [vpBusy, setVpBusy] = useState(false);
  const [vpError, setVpError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      setVpStatus(await virtualPrinter.status());
    } catch {
      setVpStatus(null);
    }
  }, []);
  useEffect(() => {
    void refresh();
  }, [refresh]);

  const run = async (fn: () => Promise<void>): Promise<void> => {
    setVpBusy(true);
    setVpError(null);
    try {
      await fn();
    } catch (e: unknown) {
      const message = e instanceof Error ? e.message : String(e);
      setVpError(message.trim() !== '' ? message : tChrome('panel.settings.printerChangeFailed'));
    } finally {
      setVpBusy(false);
      void refresh();
    }
  };

  return (
    <div data-testid="virtual-printer-pref">
      <label className="block text-sm text-neutral-400 mb-2">{tChrome('panel.settings.printTo')}</label>
      <p className="text-xs text-neutral-500 mb-2">
        {tChrome(linux ? 'panel.settings.printerBlurbLinux' : 'panel.settings.printerBlurb')}
      </p>
      {needsGs && <GsRequiredNotice capability={gs} testId="virtual-printer-gs" />}
      {vpStatus === null ? (
        <p className="text-sm text-neutral-500">{tChrome('panel.settings.gsChecking')}</p>
      ) : (
        <>
          <p className="text-sm text-neutral-300" data-testid="virtual-printer-status">
            {vpStatus.serviceError !== '' ? (
              <span data-testid="virtual-printer-service">
                {tChrome('panel.settings.printService', { error: vpStatus.serviceError })}
              </span>
            ) : (
              <>
                {vpStatus.installed
                  ? tChrome('panel.settings.printerInstalled')
                  : tChrome('panel.settings.printerNotInstalled')}
                {(linux || vpStatus.installed) && vpStatus.printerName !== '' && (
                  <>
                    {' · '}
                    <span className="font-mono" data-testid="virtual-printer-queue">{vpStatus.printerName}</span>
                  </>
                )}
                {' · '}
                {vpStatus.listener === 'listening'
                  ? tChrome('panel.settings.printerReady')
                  : tChrome('panel.settings.printerDown', { status: vpStatus.listener })}
              </>
            )}
          </p>
          {!linux && vpStatus.installed && vpStatus.serviceError === '' && (
            <p className="text-xs text-neutral-500 mt-1" data-testid="virtual-printer-held">
              {tChrome('panel.settings.printerHeld')}
            </p>
          )}
          {vpStatus.legacyPresent && (
            <p className="text-xs text-amber-400 mt-1" data-testid="virtual-printer-legacy">
              {tChrome('panel.settings.printerLegacy')}
            </p>
          )}
          {vpStatus.replaced && (
            <p className="text-xs text-amber-400 mt-1" data-testid="virtual-printer-replaced">
              {tChrome('panel.settings.printerReplaced')}
            </p>
          )}
          {(() => {
            const line = jobReportLine(vpStatus);
            if (line === null) return null;
            return line.kind === 'error' ? (
              <p className="text-xs text-amber-400 mt-1" data-testid="virtual-printer-job-error">
                {tChrome(line.key, line.vars)}
              </p>
            ) : (
              <p className="text-xs text-neutral-500 mt-1" data-testid="virtual-printer-job-note">
                {tChrome(line.key, line.vars)}
              </p>
            );
          })()}
          <div className="flex items-center gap-2 mt-2">
            {vpStatus.installed ? (
              <button
                type="button"
                data-testid="virtual-printer-remove"
                disabled={vpBusy}
                onClick={() => void run(() => virtualPrinter.uninstall())}
                className="px-2.5 py-1 text-xs bg-neutral-800 text-neutral-300 border border-neutral-700 hover:bg-neutral-700 disabled:opacity-60 rounded font-medium"
              >
                {tChrome('panel.settings.removePrinter')}
              </button>
            ) : (
              <button
                type="button"
                data-testid="virtual-printer-install"
                disabled={vpBusy || (needsGs && gsBlocked(gs))}
                onClick={() => void run(() => virtualPrinter.install(tChrome('panel.settings.printerQueueComment')))}
                className="px-2.5 py-1 text-xs text-white bg-blue-600 hover:bg-blue-500 disabled:opacity-60 rounded font-medium"
              >
                {tChrome('panel.settings.installPrinter')}
              </button>
            )}
            <span className="text-xs text-neutral-500">
              {tChrome(linux ? 'panel.settings.adminNoteLinux' : 'panel.settings.uacNote')}
            </span>
          </div>
          {vpError && (
            <p className="text-xs text-red-400 mt-1" data-testid="virtual-printer-error">
              {vpError}
            </p>
          )}
        </>
      )}
    </div>
  );
}
