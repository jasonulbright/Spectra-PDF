// The "not a Ghostscript / Audiveris name" details are English, because the
// command line prints them. The settings panel shows a translated line in
// their place, matched by the exact text, so the three sources must agree.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { GS_NOT_GHOSTSCRIPT_NAME } from '../src/renderer/lib/gs-capability';
import { AUDIVERIS_NOT_AUDIVERIS_NAME } from '../src/renderer/lib/audiveris-status';
import { PANEL_STRINGS } from '../src/renderer/i18n-panels';

const read = (path: string) => readFileSync(resolve(__dirname, '..', path), 'utf-8');

describe('a refused tool name has a translated line in the settings panel', () => {
  it('matches the Ghostscript detail of Rust and the engine', () => {
    expect(read('src-tauri/src/gs.rs')).toContain(
      `pub const NOT_GHOSTSCRIPT_NAME: &str = "${GS_NOT_GHOSTSCRIPT_NAME}";`,
    );
    expect(read('src/engine/gs_capability.py')).toContain(
      `NOT_GHOSTSCRIPT_NAME = "${GS_NOT_GHOSTSCRIPT_NAME}"`,
    );
  });

  it('matches the Audiveris detail of Rust', () => {
    expect(read('src-tauri/src/audiveris.rs')).toContain(
      `pub const NOT_AUDIVERIS_NAME: &str = "${AUDIVERIS_NOT_AUDIVERIS_NAME}";`,
    );
  });

  it('shows its own line in place of the English detail', () => {
    const panel = read('src/renderer/panels/SettingsPanel.tsx');
    expect(panel).toContain("tChrome('panel.settings.gsNotGhostscriptName')");
    expect(panel).toContain("tChrome('panel.settings.audiverisNotAudiverisName')");
    expect(PANEL_STRINGS['panel.settings.gsNotGhostscriptName']).toBeTruthy();
    expect(PANEL_STRINGS['panel.settings.audiverisNotAudiverisName']).toBeTruthy();
  });
});
