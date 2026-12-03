import React, { createContext, useContext, useCallback, useState, useRef } from 'react';
import type { QueueItem } from '../components/OperationQueue';
import { app } from '../lib/tauri-bridge';
import { formattingLocale, tChrome, tChromeCount, tQueueOp } from '../i18n';
import { rawEngineMessage } from '../lib/engine-messages';
import { errorText } from '../lib/error-text';

interface QueueContextValue {
  items: QueueItem[];
  /** Track an async operation in the queue. Returns a promise that resolves when the operation completes. */
  track: (
    method: string,
    params: Record<string, unknown>,
    operation: () => Promise<unknown>,
  ) => Promise<unknown>;
  clear: () => void;
}

const QueueContext = createContext<QueueContextValue | null>(null);

/** The op NAME per engine method — a data table, so the i18n catalog gate
 * generates an `opqueue.op.<method>` key from every row (exported for it). */
export const FRIENDLY_NAMES: Record<string, string> = {
  merge: 'Merge',
  create_pdf: 'Create PDF',
  split: 'Split',
  add_attachment: 'Attach File',
  remove_attachment: 'Remove Attachment',
  make_portfolio: 'Convert to Portfolio',
  update_portfolio_member: 'Update Portfolio Member',
  rotate: 'Rotate',
  delete: 'Delete Pages',
  compress: 'Compress',
  optimize: 'Optimize',
  convert_pdfa: 'PDF/A',
  encrypt: 'Encrypt',
  decrypt: 'Decrypt',
  extract_text: 'Extract Text',
  set_metadata: 'Update Metadata',
  set_outline: 'Save Bookmarks',
  redact: 'Redact',
  search_text_regions: 'Search & Redact',
  watermark: 'Watermark',
  compare_text: 'Compare',
  compare_visual: 'Compare (visual)',
  apply_ocr_layer: 'Apply OCR Text',
  enhance_scan: 'Enhance Scans',
  recognize_music_run: 'Recognize Music',
  recognize_music_attach: 'Attach Score',
  set_page_boxes: 'Crop Pages',
  content_crop: 'Crop to Content',
  delete_page_image: 'Delete Image',
  delete_page_images: 'Delete Images',
  replace_page_image: 'Replace Image',
  transform_page_image: 'Move Image',
  transform_page_images: 'Move Images',
  crop_page_image: 'Crop Image',
  set_image_opacity: 'Adjust Image',
  add_page_image: 'Add Image',
  add_page_vector_graphic: 'Add Graphic',
  replace_text_run: 'Edit Text',
  convert_text_run: 'Edit Text',
  print: 'Print',
  export_document: 'Export',
  export_images: 'Export Images',
  verify_signatures: 'Verify Signatures',
  // NB: the descriptor below is a WHITELIST — the signing password is not
  // among the fields it copies, so it can't reach the queue or the log.
  sign_pdf: 'Sign',
  // Same property: only whitelisted (non-secret) fields reach the queue
  // label; the .pfx password stays out of every sink.
  generate_signer: 'Create Signer',
  list_inks: 'Read Inks',
  render_separations: 'Render Separations',
  set_field_lock: 'Set Field Lock',
  author_vertical_field_font: 'Set Field Direction',
  author_choice_appearance: 'Draw Option List',
  set_document_js: 'Edit Document JavaScript',
  set_initial_view: 'Set Initial View',
  set_advanced_properties: 'Set Document Properties',
  apply_accessibility_fixes: 'Fix Accessibility',
  set_document_language: 'Set Document Language',
  set_document_title: 'Set Document Title',
  set_field_description: 'Set Field Description',
  set_struct_props: 'Edit Tag',
  tag_page_content: 'Tag Page Content',
  move_struct_node: 'Move Tag',
  delete_struct_node: 'Delete Tag',
  add_struct_node: 'New Tag',
  grayscale: 'Convert to Grayscale',
  convert_cmyk: 'Convert to CMYK',
  convert_pdfx: 'Convert to PDF/X',
  distill: 'Convert PostScript to PDF',
  grant_accessibility_permission: 'Allow Accessibility Access',
  encrypt_pubkey: 'Encrypt with Certificates',
  decrypt_pubkey: 'Decrypt with Certificate',
  unlock: 'Remove Protection',
  sealed_plaintext: 'Decrypt for Editing',
  sealed_reseal: 'Re-encrypt Document',
  add_header_footer: 'Add Header & Footer',
  set_page_labels: 'Set Page Labels',
  set_page_tab_order: 'Set Tab Order',
  set_pdf_version: 'Set PDF Version',
  strip_metadata: 'Remove Metadata',
  sanitize_pdf: 'Remove Hidden Information',
  export_xfdf: 'Export Comments',
  import_xfdf: 'Import Comments',
  summarize_comments: 'Summarize Comments',
  delete_all_annotations: 'Delete All Comments',
  export_count_summary: 'Export Count Summary',
  create_portfolio: 'Create Portfolio',
  set_layer_visibility: 'Set Layer Visibility',
  apply_preflight_fixups: 'Apply Preflight Fixes',
  run_preflight_sweep: 'Preflight a Folder',
  list_simulation_profiles: 'Read Simulation Profiles',
  inspect_point: 'Read Ink Coverage',
  alias_ink: 'Alias Ink',
  compare_ink_transforms: 'Compare Ink Conversions',
  spot_to_process: 'Convert Spot to Process',
  list_printer_marks: 'Read Printer Marks',
  add_printer_marks: 'Add Printer Marks',
  remove_printer_marks: 'Remove Printer Marks',
  list_hairlines: 'Find Hairlines',
  fix_hairlines: 'Fix Hairlines',
  list_transparency: 'Find Transparency',
  list_outlines: 'Check Outline Conversion',
  flatten_transparency: 'Flatten Transparency',
  list_trap_presets: 'Read Trap Presets',
  assign_trap_presets: 'Assign Trap Presets',
  emit_trapping_setup: 'Write Trapping Setup',
  export_postscript: 'Export PostScript',
  set_table_headers: 'Set Table Headers',
  detect_tables: 'Detect Tables',
  list_named_destinations: 'Read Named Destinations',
  add_links: 'Add Links',
  set_link_url: 'Set Link Address',
  set_link_target: 'Set Link Target',
  set_link_appearance: 'Set Link Appearance',
  set_link_rect: 'Move Link',
  delete_link: 'Delete Link',
  find_url_links: 'Find Web Addresses',
  create_links_from_urls: 'Create Links from Web Addresses',
  check: 'Check PDF Structure',
  repair: 'Repair',
  rebuild: 'Rebuild',
  recover: 'Recover Pages',
  preview_structure_outline: 'Preview Bookmarks',
  outline_from_structure: 'Bookmarks from Structure',
  autotag: 'Tag Document',
  read_aloud_page: 'Read Page Aloud',
  list_threads: 'Read Articles',
  set_threads: 'Save Articles',
  save_redaction_marks: 'Save Redaction Marks',
  search_and_redact: 'Search & Redact',
  remove_redaction_residue: 'Remove Redaction Leftovers',
  fill_form_fields: 'Fill Form',
  reset_form_fields: 'Reset Form',
  export_form_data: 'Export Form Data',
  import_form_data: 'Import Form Data',
  set_widget_visibility: 'Set Field Visibility',
  set_field_actions: 'Set Field Actions',
  detect_form_fields: 'Detect Form Fields',
  create_detected_fields: 'Create Form Fields',
  prepare_form_fields: 'Prepare Form',
  analyze_scan: 'Analyze Scans',
  ocr_file: 'Recognize Text',
  batch_ocr: 'Batch OCR',
  remove_empty_folders: 'Remove Empty Folders',
  run_action: 'Run Guided Action',
  create_pdf_folders: 'Create PDFs from Folders',
  split_plan: 'Plan Split',
  list_page_images: 'Read Images',
  extract_page_image: 'Export Image',
  list_page_vectors: 'Read Graphics',
  delete_page_vector: 'Delete Graphic',
  transform_page_vector: 'Move Graphic',
  restyle_page_vector: 'Restyle Graphic',
  restyle_text_run: 'Restyle Text',
  list_text_paragraphs: 'Read Paragraphs',
  replace_paragraph_text: 'Edit Paragraph',
  merge_paragraph_with_previous: 'Join Paragraphs',
  add_text_box: 'Add Text',
  check_spelling: 'Check Spelling',
  printed_job: 'Prepare Print Job',
  // Renderer-side, not an engine method: the queue entry of a web capture.
  web_capture: 'Capture Web Page',
};

