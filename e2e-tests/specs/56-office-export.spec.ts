import { resolve } from 'node:path';
import { readFileSync, writeFileSync, existsSync, rmSync, mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { execFileSync } from 'node:child_process';
import { expect } from '@wdio/globals';
import { PDFDocument, StandardFonts } from 'pdf-lib';
import {
  waitForHarness,
  openByPaths,
  closeAllFiles,
  exportActiveAs,
  exportImagesRun,
  invokeAppCommand,
  getState,
  holdReaderCopies,
  releaseReaderCopies,
  readerCopiesWaiting,
  readerFolders,
} from '../support/harness.js';

// Export the active document to editable Office / web formats via the
// bundled (or, on a dev machine, system) LibreOffice. Verifies REAL editable
// output on disk, not a page image: the DOCX's text is present as <w:t> runs.
//
// LibreOffice availability: the app resolves a bundled copy first, else a
// system install. If neither is present this whole suite is skipped (the
// engine returns a clear "not available" error) rather than failing CI on a
// machine without the runtime.

const SENTENCE = 'The quick brown fox jumps over the lazy dog.';

async function makeTextPdf(path: string): Promise<void> {
  const doc = await PDFDocument.create();
  const font = await doc.embedFont(StandardFonts.Helvetica);
  const page = doc.addPage([612, 792]);
  page.drawText(SENTENCE, { x: 72, y: 720, size: 18, font });
  page.drawText('Second paragraph of editable body text here.', { x: 72, y: 698, size: 18, font });
  writeFileSync(path, await doc.save());
}

function libreOfficeAvailable(): boolean {
  for (const base of [process.env['ProgramFiles'], process.env['ProgramFiles(x86)']]) {
    if (base && existsSync(resolve(base, 'LibreOffice', 'program', 'soffice.exe'))) return true;
  }
  // The vendored copy sits beside the built exe under resources/libreoffice.
  return existsSync(resolve(__dirname, '..', '..', 'resources', 'libreoffice', 'program', 'soffice.exe'));
}

describe('export to Office / web formats', () => {
  let tmp: string;
  let source: string;

  before(async function () {
    if (!libreOfficeAvailable()) this.skip();
    tmp = mkdtempSync(resolve(tmpdir(), 'spectra-e2e-export-'));
    source = resolve(tmp, 'text.pdf');
    await makeTextPdf(source);
    await waitForHarness();
    await closeAllFiles();
    await openByPaths([source]);
  });

  after(() => {
    if (tmp && existsSync(tmp)) rmSync(tmp, { recursive: true, force: true });
  });

  it('exports a valid DOCX (OOXML) through the wired app path', async function () {
    this.timeout(120_000); // LibreOffice cold start + the HTML bridge
    const dest = resolve(tmp, 'out.docx');
    const r = await exportActiveAs(dest, 'docx');
    if (typeof r === 'string' && r.startsWith('__SPECTRA_E2E_ERROR__')) {
      throw new Error(`DOCX export returned: ${r}`);
    }
    expect(existsSync(dest)).toBe(true);
    // A real .docx is an OOXML zip — the "PK" local-file-header signature.
    // (The editable-<w:t>-runs fidelity is proven in tests/test_office_export.py;
    // here we prove the app's wired path produces a valid Word file on disk.)
    const head = readFileSync(dest).subarray(0, 2).toString('latin1');
    expect(head).toBe('PK');
  });

  it('exports pages as images through the Export Images dialog (gs raster)', async function () {
    this.timeout(60_000);
    // Open the dialog via its registered command (the menu path), then drive
    // the REAL gated export with an injected destination (native save dialog).
    expect(await invokeAppCommand('file.exportImages')).toBe(true);
    await $('[data-testid="export-images-dialog"]').waitForDisplayed({ timeout: 10_000 });

    const dest = resolve(tmp, 'page.png');
    const r = (await exportImagesRun(dest, { format: 'png', dpi: 72 })) as {
      outputs?: string[];
      pages_rendered?: number;
    } | null;
    expect(r && typeof r === 'object').toBe(true);
    expect(r!.pages_rendered).toBe(1); // the fixture is one page → exact name
    expect(r!.outputs).toEqual([dest]);
    expect(existsSync(dest)).toBe(true);
    const head = readFileSync(dest).subarray(0, 4);
    expect([...head]).toEqual([0x89, 0x50, 0x4e, 0x47]); // PNG magic

    await $('[data-testid="export-images-close"]').click();
    await browser.waitUntil(
      async () => !(await $('[data-testid="export-images-dialog"]').isExisting()),
      { timeout: 5_000, timeoutMsg: 'the Export Images dialog never closed' },
    );
  });

  it('exports from a private copy, byte for byte what an export of the working copy writes', async function () {
    this.timeout(120_000);
    const working = (await getState()).activeFile!.workingPath;
    const viaCopy = resolve(tmp, 'via-copy.txt');
    await holdReaderCopies();
    try {
      await browser.execute((dest: string) => {
        const w = window as any;
        w.__copyExport = { done: false, failure: null as string | null };
        w.__SPECTRA_TEST__.exportActiveAs(dest, 'txt')
          .then(() => { w.__copyExport.done = true; })
          .catch((e: unknown) => { w.__copyExport = { done: true, failure: String(e) }; });
      }, viaCopy);
      await browser.waitUntil(async () => (await readerCopiesWaiting()) === 1,
        { timeoutMsg: 'the export never reached its engine step on a copy' });
      expect(readerFolders(working)).toHaveLength(1);
    } finally {
      await releaseReaderCopies();
    }
    await browser.waitUntil(async () => (await browser.execute(() => (window as any).__copyExport)).done === true,
      { timeout: 60_000, timeoutMsg: 'the export never settled' });
    expect((await browser.execute(() => (window as any).__copyExport)).failure).toBeNull();
    expect(readerFolders(working)).toEqual([]);

    // The same export of the working copy itself, with no copy made.
    const direct = resolve(tmp, 'direct.txt');
    const r = await browser.executeAsync((file: string, output: string, done: (r: unknown) => void) => {
      (window as any).__SPECTRA_TEST__.engineRequestWithId('export_document', { file, output, fmt: 'txt' }, 5656001)
        .then(done).catch((e: unknown) => done(`ERROR:${String(e)}`));
    }, working, direct);
    expect(String(r)).not.toMatch(/^ERROR:/);
    expect(readFileSync(viaCopy).equals(readFileSync(direct))).toBe(true);
    expect(readFileSync(viaCopy, 'utf8')).toContain('quick brown fox');
  });

  it('exports an HTML file carrying the real text', async function () {
    this.timeout(120_000);
    const dest = resolve(tmp, 'out.html');
    await exportActiveAs(dest, 'html');
    expect(existsSync(dest)).toBe(true);
    expect(readFileSync(dest, 'utf-8')).toContain('quick brown fox');
  });
});
