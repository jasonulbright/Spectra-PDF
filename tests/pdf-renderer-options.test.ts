// The options every document is loaded with. The file is untrusted, so pdf.js
// must not build live XFA HTML from it.
import { describe, expect, it, vi } from 'vitest';

const getDocument = vi.hoisted(() => {
  (globalThis as { document?: unknown }).document ??= { baseURI: 'http://localhost/' };
  return vi.fn(() => ({
    promise: Promise.resolve({}),
    destroy: async () => {},
  }));
});

vi.mock('pdfjs-dist/build/pdf.worker.min.mjs?url', () => ({ default: 'worker.js' }));
vi.mock('pdfjs-dist', () => ({
  GlobalWorkerOptions: {},
  PDFWorker: class { promise = Promise.resolve(); destroy(): void {} },
  getDocument,
}));

import { loadDocument } from '../src/renderer/lib/pdfRenderer';

describe('loadDocument', () => {
  it('turns off XFA rendering', async () => {
    await loadDocument(new Uint8Array([1, 2, 3]));
    expect(getDocument).toHaveBeenCalledTimes(1);
    expect(getDocument.mock.calls[0]).toEqual([expect.objectContaining({ enableXfa: false })]);
  });

  it('keeps it off when a password is given', async () => {
    getDocument.mockClear();
    await loadDocument(new Uint8Array([1]), 'secret');
    expect(getDocument.mock.calls[0]).toEqual([
      expect.objectContaining({ enableXfa: false, password: 'secret' }),
    ]);
  });
});