/**
 * Calls that pass no document: profile and preset catalogs, signing
 * credential listings, the stamp preview drawn on a blank page, the engine
 * liveness probe. The commit gate has nothing to protect for them, and running
 * it would flush pending page edits for opening a picker.
 *
 * `ink_settings_defaults` takes a `file` and reads it. It is hidden and
 * ungated only while no renderer call passes it one: a read of a workspace
 * document must see the pending page edits, so a caller that passes a file
 * makes it a named, gated method instead. tests/operation-queue.test.ts fails
 * on any call site in this list that passes a `file`.
 */
export const DOCUMENTLESS_METHODS = [
  'ping',
  'list_preflight_profiles',
  'validate_preflight_profile',
  'trap_preset_defaults',
  'validate_trap_preset',
  'ink_settings_defaults',
  'supported_export_formats',
  'list_pkcs11_certificates',
  'list_csc_credentials',
  'preview_stamp_appearance',
  'text_box_appearance',
  'print_preview_cleanup',
  'verify_pdf_engine',
] as const;

/** Methods that are internal lookups, not user-facing operations. */
// Reads. They are NOT user-facing operations, so they don't belong in the
// queue — and, more importantly, `useEngine.call` runs the COMMIT GATE for
// anything trackable, which would make merely LOOKING at a document flush its
// pending page edits to disk.
//
// `get_pdf_version` was missing from this list (found by the Properties
// e2e): every read of the PDF version — the Optimize pane's, and now the
// Properties dialog's — was queuing as an operation and gating a commit.
const INTERNAL_METHODS = new Set([
  // The startup capability check runs before the renderer's first-paint
  // confirmation. It has no document and is not a user-visible operation.
  'verify_pdf_engine',
  // The short steps around a music recognition; the run is the queue line.
  'recognize_music_prepare',
  'recognize_music_publish',
  'recognize_music_discard',
  'get_page_count',
  'get_page_info',
  'check_encrypted',
  // The open funnel's credential calls. Opening a document must not commit
  // another document's pending page edits, and the password never belongs in
  // a queue entry.
  'open_document',
  'open_document_attempt',
  'open_pubkey_document',
  'pubkey_reattach',
  'close_document',
  'document_permissions',
  // Save's reseal of a certificate-opened working copy runs after Save has
  // committed the page tier; it writes only a stage beside the copy.
  'pubkey_reseal',
  'get_metadata',
  'get_pdf_version',
  // The Properties dialog's three read-only tabs. Same hazard as
  // `get_pdf_version`: the dialog runs the commit gate ONCE on open, and a
  // per-read gate would flush pending page edits every time a tab is clicked.
  // The initial-view read also runs on every OPEN, where gating would commit
  // another document's pending edits merely because a file was opened.
  'get_initial_view',
  'get_advanced_properties',
  'list_document_fonts',
  'get_outline',
  // Reading the document's JavaScript is a pure lookup — trackable would
  // route it through the commit gate and flush pending page edits just for
  // opening the panel (the get_pdf_version/get_outline hazard).
  'list_document_js',
  // Fit indicator: a pure read despite taking a file
  // — it measures how NEW text would wrap, independent of page content, so
  // gating it would force-commit unrelated pending page edits on every
  // keystroke pause in the Add Text card (the exact get_pdf_version bug).
  'measure_text_box',
  // The GUI form read routes through the engine (`lib/forms.ts`). It is a
  // pure lookup that drives the FormsPanel + the on-canvas overlay on every
  // buffer change — gating it would flush the user's pending page edits to disk
  // just for showing a form's fields (the get_pdf_version/measure_text_box
  // hazard). Fills still go through the gated `fill_form_fields`.
  'read_form_fields',
  // The document-health ledger's collection, driven by every buffer change
  // for every open document (the read_form_fields case exactly). It reads the
  // working copy and writes nothing; gating it would flush the user's pending
  // page edits to disk merely because a document was opened, and queueing it
  // would list a passive check among the user's operations. The collection
  // itself runs in the health engine process, one run at a time through the
  // idle lane (`lib/engine-idle-lane.ts`), never in a window's engine
  // process; the row here holds if anything ever reaches it through the gated
  // path.
  'document_health',
  // The stepped spelling of the same collection: begin, one bounded batch per
  // step, end. Same reasoning, and the one the renderer actually calls.
  'document_health_begin',
  'document_health_step',
  'document_health_end',
  // Reading /PageLabels to seed the editor panel — a lookup, not an edit;
  // set_page_labels stays gated.
  'get_page_labels',
  // Enumerating the machine's installed fonts touches no document at
  // all — it names no file, so the commit gate and the per-file lock have
  // nothing to gate, and running it through the gate would make a font-picker
  // open wait for, or force, a page commit and list it as an operation.
  'list_system_fonts',
  // The spell checker's reads. Three of them name no file at all — the
  // dictionary listing, the editor's per-keystroke text check and a single
  // word's suggestions — so there is nothing for the gate or the per-file
  // lock to act on, and routing the editor's debounced check through the
  // gate would make each squiggle wait for, or force, a page commit.
  // Adding a user dictionary copies the user's own files and never touches a
  // document (the extract_attachment case). Reading /Lang seeds the panel's
  // default language on open, where gating would flush pending page edits
  // merely for looking (the get_pdf_version hazard). check_spelling itself
  // stays GATED: it must see the edits the user can see, and it is a
  // deliberate action, not a background read.
  'list_dictionaries',
  'check_text',
  'spelling_suggestions',
  'add_user_dictionary',
  'document_language',
  // Listing embedded attachments to seed the panel — a read; add/remove
  // (mutations) stay gated.
  'list_attachments',
  // Extracting an attachment writes it OUT to a user path; it never mutates the
  // document, so it must not gate/flush pending page edits.
  'extract_attachment',
  // Portfolio-ness + member list seeds the Portfolio panel AND the open-time
  // auto-check on every document — a read; gating it would flush pending page
  // edits just for opening a file (the get_pdf_version hazard).
  'get_portfolio',
  // The open-member extract writes a member OUT to the managed folder; like
  // extract_attachment it never mutates the document.
  'extract_member_to_dir',
  // Listing optional-content groups to seed the Layers panel — a read;
  // set_layer_visibility (mutation) stays gated.
  'list_layers',
  // Pure analysis that reads the bytes as they are. The Accessibility panel runs
  // the commit gate itself before this read, so its report carries a live
  // revision; a caller that skips the gate reads past pending page edits.
  'check_accessibility',
  // Listing markup annotations for the Comments overview — a read;
  // delete_all_annotations (mutation) stays gated.
  'list_annotations',
  // Passive redaction seed: read-only, but still serialized with publication.
  'list_redact_annotations',
  // The whole review model behind the Comments list and the summary dialog's
  // filter choices — a read on the same terms, and one the panel re-requests
  // on every sort or filter change, so gating it would flush the user's
  // pending page edits for changing a select (the list_annotations hazard).
  // summarize_comments WRITES a file and stays gated.
  'list_comments',
  // Preflight is pure print-production analysis — no mutation.
  'preflight',
  // Listing link regions to seed the Links panel — a read; set_link_url /
  // delete_link (mutations) stay gated.
  'list_links',
  // Reading the structure tree to seed the Tags + Reading Order panels — a
  // read; the set/move/delete/add tag mutations stay gated.
  'get_struct_tree',
  // The snap-geometry probe. A pure read, and the
  // get_pdf_version/measure_text_box hazard in its sharpest form: it refetches
  // whenever the workspace changes, and an ANNOTATION is a pending page edit,
  // so gating it would flush the user's just-drawn markup to disk the instant
  // they drew it (e2e regression: specs 87 and 88 lost their page-tier
  // annotations mid-suite). Correctness does NOT rest on the gate here — the
  // probe addresses the SOURCE file at `sourcePageIndex`, exactly the page
  // pdf.js rasterizes, so a pending reorder cannot mis-address it and a
  // pending rotation is applied by the same projection the raster gets.
  'list_page_geometry',
  // The hidden-information inventory. A pure read, and one that refetches
  // whenever its panel is open — an ANNOTATION is a pending page edit, so
  // gating it would flush the user's just-drawn markup to disk the instant
  // they drew it (the list_page_geometry hazard). `sanitize_pdf` replaces the
  // file's bytes and stays gated.
  'audit_hidden_information',
  // The per-category byte breakdown. A pure read on the same terms: it runs
  // when the Optimize panel opens and again on every buffer change, so gating
  // it would commit the user's pending page edits merely for looking.
  'audit_space_usage',
  // What a document's signatures permit. A structural read consulted before
  // every edit — gating it would flush the user's pending annotations to disk
  // merely to ask whether the edit may proceed (the audit_hidden_information
  // hazard). The edit that follows runs the gate itself.
  'signature_policy',
  // The effective-resolution summary behind the Images row and the Compress
  // panel's DPI context. A pure read that walks every page's content stream,
  // and one the Compress panel refetches on every buffer change — gating it
  // would commit the user's pending page edits merely for looking (the
  // audit_space_usage hazard).
  'summarize_image_resolution',
  // Compositing cached separation plates into a preview image. It names a
  // PLATE DIRECTORY, not a document — there is nothing for the commit gate to
  // gate, and routing it through would commit the user's pending page edits
  // on every ink checkbox.
  'composite_separations',
  ...DOCUMENTLESS_METHODS,
  // Reads of paths outside the workspace or of scratch extracts (folder
  // listings, cross-file search, OCR of a page raster), and background or
  // preview reads of a working copy whose caller gated on its own terms (OCR
  // for find, the print preview of bytes gated when the dialog opened).
  'list_source_folders',
  'search_in_files',
  'recognize',
  'recognize_raster',
  'print_preview',
  // Lends an open document's credential to its staging copy; writes no
  // document bytes.
  'share_document',
  // Runs INSIDE the page-tier commit through `callRaw`; a gated call would
  // re-enter the commit it belongs to.
  'transplant_incremental',
]);

