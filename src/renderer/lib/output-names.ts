/**
 * The name a "write the result to a new file" save dialog opens on.
 *
 * A bare `compressed.pdf` loses the only thing the reader needed the name to
 * carry — which document it came from — and lands every such result in one
 * folder under one name, so the second run of any operation proposes
 * overwriting the first run's output on a different document. The suggestion
 * is a DEFAULT: the dialog is still a dialog, and nothing here forces a name.
 *
 * Repeating an operation deliberately repeats the suffix
 * (`report_compressed_compressed.pdf`). Collapsing it would propose a name the
 * previous run already wrote, which turns a suggestion into an overwrite
 * prompt on the user's own earlier output.
 */

/** Everything before the LAST dot, or the whole name when it has no extension.
 * A leading dot is part of the name, not an empty base. */
export function fileBaseName(name: string): string {
  const dot = name.lastIndexOf('.');
  return dot > 0 ? name.slice(0, dot) : name;
}

/**
 * `report.pdf` + `compressed` → `report_compressed.pdf`.
 *
 * With no source name (no document, or a name that is nothing but an
 * extension) the suffix stands alone, which is the behaviour every one of
 * these dialogs had before.
 */
export function suffixedOutputName(
  sourceName: string | null | undefined,
  suffix: string,
  ext = 'pdf',
): string {
  const base = fileBaseName((sourceName ?? '').trim());
  return base ? `${base}_${suffix}.${ext}` : `${suffix}.${ext}`;
}

// Controls, invisible format characters (the bidirectional overrides and
// isolates among them, which can make `exe.txt` draw as `txt.exe`) and line
// or paragraph separators. The zero-width non-joiner and joiner (U+200C,
// U+200D) stay: Persian and the Indic scripts spell words with them, and they
// reorder nothing.
const HIDDEN_CHARACTERS = /(?![\u200c\u200d])[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu;

/**
 * The name a save dialog opens on for a file that came out of a PDF — an
 * attachment or a portfolio member. The document supplies that name, so it may
 * carry folders (`..\..\Startup\x.bat`), a drive (`C:x`), a leading dot that
 * hides the file or walks up a folder, or characters that make the name read
 * as something else. Only a plain file name in the folder the user picks is
 * proposed. The name the engine extracts by is unchanged.
 */
export function attachmentSaveName(name: string): string {
  const visible = name.replace(HIDDEN_CHARACTERS, '');
  const last = visible.split(/[\\/]/).pop() ?? '';
  const plain = last
    .replace(/^[A-Za-z]:/, '')
    // Windows drops trailing dots and spaces itself; a leading run would
    // hide the file or name a parent folder.
    .replace(/^[\s.]+/, '')
    .replace(/[\s.]+$/, '');
  return plain || 'attachment';
}
