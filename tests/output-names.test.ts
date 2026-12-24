// What a "write the result to a new file" dialog opens on. Pure, because the
// dialogs themselves are not testable and a wrong suggestion silently proposes
// overwriting an unrelated document's output.
import { describe, expect, it } from 'vitest';
import { attachmentSaveName, fileBaseName, suffixedOutputName } from '../src/renderer/lib/output-names';

describe('fileBaseName', () => {
  it('drops the last extension', () => {
    expect(fileBaseName('report.pdf')).toBe('report');
    expect(fileBaseName('report.final.pdf')).toBe('report.final');
  });

  it('keeps a name that has no extension', () => {
    expect(fileBaseName('report')).toBe('report');
  });

  // A leading dot is part of the name, not an empty base.
  it('keeps a dotfile whole', () => {
    expect(fileBaseName('.hidden')).toBe('.hidden');
  });
});

describe('suffixedOutputName', () => {
  it('carries the source name into the suggestion', () => {
    expect(suffixedOutputName('report.pdf', 'compressed')).toBe('report_compressed.pdf');
    expect(suffixedOutputName('Q3 Accounts.pdf', 'optimized')).toBe('Q3 Accounts_optimized.pdf');
  });

  it('takes the extension when the result is not a PDF', () => {
    expect(suffixedOutputName('report.pdf', 'text', 'txt')).toBe('report_text.txt');
  });

  // The behaviour every one of these dialogs had before a source was known.
  it('stands the suffix alone with no source', () => {
    expect(suffixedOutputName(undefined, 'compressed')).toBe('compressed.pdf');
    expect(suffixedOutputName(null, 'compressed')).toBe('compressed.pdf');
    expect(suffixedOutputName('   ', 'compressed')).toBe('compressed.pdf');
  });

  // Deliberate: collapsing it would propose the name the previous run already
  // wrote, turning a suggestion into an overwrite prompt on the user's output.
  it('repeats the suffix when the operation is repeated', () => {
    expect(suffixedOutputName('report_compressed.pdf', 'compressed')).toBe(
      'report_compressed_compressed.pdf',
    );
  });
});

describe('attachmentSaveName', () => {
  it('keeps a plain name as it is', () => {
    expect(attachmentSaveName('invoice 2026.xlsx')).toBe('invoice 2026.xlsx');
  });

  it('drops folders, whichever separator the document used', () => {
    expect(attachmentSaveName('a/b/c.txt')).toBe('c.txt');
    expect(attachmentSaveName('C:\\Users\\x\\AppData\\Startup\\run.bat')).toBe('run.bat');
    expect(attachmentSaveName('..\\..\\evil.bat')).toBe('evil.bat');
    expect(attachmentSaveName('../../etc/passwd')).toBe('passwd');
  });

  it('drops a drive prefix with no separator after it', () => {
    expect(attachmentSaveName('C:notes.txt')).toBe('notes.txt');
  });

  it('never proposes a hidden file or a parent folder', () => {
    expect(attachmentSaveName('.bashrc')).toBe('bashrc');
    expect(attachmentSaveName('..')).toBe('attachment');
    expect(attachmentSaveName('a/..')).toBe('attachment');
    expect(attachmentSaveName('report.')).toBe('report');
  });

  it('removes direction overrides and other invisible characters', () => {
    // U+202E before `txt.exe` makes the name draw as `invoiceexe.txt`.
    expect(attachmentSaveName('invoice\u202Etxt.exe')).toBe('invoicetxt.exe');
    expect(attachmentSaveName('\u2066a\u2069\u200E\u200Fb\u202A\u202C.pdf')).toBe('ab.pdf');
    expect(attachmentSaveName('line\nbreak\u0000.txt')).toBe('linebreak.txt');
    // A hidden character cannot keep a separator from being seen.
    expect(attachmentSaveName('..\u200B/x.txt')).toBe('x.txt');
  });

  it('keeps the joiners that spell Persian and Indic words', () => {
    const persian = '\u0645\u06cc\u200c\u062e\u0648\u0627\u0647\u0645.pdf';
    expect(attachmentSaveName(persian)).toBe(persian);
    expect(attachmentSaveName('\u0915\u094d\u200d\u0937.pdf')).toBe('\u0915\u094d\u200d\u0937.pdf');
  });

  it('falls back when nothing usable is left', () => {
    expect(attachmentSaveName('')).toBe('attachment');
    expect(attachmentSaveName('   ')).toBe('attachment');
    expect(attachmentSaveName('folder/')).toBe('attachment');
    expect(attachmentSaveName('\u202E')).toBe('attachment');
  });
});