export function isTrackableMethod(method: string): boolean {
  return !INTERNAL_METHODS.has(method);
}

function fileName(path: unknown): string {
  if (typeof path !== 'string') return '';
  return path.split(/[\\/]/).pop() || '';
}

/**
 * What a queue line SAYS, as data rather than as a finished
 * English sentence. The queue stores this descriptor and renders it at the
 * current language on every paint, while the operation LOG renders the same
 * descriptor pinned to English (a diagnostic sink).
 *
 * SECURITY, strengthened here: the descriptor is a WHITELIST of the few
 * values a label needs (a base file name, a page list, a count, a format).
 * The engine params — which for `sign_pdf` include the signing password and
 * for a token flow the PIN — are read once, synchronously, and never stored.
 * Previously the safety rested on the formatter's default branch happening
 * not to touch anything but `params.file`; now no param can reach the queue
 * unless it is named below.
 */
export interface QueueLabel {
  method: string;
  /** Base name of the operated file, if the label names one. */
  file?: string;
  fileA?: string;
  fileB?: string;
  /** Joined page list, or null for "every page". */
  pages?: string | null;
  ranges?: string | null;
  copies?: number;
  detail?: string;
  level?: string;
  fileCount?: number;
  regionCount?: number;
  fmt?: string;
  dpi?: string;
  angle?: number;
}

function pageList(pages: unknown): string | null {
  if (Array.isArray(pages)) return pages.join(',');
  if (typeof pages === 'string' && pages) return pages;
  return null;
}

/**
 * What an operation's RESULT adds to its record, as data rather than as a
 * sentence — the same whitelist discipline the label follows, so nothing the
 * engine returns can reach a sink unless it is named here.
 *
 * Redaction is the case that needs it: an image under a mark either loses the
 * marked PIXELS (the image stays, its unmarked area intact) or is removed
 * whole, and a run that reports only the number of regions cannot tell a user
 * which happened to a scanned page.
 */
export interface QueueOutcome {
  /** Images that kept their unmarked pixels and lost only the marked ones. */
  imagesModified: number;
  /** Of those, the ones that lost pixels past the mark: their compression
   * ties those pixels to the marked ones. */
  imagesWidened: number;
  /** Images taken away entirely. */
  imagesRemoved: number;
  /** Of those, the ones only partly marked whose compression ties every
   * pixel to the mark. */
  imagesRemovedForCompression: number;
}

/** The methods whose result carries the redactor's image counts. */
const REDACTING_METHODS = new Set(['redact', 'search_and_redact']);

function countOf(fields: Record<string, unknown>, key: string): number | null {
  const value = Number(fields[key] ?? 0);
  return Number.isFinite(value) ? Math.max(Math.trunc(value), 0) : null;
}

export function describeResult(method: string, result: unknown): QueueOutcome | null {
  if (!REDACTING_METHODS.has(method) || result === null || typeof result !== 'object') return null;
  const fields = result as Record<string, unknown>;
  const modified = countOf(fields, 'images_modified');
  const widened = countOf(fields, 'images_widened');
  const removed = countOf(fields, 'images_removed');
  const compressed = countOf(fields, 'images_removed_for_compression');
  if (modified === null || widened === null || removed === null || compressed === null) return null;
  if (modified === 0 && removed === 0) return null;
  return {
    imagesModified: modified,
    imagesWidened: Math.min(widened, modified),
    imagesRemoved: removed,
    imagesRemovedForCompression: Math.min(compressed, removed),
  };
}

/**
 * A finished operation's status text: "Complete", or "Complete" framed with
 * what a redaction did to its images. `lng` pins the language — the log
 * passes 'en'. Every piece is a catalog message; the list between them is the
 * language's own list pattern, never a hand-written separator.
 */
export function formatOutcome(outcome: QueueOutcome | null, lng?: string): string {
  const complete = tChrome('dialog.opqueue.complete', undefined, lng);
  if (!outcome) return complete;
  const parts: string[] = [];
  const exact = outcome.imagesModified - outcome.imagesWidened;
  const plain = outcome.imagesRemoved - outcome.imagesRemovedForCompression;
  if (exact > 0) parts.push(tChromeCount('dialog.opqueue.redactImagesEdited', exact, undefined, lng));
  if (outcome.imagesWidened > 0) {
    parts.push(tChromeCount('dialog.opqueue.redactImagesWidened', outcome.imagesWidened, undefined, lng));
  }
  if (plain > 0) parts.push(tChromeCount('dialog.opqueue.redactImagesRemoved', plain, undefined, lng));
  if (outcome.imagesRemovedForCompression > 0) {
    parts.push(
      tChromeCount('dialog.opqueue.redactImagesCompressed', outcome.imagesRemovedForCompression, undefined, lng),
    );
  }
  if (parts.length === 0) return complete;
  const detail = new Intl.ListFormat(formattingLocale(lng), { style: 'long', type: 'unit' }).format(parts);
  return tChrome('dialog.opqueue.outcome', { label: complete, detail }, lng);
}

/** Build the descriptor for an engine call. Pure, and the only place that
 * ever reads `params` on the queue's behalf. */
export function describeOperation(
  method: string,
  params: Record<string, unknown> = {},
): QueueLabel {
  const l: QueueLabel = { method, file: fileName(params.file) };
  switch (method) {
    case 'rotate':
      l.angle = Number(params.angle);
      l.pages = pageList(params.pages);
      break;
    case 'delete':
    case 'extract_text':
    case 'recognize_music_run':
      l.pages = pageList(params.pages);
      break;
    case 'print':
      l.pages = pageList(params.pages);
      l.copies = Number(params.copies);
      break;
    case 'split':
      l.ranges = typeof params.ranges === 'string' && params.ranges ? params.ranges : null;
      break;
    case 'compress':
      l.detail = typeof params.quality === 'string' && params.quality ? params.quality : 'ebook';
      break;
    case 'convert_pdfa':
      l.level = typeof params.level === 'string' && params.level ? params.level : '2b';
      break;
    case 'merge':
      l.fileCount = Array.isArray(params.files) ? params.files.length : 0;
      break;
    case 'redact':
      l.regionCount = Array.isArray(params.regions) ? params.regions.length : 0;
      break;
    case 'compare_text':
      l.fileA = fileName(params.file_a);
      l.fileB = fileName(params.file_b);
      break;
    case 'export_document':
      l.fmt = String(params.fmt ?? '').toUpperCase();
      break;
    case 'export_images':
      l.fmt = String(params.fmt ?? '').toUpperCase();
      l.dpi = String(params.dpi ?? '');
      break;
    default:
      break;
  }
  return l;
}

/** Render a descriptor. `lng` pins the language — the log passes 'en'. */
export function formatQueueLabel(l: QueueLabel, lng?: string): string {
  const op = tQueueOp(l.method, FRIENDLY_NAMES[l.method] || l.method, lng);
  const file = l.file ?? '';
  const pages =
    l.pages === null || l.pages === undefined
      ? tChrome('dialog.opqueue.allPages', undefined, lng)
      : tChrome('dialog.opqueue.pageList', { pages: l.pages }, lng);

  switch (l.method) {
    case 'rotate': {
      const dir =
        l.angle === 90
          ? tChrome('dialog.opqueue.cw', undefined, lng)
          : l.angle === 270
            ? tChrome('dialog.opqueue.ccw', undefined, lng)
            : tChrome('dialog.opqueue.degrees', { angle: Number(l.angle) }, lng);
      return tChrome('dialog.opqueue.rotate', { op, dir, pages, file }, lng);
    }
    case 'delete':
    case 'extract_text':
    case 'recognize_music_run':
      return tChrome('dialog.opqueue.pages', { op, pages, file }, lng);
    case 'print':
      return Number(l.copies) > 1
        ? tChrome('dialog.opqueue.printCopies', {
            op, pages, copies: Number(l.copies), file,
          }, lng)
        : tChrome('dialog.opqueue.pages', { op, pages, file }, lng);
    case 'split':
      return tChrome('dialog.opqueue.ranges', {
        op,
        ranges: l.ranges ?? tChrome('dialog.opqueue.allPages', undefined, lng),
        file,
      }, lng);
    case 'compress':
      return tChrome('dialog.opqueue.detail', { op, detail: l.detail ?? '', file }, lng);
    case 'convert_pdfa':
      return tChrome('dialog.opqueue.level', { op, level: l.level ?? '', file }, lng);
    case 'encrypt':
    case 'decrypt':
    case 'set_metadata':
      return tChrome('dialog.opqueue.file', { op, file }, lng);
    case 'merge':
      return tChromeCount('dialog.opqueue.mergeFiles', l.fileCount ?? 0, { op }, lng);
    case 'redact':
      return tChromeCount('dialog.opqueue.redactRegions', l.regionCount ?? 0, { op, file }, lng);
    case 'compare_text':
      return tChrome('dialog.opqueue.compare', { op, a: l.fileA ?? '', b: l.fileB ?? '' }, lng);
    case 'export_document':
      return tChrome('dialog.opqueue.format', { op, fmt: l.fmt ?? '', file }, lng);
    case 'export_images':
      return tChrome('dialog.opqueue.formatDpi', {
        op, fmt: l.fmt ?? '', dpi: l.dpi ?? '', file,
      }, lng);
    default:
      return file
        ? tChrome('dialog.opqueue.file', { op, file }, lng)
        : tChrome('dialog.opqueue.plain', { op }, lng);
  }
}

/** The item list with `item` added, or put in place of the one sharing its
 * id — an operation keeps one line from start to finish. */
export function upsertQueueItem(items: QueueItem[], item: QueueItem): QueueItem[] {
  return items.some((existing) => existing.id === item.id)
    ? items.map((existing) => (existing.id === item.id ? item : existing))
    : [...items, item];
}

/** Where a tracked operation's record goes: the queue's item list and the
 * operation log. */
export interface QueueSinks {
  /** Add the item, or replace the one with the same id. */
  put: (item: QueueItem) => void;
  log: (line: string) => void;
  now: () => number;
}

/**
 * Run one operation under the queue: a running item first, then the
 * finished one — with what the result says it did — or the failure, and one
 * log line either way.
 */
export function runTracked(
  id: string,
  method: string,
  params: Record<string, unknown>,
  operation: () => Promise<unknown>,
  sinks: QueueSinks,
): Promise<unknown> {
  const startTime = sinks.now();
  // Read `params` ONCE, here, into the whitelisted descriptor — nothing
  // else about the call is retained (see describeOperation's note).
  const label = describeOperation(method, params);
  sinks.put({ id, label, status: 'running', message: '', outcome: null, startTime });

  // The log is a DIAGNOSTIC sink and stays English regardless of the UI
  // language (the same boundary the engine's own messages sit on).
  const logLine = (status: string, detail: string, endTime: number) => {
    const ts = new Date(startTime).toISOString();
    const elapsed = ((endTime - startTime) / 1000).toFixed(1);
    const english = formatQueueLabel(label, 'en');
    sinks.log(`${ts} [${status}] ${english} — ${detail} (${elapsed}s)`);
  };

  // Call immediately so the operation starts in the same turn as the running
  // row, but normalize setup throws into the same error path as a rejection.
  let pending: Promise<unknown>;
  try {
    pending = operation();
  } catch (error) {
    pending = Promise.reject(error);
  }
  return pending.then(
    (result) => {
      const endTime = sinks.now();
      const outcome = describeResult(method, result);
      sinks.put({ id, label, status: 'done', message: '', outcome, startTime, endTime });
      logLine('OK', formatOutcome(outcome, 'en'), endTime);
      return result;
    },
    (err) => {
      // The queue LINE renders in the UI language; the LOG stays English
      // (an engine refusal keeps its original text in the
      // diagnostic sink, exactly as the label above passes `lng: 'en'`).
      const endTime = sinks.now();
      const message = errorText(err);
      sinks.put({ id, label, status: 'error', message, outcome: null, startTime, endTime });
      logLine('ERROR', rawEngineMessage(err), endTime);
      throw err;
    },
  );
}

export function QueueProvider({ children }: { children: React.ReactNode }): React.ReactElement {
  const [items, setItems] = useState<QueueItem[]>([]);
  const idCounter = useRef(0);

  const track = useCallback((
    method: string,
    params: Record<string, unknown>,
    operation: () => Promise<unknown>,
  ) => {
    const id = String(++idCounter.current);
    return runTracked(id, method, params, operation, {
      put: (item) => setItems((prev) => upsertQueueItem(prev, item)),
      log: (line) => {
        app.appendOperationLog(line).catch(() => {});
      },
      now: () => Date.now(),
    });
  }, []);

  const clear = useCallback(() => setItems([]), []);

  return (
    <QueueContext.Provider value={{ items, track, clear }}>
      {children}
    </QueueContext.Provider>
  );
}

export function useOperationQueue(): QueueContextValue {
  const ctx = useContext(QueueContext);
  if (!ctx) throw new Error('useOperationQueue must be used within QueueProvider');
  return ctx;
}
