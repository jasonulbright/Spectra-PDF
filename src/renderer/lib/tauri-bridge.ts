/**
 * Tauri IPC bridge — typed wrappers around invoke() and listen().
 * All renderer code imports from here for backend communication.
 */
import { Channel, invoke } from '@tauri-apps/api/core';
import { withFileLock } from './engine-lock';
import { withFileSave } from './file-save-barrier';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { UpdatePrefs, UpdateStatus } from './update-check';
import type { CloseOutcome } from './close-writes';
import type {
  ScanEvent,
  ScanResult,
  ScanSettings,
  ScannerCapabilities,
  ScannerList,
} from './scan';
import type { ClipboardReadResult } from './clipboard-source';
import type { RecentPathStatus } from './recent-files';
import type { CaptureRequest, CaptureResult } from './web-capture';
import {
  readFile as fsReadFile,
  exists as fsExists,
  writeFile as fsWriteFile,
  rename as fsRename,
  remove as fsRemove,
} from '@tauri-apps/plugin-fs';
import { runCommitGate } from './commit-gate';

// ── Engine (Python sidecar) ───────────────────────────────────────────────

export const engine = {
  /** This window's engine worker started (true) or finished starting. */
  onStarting: (callback: (starting: boolean) => void) =>
    listen<boolean>('engine:starting', (event) => callback(event.payload)),

  /** How many engine writes are running now, in every window. */
  writesInFlight: () => invoke<number>('engine_writes_in_flight'),

  /** Every change in the count of engine writes running. */
  onWritesInFlight: (callback: (count: number) => void) =>
    listen<number>('engine:writesInFlight', (event) => callback(event.payload)),

  /** The reason Windows shows while a logoff or shutdown waits on a write. */
  setShutdownBlockReason: (text: string) => invoke('set_shutdown_block_reason', { text }),

  /** A closed window's write was stopped at the drain deadline; the
   * payload is how many writes were cut. */
  onWriteStopped: (callback: (count: number) => void) =>
    listen<number>('engine:writeStopped', (event) => callback(event.payload)),

  /** A replaced worker refused a document's credential; the payload names
   * its working copy. */
  onCredentialLost: (callback: (workingPath: string) => void) =>
    listen<{ path: string }>('engine:credential-lost', (event) => callback(event.payload.path)),

  /** Send a JSON-RPC request to the interactive engine. The window's worker
   * starts on its first request. */
  request: (req: object) => invoke('send_to_engine', { request: req }),

  /** Send a JSON-RPC request to the HEALTH worker — a second sidecar with a
   * wall-clock deadline and a kill, so an inspection of a hostile document
   * cannot sit in front of the user's work. Same protocol and same id routing;
   * its responses arrive on the same `engine:response` event, addressed to the
   * window that asked. */
  healthRequest: (req: object) => invoke('send_to_health_engine', { request: req }),

  /** Ask the interactive engine to stop one of THIS window's requests, named
   * by the id this renderer issued. Resolves false when no such request is in
   * flight. The request still answers under its own id. */
  cancelRequest: (id: number) => invoke<boolean>('cancel_engine_request', { id }),

  /** Listen for JSON-RPC responses from the engine. Rust addresses each one
   * to the window that sent the request, so a response can never satisfy
   * another window's pending entry for the same id. */
  onResponse: (callback: (response: unknown) => void) => {
    return listen<unknown>('engine:response', (event) => callback(event.payload));
  },
};

// ── Window ownership ──────────────────────────────────────────────────────

export interface ClaimResult {
  granted: boolean;
  owner: string;
  /** The folder a run of `owner` is writing, when that run refused the claim;
   * empty otherwise. */
  folder: string;
}

/** A record the launch reads before any window exists, which it could not
 * read. */
export interface UnreadableRecord {
  record: 'session' | 'startup';
  /** Where the unread bytes were moved, or null when they are still under the
   * record's own name. */
  keptAs: string | null;
}

/** What claiming the folders of one run answered. `token` is a number exactly
 * when `granted` is true. */
export type RunClaimResult =
  | { granted: true; owner: string; sameWindow: boolean; folder: string; document: string; token: number }
  | { granted: false; owner: string; sameWindow: boolean; folder: string; document: string; token: null };

/** What handing a document to another window did.
 *
 * `transferred` — the window named by `label` owns it and its open is queued.
 * `tornOff` — the same, into a window built for it.
 * `sameWindow` — the pointer never left home; nothing moved.
 * `refused` — `owner` still holds the path; the document has not gone anywhere.
 *
 * A move that reports anything but `transferred` or `tornOff` must leave the
 * document open where it is: closing the tab on a refusal loses it. */
export interface TabDragResult {
  outcome: 'transferred' | 'tornOff' | 'sameWindow' | 'refused';
  label: string;
  owner: string;
}

/** A handover that has happened and not yet been reported.
 *
 * `outcome` is what the commit will say. The destination is decided under the
 * far side's lock and HELD against re-resolution until the token is spent, so
 * the document can be written back over the user's own file in between knowing
 * where it is going. A `token` of zero holds nothing: there is no commit to
 * make, no cancel to make, and no file to write. */
export interface TabDragReservation extends TabDragResult {
  token: number;
}

/** A point or box in PHYSICAL screen pixels — the only coordinate space the
 * strip registry speaks, because it is the only one every window agrees on. */
export interface PhysicalScreenPoint {
  x: number;
  y: number;
}

export interface PhysicalScreenRect extends PhysicalScreenPoint {
  width: number;
  height: number;
}

/** A File Explorer verb's selection, carried to one window. */
export interface ShellCreate {
  action: 'convert' | 'combine';
  paths: string[];
  /** Selected items the handler could not pass on. */
  skipped: number;
}

export interface PendingOpen {
  files: string[];
  merge: boolean;
  index: number | null;
  handover?: { token: number; from: string };
  /** Present only for a File Explorer verb; `files` is empty then. */
  create?: ShellCreate;
  /** A File Explorer verb whose selection could not be read: the reason.
   * `files` is empty then. */
  shellRefused?: string;
}

/** The File Explorer menu registration as Preferences shows it. */
export interface ShellMenuStatus {
  mechanism: 'sparse' | 'classic' | 'none';
  registered: boolean;
  visible: boolean;
  managed: boolean;
  container: 'installed' | 'portable';
  otherCopy: boolean;
  /** Raw Windows error text of the last registration attempt. */
  error: string | null;
}

/** The File Explorer context-menu commands. */
export const shellMenu = {
  getStatus: () => invoke<ShellMenuStatus>('get_shell_menu_status'),
  setEnabled: (enabled: boolean) => invoke<ShellMenuStatus>('set_shell_menu_enabled', { enabled }),
  /** The language the verb labels follow. */
  setLanguage: (lng: string) => invoke<void>('set_shell_menu_language', { lng }),
  checkDisabled: () => invoke<boolean>('check_explorer_menu_disabled'),
  /** The launch-time repair failure, or "". Reading it clears it. */
  repairNotice: () => invoke<string>('shell_menu_repair_notice'),
};

/** The cross-window tab drag. The source window streams the pointer here and
 * Rust answers the two questions a renderer cannot: whose strip is under the
 * cursor, and who owns the document after the release. Only the PATH ever
 * crosses — page and document ids are minted against a per-window generation
 * counter, so the same id string names a different physical page in each. */
export const tabDrag = {
  /** Publish this window's strip box, in physical pixels RELATIVE to the
   * window: the screen origin is read on the far side, under the lock it
   * re-anchors with, so no rect is assembled from two positions sampled at
   * different moments. A box with no area forgets the strip, which is how a
   * window with no visible strip stops taking drops. */
  registerStrip: (rect: PhysicalScreenRect) =>
    invoke<void>('register_strip_rect', {
      x: rect.x,
      y: rect.y,
      width: rect.width,
      height: rect.height,
    }),
  /** Follow the pointer; resolves to the window now drawing an insertion
   * caret, or null. The caret itself is painted by that window from its own
   * `onHover`, so the source never paints into a target. */
  track: (point: PhysicalScreenPoint) =>
    invoke<string | null>('tabdrag_track', { screenX: point.x, screenY: point.y }),
  /** Abandon a drag. Nothing crosses; the caret stops being drawn. */
  cancel: () => invoke<void>('tabdrag_cancel'),
  /** Resolve a release and HOLD what it resolved to.
   *
   * The claim and the queued open move here, under the far side's lock, and
   * stay held under the returned token: the document is written back over the
   * user's own path between this call and the commit, and a destination
   * re-resolved after that write would leave a document saved and its history
   * discarded for a move that never happened. Asking twice is what made that
   * possible, so the answer is held rather than repeated. */
  reserve: (path: string, point: PhysicalScreenPoint) =>
    invoke<TabDragReservation>('tabdrag_reserve', {
      path,
      screenX: point.x,
      screenY: point.y,
    }),
  /** Pop one document into a window built for it — Window ▸ Move to New
   * Window. The same handover, minus the drop point; the window is built
   * hidden and appears only when the handover is committed. */
  reserveNewWindow: (path: string) =>
    invoke<TabDragReservation>('tabdrag_reserve_new_window', { path }),
  /** Report a held handover and deliver it. A destination destroyed since the
   * reservation was taken has already handed the document back, and this is
   * where the source hears it — as a refusal, with its tab still the only
   * copy. */
  commit: (token: number) => invoke<TabDragResult>('tabdrag_commit', { token }),
  /** Undo a held handover the source is not going to commit — the write a move
   * costs failed, so the document must not arrive anywhere. */
  release: (token: number) => invoke<TabDragResult>('tabdrag_release', { token }),
  /** Confirm that the receiving renderer opened the handed-over path, or
   * return it to its source when the open was refused. */
  completeOpen: (token: number, opened: boolean) =>
    invoke<void>('tabdrag_complete_open', { token, opened }),
  /** `x` is physical pixels from THIS window's own strip's left edge. */
  onHover: (callback: (x: number) => void) =>
    listen<{ x: number }>('tabdrag://hover', (event) => callback(event.payload.x)),
  onLeave: (callback: () => void) => listen('tabdrag://leave', () => callback()),
  /** A document coming back from a handover that was reported as done and then
   * undone — the window it went to was destroyed before it ever opened it.
   * Ownership is already back here; what arrives is the instruction to put the
   * document on screen again. Only the path crosses. */
  onReturned: (callback: (path: string) => void) =>
    listen<{ path: string }>('tabdrag://returned', (event) => callback(event.payload.path)),
  /** The insertion gap this window is painting for someone else's drag,
   * derived from its OWN tabs. A drop resolves to the index last reported by
   * the window it lands in; the far side clears it with the caret. */
  hoverIndex: (index: number) => invoke<void>('tabdrag_hover_index', { index }),
  /** This window's tab order, published whenever it changes. Data only: the
   * quit capture reads the LAST published order and never waits for one. */
  setTabOrder: (paths: string[]) => invoke<void>('set_tab_order', { paths }),
};

/** Paths and output folders this window holds. The arbiter is Rust managed
 * state — one process, one table — and every claim is released when the
 * window is destroyed, so a hung renderer cannot wedge a path. */
export const claims = {
  claim: (path: string, mode: 'write' | 'read') =>
    invoke<ClaimResult>('claim_document', { path, mode }),
  downgradeToRead: (path: string) =>
    invoke<ClaimResult>('downgrade_document_to_read', { path }),
  release: (path: string) => invoke<void>('release_document', { path }),
  /** Claim every folder one run writes: all of them, or none. */
  claimOutputRoots: (paths: string[]) =>
    invoke<RunClaimResult>('claim_output_roots', { paths }),
  /** Give back the folders of the run `token` names. */
  releaseOutputRoots: (token: number) => invoke<void>('release_output_roots', { token }),
};

// ── File dialogs ──────────────────────────────────────────────────────────

// Dialogs are OS-modal (parented in Rust), but modality lands a beat after
// the click — guard here too instead of stacking another. Read pickers may
// share a result; an output picker grants its answer to exactly one caller.
let openDialogInflight: Promise<string[]> | null = null;
let saveDialogInflight: Promise<string | null> | null = null;
let createPdfDialogInflight: Promise<string[]> | null = null;

/** The window that has a picked output path open as a document. */
export interface OutputHolder {
  owner: string;
  sameWindow: boolean;
}

/** Tells the user a picked output is an open document. Unset, such an
 * answer reads as a cancelled dialog. */
let heldOutputReporter: ((path: string, holder: OutputHolder) => Promise<void>) | null = null;

export function setHeldOutputReporter(
  report: ((path: string, holder: OutputHolder) => Promise<void>) | null,
): void {
  heldOutputReporter = report;
}

/** A PKCS#11 module the system registered: its registration name and library. */
export interface Pkcs11Module {
  name: string;
  path: string;
}

/** One row of the Windows certificate store's signing-capable certificates. */
export interface StoreCertificate {
  thumbprint: string;
  subject: string;
  issuer: string;
  not_after: string;
  eku: string[];
  hardware_backed: boolean;
  machine_store: boolean;
}

/** Why `list_store_certificates` refused, as the command serializes it. */
export interface StoreReadErrorPayload {
  reason: 'open-failed' | 'unsupported';
  code: string | null;
  message: string;
}

/** What a pinned certificate-store enumeration answers with. `delayMs` holds
 * the answer back, so the window before a read lands can be observed. */
export type StoreCertificateAnswer =
  | { rows: StoreCertificate[]; delayMs?: number }
  | { error: StoreReadErrorPayload; delayMs?: number };

let pinnedStoreCertificates: StoreCertificateAnswer | null = null;

/**
 * Test seam: pin what the certificate-store enumeration answers.
 *
 * An empty store and a store that refuses cannot be arranged from outside: a
 * suite may not delete the machine's own certificates, and
 * `__TAURI_INTERNALS__.invoke` is non-writable, so the IPC cannot be stubbed
 * from the page. The pin sits in the module the shipped code already reads and
 * is reached only from the harness, which exists only in a `VITE_E2E` build.
 * `null` unpins and the next read goes to Windows for real.
 */
export function pinStoreCertificates(answer: StoreCertificateAnswer | null): void {
  pinnedStoreCertificates = answer;
}

export const dialog = {
  openFiles: () => {
    if (!openDialogInflight) {
      openDialogInflight = invoke<string[]>('open_files_dialog').finally(() => {
        openDialogInflight = null;
      });
    }
    return openDialogInflight;
  },
  /** `ownPath` is the one open document the answer may name: Save As of that
   * document onto its own file. */
  saveFile: (options?: { defaultPath?: string; ownPath?: string }) => {
    // A chosen output authorizes ONE caller's write. Sharing this promise
    // lets another intent overwrite the first caller's output without its
    // own picker/overwrite confirmation. Treat overlap as cancellation;
    // the original caller retains its dialog and the next idle call may ask.
    if (saveDialogInflight) return Promise.resolve(null);
    // An answer naming an open document is never returned: writing there
    // leaves that document's working copy holding the old bytes, and its next
    // save writes them back over the new file. The user is told and asked again.
    const pick = async (): Promise<string | null> => {
      for (;;) {
        const path = await invoke<string | null>('save_file_dialog', {
          defaultPath: options?.defaultPath,
        });
        if (path === null) return null;
        const holder = await invoke<OutputHolder | null>('output_holder', {
          path,
          ownPath: options?.ownPath ?? null,
        });
        if (holder === null) return path;
        if (!heldOutputReporter) return null;
        await heldOutputReporter(path, holder);
      }
    };
    saveDialogInflight = pick().finally(() => {
      saveDialogInflight = null;
    });
    return saveDialogInflight;
  },
  /** Pick a PKCS#12 (.pfx/.p12) signer file. Returns null if cancelled. */
  pickCertificate: () => invoke<string | null>('pick_certificate_file'),
  /** Pick one or more Create PDF sources (images, Office, text, web,
   * PostScript and PDFs). Serialized like openFiles/saveFile — modality lands
   * a beat after the click, so a rapid second click must join the open dialog,
   * not stack another (regression: the single-file version this replaces
   * was added without the guard the comment above exists to explain). */
  pickCreatePdfSources: () => {
    if (!createPdfDialogInflight) {
      createPdfDialogInflight = invoke<string[]>('pick_create_pdf_sources').finally(() => {
        createPdfDialogInflight = null;
      });
    }
    return createPdfDialogInflight;
  },
  pickPemFile: () => invoke<string | null>('pick_pem_file'),
  pickIccFile: () => invoke<string | null>('pick_icc_file'),
  pickPkcs11Module: () => invoke<string | null>('pick_pkcs11_module'),
  /** The PKCS#11 modules the system registered (p11-kit on Linux); empty
   * where no such registry exists. */
  listPkcs11Modules: () => invoke<Pkcs11Module[]>('list_pkcs11_modules'),
  /**
   * Certificates in the Windows certificate store that can sign a document.
   *
   * Read-only and key-free: the rows describe certificates, and the only
   * thing a signing request later carries is a thumbprint. Enumeration runs
   * under a silent context, so opening the picker never raises a PIN prompt.
   */
  /** Rejects with a `StoreReadErrorPayload` when the store refuses, and with
   * whatever the IPC layer produced when the command itself cannot run. */
  listStoreCertificates: (): Promise<StoreCertificate[]> => {
    const pinned = pinnedStoreCertificates;
    if (pinned) {
      return new Promise((resolve, reject) => {
        setTimeout(() => {
          if ('error' in pinned) reject(pinned.error);
          else resolve(pinned.rows);
        }, pinned.delayMs ?? 0);
      });
    }
    return invoke<StoreCertificate[]>('list_store_certificates');
  },
  /**
   * Sign in to a remote signing service in the SYSTEM BROWSER (RFC 8252) and
   * return the authorization code its redirect carried.
   *
   * The dance is native-side because it needs a loopback listener: a native
   * application cannot hold a client secret, and a loopback redirect is the
   * one redirect target it can prove it owns. The PKCE verifier stays in this
   * window and is never passed here — only its S256 challenge is — so the code
   * and the verifier meet for the first time at the token request.
   */
  cscAuthorize: (args: {
    baseUrl: string;
    clientId: string;
    scope: string;
    challenge: string;
    state: string;
  }) => invoke<{ code: string; redirect_uri: string }>('csc_authorize', args),
  /** Pick ANY file to embed as a PDF attachment (no extension filter). */
  pickAnyFile: () => invoke<string | null>('pick_any_file'),
  /** Pick MULTIPLE files of any type (portfolio members). Empty if cancelled. */
  pickAnyFiles: () => invoke<string[]>('pick_any_files'),
  /** Pick a folder (Batch OCR source/destination). Returns null if cancelled. */
  pickFolder: (title?: string) => invoke<string | null>('pick_folder_dialog', { title }),
  /** A user's own Hunspell pair (.aff + .dic) in ONE dialog — picking them
   *  separately invites a pair from two different languages. */
  pickDictionaryFiles: () => invoke<string[] | null>('pick_dictionary_files'),
  /** Pick ONE picture to stamp as a watermark. Filtered to the Create PDF
   * image set — the same set the engine accepts. Null if cancelled. */
  pickWatermarkImage: () => invoke<string | null>('pick_watermark_image'),
  /** Pick ONE PDF whose page is stamped as a watermark. The file is never
   * opened as a document. Null if cancelled. */
  pickWatermarkPdf: () => invoke<string | null>('pick_watermark_pdf'),
  /** Pick a replacement image (Edit ▸ Replace Image). Null if cancelled.
   * `includeSvg` widens the filter for Add Image (SVG places as real
   * vector content); Replace stays raster-only. */
  pickImageFile: (includeSvg?: boolean) =>
    invoke<string | null>('pick_image_file', { includeSvg: includeSvg ?? false }),
  /** Save location for an extracted image (base name; engine adds the real
   * extension). Null if cancelled. */
  saveImageFile: (defaultName?: string) =>
    invoke<string | null>('save_image_file_dialog', { defaultName }),
  /** Pick a form-DATA file (FDF/XFDF) to import into the open form. Null if
   * cancelled. An `/ImportData` action names a file of its own; this app asks
   * the user instead, so a document can never make it open a path nobody
   * chose. */
  pickFormDataFile: () => invoke<string | null>('pick_form_data_file'),
  /** Where a built form submission is written. Null if cancelled. */
  saveFormDataFile: (defaultName?: string) =>
    invoke<string | null>('save_form_data_file', { defaultName }),
  /** Where a saved accessibility report goes — one picker, both formats. The
   * extension the user lands on decides which emitter runs. Null if
   * cancelled. */
  saveReportFile: (defaultName?: string) =>
    invoke<string | null>('save_report_file', { defaultName }),
};

/** Write a report to a path the save dialog returned. The Rust side refuses
 * any name that is not a report's, so this cannot become a general write. */
export const report = {
  write: (path: string, contents: string) =>
    invoke<string>('write_report_file', { path, contents }),
};

/** A preflight profile at a path the user picked. Both directions go around
 * the capability-scoped filesystem plugin, which reaches only the app's own
 * temp tree: a profile exists to be handed to someone, so it is written and
 * read wherever they keep it. The Rust write refuses any name that is not a
 * profile's, so this cannot become a general write. */
export const profileFile = {
  write: (path: string, contents: string) =>
    invoke<string>('write_profile_file', { path, contents }),
  read: async (path: string) =>
    new Uint8Array(await invoke<ArrayBuffer>('read_file_binary', { filePath: path })),
};

/** A guided action at a path the user picked — the same shape, for the same
 * reason: an action is exported so it can be handed to someone or fed to the
 * command line, and the scoped filesystem plugin reaches only the app's own
 * temp tree. Its own Rust command, so neither arbitrary-path write can be
 * steered into producing the other's artifact. */
export const actionFile = {
  write: (path: string, contents: string) =>
    invoke<string>('write_action_file', { path, contents }),
  read: async (path: string) =>
    new Uint8Array(await invoke<ArrayBuffer>('read_file_binary', { filePath: path })),
};

// ── Image clipboard ───────────────────────────────────────────────────────

/** What the clipboard HOLDS afterwards — read back out of its own DIB header
 * by the Rust command, not reported by the call that wrote it. */
export interface ClipboardImage {
  width: number;
  height: number;
  formats: string[];
}

export const imageClipboard = {
  /**
   * Publish one raster to the clipboard as both a DIB and a PNG.
   *
   * The two blobs cross as ONE raw body (`png || dib`) rather than a JSON
   * argument: a megabyte of pixels serialized as an array of numbers is an
   * order of magnitude larger and slower, and both formats must land in the
   * same clipboard session.
   */
  copyImage: (bytes: Uint8Array, pngLength: number) =>
    invoke<ClipboardImage>('copy_image_to_clipboard', bytes, {
      headers: { 'snapshot-png-length': String(pngLength) },
    }),
  /** Write the captured PNG to a path the save dialog returned. The
   * capability-scoped filesystem plugin reaches only the app's own temp
   * tree, so a user-chosen destination goes through the command instead. */
  savePng: (png: Uint8Array, path: string) =>
    invoke<string>('save_snapshot_png', png, {
      headers: { 'snapshot-path': encodeURIComponent(path) },
    }),
};

// ── Batch OCR ─────────────────────────────────────────────────────────────
//
// Batch operates on paths OUTSIDE the workspace (never OPEN_FILE'd, never in
// $TEMP), so its file IO goes through plain Rust commands, not the
// capability-scoped plugin-fs used for working copies.

export interface BatchPdfEntry {
  abs: string;
  rel: string;
}

export interface BatchPdfListing {
  files: BatchPdfEntry[];
  skippedDirs: string[];
}

export const batch = {
  /** Passive inspection uses an isolated input, never the working pathname.
   * Cleanup is idempotent even when an abandoned/failed write made no file. */
  deleteHealthScratch: async (path: string): Promise<void> => {
    if (await fsExists(path)) await invoke<void>('delete_batch_scratch', { path });
  },
  /** Every *.pdf under root (recursive; cycle-safe; unreadable subdirs reported). */
  listPdfsRecursive: (root: string) => invoke<BatchPdfListing>('list_pdfs_recursive', { root }),
  /** Byte copy creating destination parents — the mirror's pass-through.
   * Refuses same-physical-file overwrites; clears a read-only dest first. */
  copyFile: (src: string, dest: string) => invoke<void>('copy_file_creating_dirs', { src, dest }),
  /** Pre-create a mirror output's parents (apply_ocr_layer saves to the exact
   * path it is given and does not create directories). */
  ensureParentDirs: (path: string) => invoke<void>('ensure_parent_dirs', { path }),
  /** Move a SOURCE file into a moved/error tree —
   * the only batch call that mutates the user's own folders. Resolves to the
   * path actually written: a collision is suffixed, never overwritten. */
  moveFile: (src: string, dest: string) => invoke<string>('move_file_creating_dirs', { src, dest }),
  /** Allocate a scratch path for the auto-repair step. */
  createScratch: (tag: string) => invoke<string>('create_batch_scratch', { tag }),
  /** Delete a scratch file — refused Rust-side for anything outside the
   * scratch folder, so this can never become a general remove. */
  deleteScratch: (path: string) => invoke<void>('delete_batch_scratch', { path }),
  /** TRUE file identity (volume serial + file index): canonical STRINGS can
   * disagree about one physical folder (UNC vs mapped letter), so the
   * dest-conflict guard asks the filesystem, not the spelling. */
  pathsSameFile: (a: string, b: string) => invoke<boolean>('paths_same_file', { a, b }),
  /** Read arbitrary-path bytes (batch sources live outside the plugin-fs
   * scope). Raw binary IPC — the serde number[] form balloons a long
   * unattended run over large scanned PDFs. */
  readFileBuffer: async (path: string) =>
    new Uint8Array(await invoke<ArrayBuffer>('read_file_binary', { filePath: path })),
  /** Write one run's log; returns its full path. `dir` is the user's
   * configured log folder (empty/undefined = the app-data default). The NAME
   * is still validated Rust-side against the exact pattern this app writes —
   * the folder is user-chosen, a crafted filename is how a write escapes it. */
  writeLog: (name: string, contents: string, dir?: string) =>
    invoke<string>('write_batch_log', { name, contents, dir: dir || null }),
  /** The resolved log folder (configured or the app-data default), created
   *  on demand — for callers that hand the ENGINE a log destination. */
  logDir: (dir?: string) => invoke<string>('get_batch_log_dir', { dir: dir || null }),
  /** Age sweep over that folder. 0 = keep forever (a no-op, not a purge), and
   * it only ever removes files matching this app's own log-name pattern. */
  pruneLogs: (retentionDays: number, dir?: string) =>
    invoke<number>('prune_batch_logs', { retentionDays, dir: dir || null }),
  /** Reveal the log folder. Rust refuses anything that is not a directory. */
  openLogFolder: (dir?: string) =>
    invoke<void>('open_batch_log_folder', { dir: dir || null }),
};

// ── Scheduled batch runs ──────────────────────────────────────────────────
//
// Windows Task Scheduler runs them; this app owns the whole lifecycle so the
// user never opens taskschd.msc. Every call is scoped Rust-side to our own
// `\Spectra PDF\` task folder.

export interface ScheduleProfile {
  name: string;
  source: string;
  dest: string;
  lang: string;
  movedRoot: string;
  errorRoot: string;
  repairDamaged: boolean;
  replaceRepairedOriginals: boolean;
  /** Required when `account` is set — the default log folder belongs to
   * whichever account runs the batch. */
  logDir: string;
  /** Recurring only. A one-shot would need real date arithmetic and the
   * request is recurring ("every day at 09:30"); shipping a broken option is
   * worse than not offering it. */
  frequency: 'daily' | 'weekly';
  /** HH:MM, 24-hour, local. */
  time: string;
  /** Weekly only: MON,TUE,… */
  days: string;
  /** Empty = the current user. Otherwise DOMAIN\\user, or DOMAIN\\gmsa$. */
  account: string;
  /** Windows stores passwords outside Spectra PDF; editing a password-logon
   * schedule requires the owner to enter that password again. */
  accountPasswordRequired: boolean;
  /** Preserve a paused task when another setting is edited. */
  enabled: boolean;
  /** DESTRUCTIVE: replace each original with its searchable version. Retires
   * `dest` and `movedRoot`, which the Rust validator refuses alongside it. */
  inPlace: boolean;
  mrc: boolean;
  mrcPreset: string;
  mrcVerifyText: boolean;
  enhance: boolean;
  /** Shipped default ON; only read when `enhance` is set. */
  enhanceOrientation: boolean;
  /** After the run, delete folders inside the source root that are empty. */
  removeEmptyFolders: boolean;
  /** Repair every file and run no OCR. Rust refuses it beside `mrc` or
   * `enhance`. */
  repairOnly: boolean;
  /** Which CLI arm the task invokes: 'batch-ocr' (default; also for '') or
   * 'action' — a guided-action run over the source tree. */
  runType: string;
  /** Action runs: the frozen action file the task reads. Set by create,
   * never by the caller. */
  actionFile: string;
}

export interface ScheduledRun {
  name: string;
  /** Read back from the task command, trigger and principal. Null if the task
   * definition cannot be represented safely by this editor. */
  profile: ScheduleProfile | null;
  /** Task Scheduler's own status text. DISPLAY ONLY — Windows localizes it,
   * so nothing branches on its wording; `enabled` is the discriminant. */
  status: string;
  /** Read from the task XML's `<Settings><Enabled>` — locale-independent. */
  enabled: boolean;
  nextRun: string;
  lastRun: string;
  lastResult: string;
  /** Action runs: the action's display name + step ops read from the frozen
   * file (empty for batch-OCR runs). */
  actionName: string;
  actionSteps: string[];
  /** True when the task references an action file that cannot be read — it
   * will still FIRE and fail, so it is shown rather than hidden. */
  actionMissing: boolean;
}

// ── Watched folders ───────────────────────────────────────────────────────
//
// Drop a PDF into an intake folder and a saved guided action runs over it
// (In → Out → Done). Watchers poll IN-APP (tray-residency counts) and each
// run spawns the CLI — byte-identical to a scheduled run. Config is
// Rust-owned; the action is FROZEN at save (never localStorage).

export interface WatchedFolder {
  id: string;
  name: string;
  source: string;
  dest: string;
  /** Where processed ORIGINALS file to — required (it is what keeps the
   * intake holding only unprocessed work). */
  processedRoot: string;
  /** The frozen `{name, steps}` action body (the export construction). */
  action: unknown;
  logDir: string;
  enabled: boolean;
}

// ── Virtual printer ───────────────────────────────────────────────────────

export interface VirtualPrinterStatus {
  installed: boolean;
  /** 'listening', or the named reason the receiver is down. */
  listener: string;
  lastJobError: string;
  /** What the latest delivered job's PDF leaves out of its options; empty
   *  when it left nothing out, and on Windows. */
  lastJobNote: string;
  printerName: string;
  /** An update removed the machine's loopback printer, none is left, and this
   *  account has neither installed nor removed its own printer since
   *  (Windows). */
  replaced: boolean;
  /** A printer of the releases that delivered jobs over loopback TCP is still
   *  installed. */
  legacyPresent: boolean;
  /** The folder of jobs taken from the queue and not yet converted; empty
   *  when the account has none. */
  staging: string;
  /** Why the print service could not list its printers (Windows); empty while
   *  it answers. `installed` means nothing while this is set. */
  serviceError: string;
}

export const virtualPrinter = {
  status: () => invoke<VirtualPrinterStatus>('virtual_printer_status'),
  /** One visible elevation prompt at most (UAC on Windows, polkit on Linux).
   *  `comment` is the queue's Comment field on Windows and its location on
   *  Linux, in the user's language. */
  install: (comment: string) => invoke<void>('install_virtual_printer', { comment }),
  uninstall: () => invoke<void>('uninstall_virtual_printer'),
};

export const watchers = {
  list: () => invoke<WatchedFolder[]>('list_watched_folders'),
  upsert: (folder: WatchedFolder) => invoke<void>('upsert_watched_folder', { folder }),
  remove: (id: string) => invoke<void>('delete_watched_folder', { id }),
};

export const schedule = {
  /** `password` is passed to Windows and never stored by this app.
   * `actionJson` (action runs) is the frozen sanitized `{name, steps}` shape
   * — the export construction, so it can never carry a password. Omit it
   * when replacing an action schedule to keep the file already on disk. */
  create: (profile: ScheduleProfile, password?: string, actionJson?: string) =>
    invoke<string>('create_scheduled_run', {
      profile,
      password: password || null,
      actionJson: actionJson || null,
    }),
  list: () => invoke<ScheduledRun[]>('list_scheduled_runs'),
  remove: (name: string) => invoke<void>('delete_scheduled_run', { name }),
  runNow: (name: string) => invoke<void>('run_scheduled_now', { name }),
  setEnabled: (name: string, enabled: boolean) =>
    invoke<void>('set_scheduled_run_enabled', { name, enabled }),
};

// ── File operations ───────────────────────────────────────────────────────

// Binary file I/O goes through plugin-fs (efficient binary IPC, capability-
// scoped to $TEMP/spectrapdf in capabilities/main.json) — the working copies,
// snapshots, and commit temp files all live there.
const snapshotRaw = (workingPath: string) => withFileLock([workingPath], () => invoke<string>('snapshot', { workingPath }));

/** A private byte copy of a working copy for one long engine read. `create`
 * rejects any source that is not a working copy of this process; `remove`
 * answers false while a handle still holds the copy, which the window's
 * close then removes. */
export const readerCopy = {
  create: (workingPath: string) => invoke<string>('create_reader_copy', { workingPath }),
  remove: (path: string) => invoke<boolean>('remove_reader_copy', { path }),
};

export const pageCommit = {
  publish: (id: string, entries: import('./page-commit-transaction').PageCommitEntry[]) =>
    invoke('publish_page_commit', { id, entries }),
  abort: (id: string) => invoke('abort_page_commit', { id }),
  acknowledge: (id: string) => invoke('acknowledge_page_commit', { id }),
};

export const file = {
  readBuffer: (filePath: string) => fsReadFile(filePath),
  /** Bytes at a path OUTSIDE the plugin-fs scope: an app resource, or a file
   * the user picked from their own disk. `readBuffer` is capability-scoped to
   * `$TEMP/spectrapdf/**` and REJECTS anything else, so a picked image or a
   * bundled font read through it fails in the built app. Raw binary IPC, the
   * same command the batch driver uses for its out-of-workspace sources. */
  readExternalBuffer: async (filePath: string) =>
    new Uint8Array(await invoke<ArrayBuffer>('read_file_binary', { filePath })),
  /** Like `readExternalBuffer`, but a file larger than `maxBytes` is never
   * read and resolves to an empty array. */
  readExternalBufferCapped: async (filePath: string, maxBytes: number) =>
    new Uint8Array(await invoke<ArrayBuffer>('read_file_binary_capped', { filePath, maxBytes })),
  writeBuffer: (filePath: string, bytes: Uint8Array) => withFileLock([filePath], () => fsWriteFile(filePath, bytes)),
  rename: (fromPath: string, toPath: string) => withFileLock([fromPath, toPath], () => fsRename(fromPath, toPath)),
  remove: (filePath: string) => withFileLock([filePath], () => fsRemove(filePath)),
  createWorkingCopy: (filePath: string) =>
    invoke<string>('create_working_copy', { filePath }),
  /**
   * Every mutating operation snapshots its working file first, which makes
   * this the natural choke point for the page-edit commit gate: pending
   * canvas edits land on disk before the snapshot is taken, so the undo
   * entry the caller pushes points at the committed state.
   */
  snapshot: async (workingPath: string) => {
    await runCommitGate([workingPath]);
    return snapshotRaw(workingPath);
  },
  /** Ungated variant — used by the commit implementation itself. */
  snapshotRaw,
  restoreSnapshot: (workingPath: string, snapshotPath: string) =>
    withFileLock([workingPath, snapshotPath], () => invoke('restore_snapshot', { workingPath, snapshotPath })),
  saveAs: (workingPath: string, destPath: string) =>
    withFileSave(workingPath, destPath, () => invoke('save_as', { workingPath, destPath })),
  /** Show a file in the file manager, SELECTED. Rust refuses anything that is
   * not an existing file, and browses rather than shell-opens — see
   * `commands::reveal_in_file_manager`. */
  reveal: (filePath: string) => invoke<void>('reveal_in_file_manager', { path: filePath }),
  /** Classify each recent path without reading file contents — an existing
   * file, a positively missing or broken path, or indeterminate (permission,
   * network, or a transient I/O failure — never treated as dead). Bounded to a
   * small batch by the Rust side. This is the only path-liveness check in the
   * app, and it never fetches a `sourceUrl`. Statuses come back in the order
   * the paths went in. */
  classifyRecentPaths: (paths: string[]) =>
    invoke<RecentPathStatus[]>('classify_recent_paths', { paths }),
};

// ── Audiveris ─────────────────────────────────────────────────────────────

/** `src-tauri/src/audiveris.rs` status answer. `kind` is a named state,
 * never a sentence to match on. A flatpak launcher has no `path`. */
export interface AudiverisStatusAnswer {
  kind: 'ready' | 'not-configured' | 'not-executable' | 'probe-failed' | 'version-below-minimum';
  path: string | null;
  launcher: 'exe' | 'flatpak' | null;
  version: string | null;
  source: 'preferences' | 'env' | 'registry' | 'default' | 'path' | 'opt' | 'flatpak' | null;
  ocrLanguages: string[];
  detail: string | null;
}

export const audiveris = {
  status: () => invoke<unknown>('audiveris_status'),
  /** Stores the Preferences path; `null` returns to discovery. */
  setPath: (path: string | null) => invoke<unknown>('audiveris_set_path', { path }),
  /** Drops the probe cache and probes again. */
  recheck: () => invoke<unknown>('audiveris_recheck'),
  /** The releases page address is compiled into the Rust command. */
  openReleases: () => invoke<void>('audiveris_open_releases'),
  /** Launches the user's Audiveris on a kept project, named by the id its
   * publish returned; Rust resolves the path. */
  openProject: (projectId: string) => invoke<void>('audiveris_open_project', { projectId }),
};

// ── App ───────────────────────────────────────────────────────────────────

/** `src-tauri/src/gs.rs` `GsAnswer` — one validated answer about one path.
 * `reason` is a named code (`not-configured`, `not-executable`,
 * `probe-failed`, `version-below-minimum`), never a sentence to match on. */
export interface GsAnswer {
  available: boolean;
  path: string;
  version: string;
  reason: string;
  detail: string;
  /** `explicit`, `environment`, `bundled`, `registry`, `path`, or `''` when
   * unavailable. Optional: `lib/gs-capability` reads a missing field as `''`. */
  source?: string;
}

export interface PrinterList {
  printers: string[];
  default: string | null;
}

export interface PaperOption {
  /** DMPAPER number on Windows, CUPS media keyword on Linux. */
  id: number | string;
  name: string;
  width_pt: number;
  height_pt: number;
}

export interface PrinterCapabilities {
  papers: PaperOption[];
  default_paper: number | string | null;
  duplex: boolean;
  color: boolean;
  collate: boolean;
  max_copies: number;
}

/** `src-tauri/src/net.rs` `NetRequest` — the one outbound request shape. */
export interface NetRequest {
  url: string;
  method: 'get' | 'post';
  bodyPath?: string;
  contentType?: string;
  fileName?: string;
  /** Whether a private/loopback/link-local destination is refused by name. A
   * document-chosen submit sets it; a user-typed open clears it and warns. Rust
   * fails closed when it is absent, so the two callers set it explicitly. */
  refusePrivate: boolean;
}

/** `src-tauri/src/net.rs` `NetResponse`. Never bytes — a path to them. */
export interface NetResponse {
  status: number;
  contentType: string;
  path: string;
  bytes: number;
  finalUrl: string;
}

export const app = {
  getGsPath: () => invoke<string>('get_gs_path'),
  /** The app's ONE outbound request. Rust owns the client: timeouts, a plain
   * user agent, no cookie jar, no credential store, same-origin redirects
   * only, and a size-capped response written to the app's temp tree. Reached
   * only from a surface the user acted on — the submission consent dialog
   * today, the open-from-web-address door beside it. */
  netRequest: (request: NetRequest) => invoke<NetResponse>('net_request', { request }),
  /** A path in the app temp tree for a payload about to be shown and sent. */
  netPayloadPath: (stem: string, extension: string) =>
    invoke<string>('net_payload_path', { stem, extension }),
  /** The bytes of a built payload, for the consent dialog to SHOW. The dialog
   * reads the same file the request sends, so the preview and the transmission
   * cannot be two different answers to what leaves the machine. */
  netPayloadBytes: async (path: string) =>
    new Uint8Array(await invoke<ArrayBuffer>('read_file_binary', { filePath: path })),
  netPayloadSize: (path: string) => invoke<number>('net_payload_size', { path }),
  /** Whatever is on the clipboard, written to a scratch file Create PDF
   * already accepts. The BYTES never cross this boundary — a pasted
   * screenshot is megabytes and the engine needs a file anyway. */
  readClipboardSource: () => invoke<ClipboardReadResult>('read_clipboard_source'),
  /** Remove a clipboard scratch copy after its Create PDF row is discarded. */
  discardClipboardSource: (path: string) => invoke<void>('discard_clipboard_source', { path }),
  /** Capture a web page in a VISIBLE browser window, through WebView2's own
   * print-to-PDF. Every fetch this makes is one the user started and can
   * watch; the engine is not involved and gains no network code. */
  captureWebPage: (options: CaptureRequest) =>
    invoke<CaptureResult>('capture_web_page', {
      options: {
        url: options.url,
        depth: options.depth,
        maxPages: options.maxPages,
        pageWidthIn: options.pageWidthIn,
        pageHeightIn: options.pageHeightIn,
        orientation: options.orientation,
        marginIn: options.marginIn,
        headersFooters: options.headersFooters,
        backgrounds: options.backgrounds,
        scale: options.scale,
      },
    }),
  /** Remove the private temporary files from one completed web capture. */
  discardWebCapture: (captureId: string) =>
    invoke<void>('discard_web_capture', { captureId }),
  /** File ▸ Send To ▸ Email stages a copy of the
   * working file under the document's real name (mail clients may read the
   * attachment lazily — the live working copy would race later edits)… */
  stageSendCopy: (path: string, displayName: string) =>
    invoke<string>('stage_send_copy', { path, displayName }),
  /** …then hand it to the default desktop mail client via MAPI. Resolves as
   * soon as the compose window is up (or with a fast, named refusal — e.g.
   * no mail client registered). Never sends anything by itself. */
  sendByEmail: (stagedPath: string) => invoke<void>('send_by_email', { stagedPath }),
  /** The vendored native Tesseract. One recognizer for every surface. */
  getTesseractPath: () => invoke<string>('get_tesseract_path'),
  /** The bundled (or system-fallback) LibreOffice soffice path for Office export.
   *  '' when none is found — the engine then refuses with a clear message. */
  getSofficePath: () => invoke<string>('get_soffice_path'),
  /** The bundled Edit-tool fallback font (resources/fonts). */
  getEditFontPath: () => invoke<string>('get_edit_font_path'),
  /** The bundled spelling dictionaries DIRECTORY (resources/dictionaries) —
   *  the engine resolves a language tag against what is on disk. */
  /** The installed ICC press profiles' directory. Mirrors getDictionaryPath:
   * Rust owns the resource path, and the engine reads the profiles itself —
   * the bytes never cross this boundary. */
  getIccPath: () => invoke<string>('get_icc_path'),
  /** Whether the bundled profiles' licence has been accepted, and whether this
   * container can ask. See `lib/icc-assent.ts`; the shape is
   * `portable::AssentState`. */
  iccAssentState: () =>
    invoke<{ portable: boolean; assent: string; licensePath: string }>('icc_assent_state'),
  /** The Exhibit B text, read from the file the profiles ship beside — the
   * same file the installer's licence page presents. */
  iccLicenseText: () => invoke<string>('icc_license_text'),
  /** Records the answer, drops the running engine so the next call carries it,
   * and returns the new state. */
  recordIccAssent: (accepted: boolean) =>
    invoke<{ portable: boolean; assent: string; licensePath: string }>('record_icc_assent', {
      accepted,
    }),
  getDictionaryPath: () => invoke<string>('get_dictionary_path'),
  /** The managed folder a user's own dictionaries are copied into (Rust owns
   *  the path, so an added dictionary outlives the folder it came from). */
  userDictionaryDir: () => invoke<string>('user_dictionary_dir'),
  /** Installed Windows printers + the default (the Print dialog's picker). */
  listPrinters: () => invoke<PrinterList>('list_printers'),
  /** One printer's papers/duplex/color — gates the Print dialog's option
   *  surface and resolves sheet sizes for the layout modes. */
  printerCapabilities: (name: string) =>
    invoke<PrinterCapabilities>('printer_capabilities', { name }),
  /** The path-identity gate: file identity is the raw path string
   * app-wide, so every path entering the open/import funnels resolves to ONE
   * canonical spelling first. Rust producers (dialogs, argv, second
   * instance) canonicalize at the source; this covers paths that arrive
   * through the WEBVIEW (drops, the harness, recents persisted before the
   * gate existed). */
  canonicalizePaths: (paths: string[]) =>
    invoke<string[]>('canonicalize_paths', { paths }),
  /** The managed app-data folder a portfolio's members extract into for
   *  "Open member" (per-portfolio, created on demand; Rust owns the path). */
  portfolioMemberDir: (portfolioPath: string) =>
    invoke<string>('portfolio_member_dir', { portfolioPath }),
  /** Shell-open an extracted member with the OS default handler. Rust restricts
   * the path to the managed portfolio-members directory. */
  openPortfolioMemberFile: (path: string) =>
    invoke<void>('open_portfolio_member_file', { path }),
  /** The validated capability answer for `path`, or for discovery when it is
   * omitted. Cached in Rust per path + mtime + size. */
  gsCapability: (path?: string) => invoke<GsAnswer>('gs_capability', { path: path ?? null }),
  /** The same answer with Rust's probe cache dropped first — what a Browse,
   * a cleared path, or a Ghostscript installed while the app is open needs. */
  refreshGsCapability: (path?: string) =>
    invoke<GsAnswer>('refresh_gs_capability', { path: path ?? null }),
  getVersion: () => invoke<string>('get_app_version'),
  /** Open a SHIPPED third-party licenses file (allowlisted name) with the
   *  OS default handler — resolved against the app's resource dir in Rust. */
  openThirdPartyLicenses: (file: 'THIRD-PARTY-LICENSES.md' | 'THIRD-PARTY-LICENSES-RUST.html') =>
    invoke('open_third_party_licenses', { file }),
  /** Open a web address a PDF link names in the default browser, after the
   *  reader chose to. The Rust command re-checks it (http/https/mailto only,
   *  no hidden characters, no user-info, at most 2048 bytes) and refuses
   *  anything else; see `src-tauri/src/web_link.rs`. */
  openWebLink: (url: string) => invoke('open_web_link', { url }),
  getSystemAccentColor: () => invoke<string | null>('get_system_accent_color'),
  /** Which backdrop the window was created with: "mica" or "none". */
  getWindowBackdrop: () => invoke<string>('get_window_backdrop'),
  /** One boolean per platform-bound feature; see `lib/platform-capabilities`. */
  platformCapabilities: () => invoke<unknown>('platform_capabilities'),
  /** This window's renderer has painted its first laid-out frame. The window
   *  is created hidden and becomes visible on this signal. */
  rendererReady: () => invoke('renderer_ready'),
  updateTrialRunId: () => invoke<string | null>('update_trial_run_id'),
  confirmUpdateTrial: () => invoke<boolean>('confirm_update_trial'),
  /** This window's viewport changed size; put the webview back on the client
   *  area if the two no longer describe the same rectangle. Physical pixels —
   *  the window reports its client area in those. A no-op unless they
   *  disagree. */
  settleWindowCompose: (viewportWidth: number, viewportHeight: number) =>
    invoke('settle_window_compose', { viewportWidth, viewportHeight }),
  appendOperationLog: (line: string) => invoke('append_operation_log', { line }),
  checkFieldScriptsDisabled: () => invoke<boolean>('check_field_scripts_disabled'),
  /** `path` when nothing exists there, else the first free `<stem> (n)<ext>`. */
  freeOutputPath: (path: string) => invoke<string>('free_output_path', { path }),

  /** Read the "Start with Windows" state. Returns [enabled, minimized]. */
  getStartupEnabled: () => invoke<[boolean, boolean]>('get_startup_enabled'),

  /** The OS error from a launch that could not correct a "Start with
   * Windows" entry left behind by a moved copy, or "" when there was none.
   * Reading it clears it, so one launch reports once. */
  startupEntryNotice: () => invoke<string>('startup_entry_notice'),

  /** The records this launch could not read. Taking them clears them, so one
   * launch reports once, in whichever window asks first. */
  takeUnreadableRecords: () => invoke<UnreadableRecord[]>('take_unreadable_records'),

  /** Set or remove the "Start with Windows" registry entry. */
  setStartupEnabled: (enabled: boolean, startMinimized: boolean) =>
    invoke('set_startup_enabled', { enabled, startMinimized }),

  /** Write start-minimized preference to Rust-readable config file. */
  setStartMinimized: (enabled: boolean) =>
    invoke('set_start_minimized', { enabled }),

  /** Mirror restore-windows-on-launch into the same Rust-readable file. The
   * windows are rebuilt during startup, before a renderer exists to be asked
   * what the preference says. */
  setRestoreWindowsOnLaunch: (enabled: boolean) =>
    invoke('set_restore_windows_on_launch', { enabled }),

  /** Close THIS window, quitting only when it was the last one. The count is
   * taken in Rust: a renderer knows nothing about another window's unsaved
   * work, and destroying a fixed label discards whichever window did not ask. */
  confirmClose: (force = false, sessionId: number | null = null) =>
    invoke<CloseOutcome>('confirm_close', { force, sessionId }),

  /** The window × : close, or hide to tray when this is the only window left.
   * Tray residency is an app-level state, so a second window's × closes that
   * window rather than hiding the app.
   *
   * `aborted` means the window is still standing: the last window out
   * captures the session, and a capture that did not reach disk calls the
   * teardown off rather than exiting with an older run's record on the file.
   * `writing` means engine writes are running and this is the last window;
   * `force` closes it anyway and stops them. */
  closeWindow: (minimizeToTray: boolean, force = false, sessionId: number | null = null) =>
    invoke<CloseOutcome>('close_window', { minimizeToTray, force, sessionId }),

  /** Ask every other window to run its own close flow. Each answers by closing
   * itself and the last one out exits, so a window that cancels keeps the app.
   *
   * Resolves to whether this window may now close and the session id to revoke
   * if new edits make the initiating window cancel. The request is not assumed
   * delivered: a window whose renderer has not installed its listener never
   * hears it and never closes, and closing anyway would leave it standing
   * behind a session record frozen at the moment Exit was chosen. False means
   * the quit is off — nothing closed, and the record is live again. */
  requestQuit: (relaunch = false) =>
    invoke<{ proceed: boolean; sessionId: number | null }>('request_quit', { relaunch }),

  /** Acknowledge a beforeClose that belongs to a quit. Receipt only: it says
   * this renderer heard the request and is running its close flow, which is
   * what an emit cannot report on its own. */
  quitAck: (quitId: number) => invoke('quit_ack', { quitId }),

  /** Report that this window's app-exit prompt was cancelled. The session id
   * makes a late prompt harmless after another exit has taken a new capture;
   * null is a no-op for a regular window-close prompt. */
  quitCancelled: (sessionId: number | null) => invoke('quit_cancelled', { sessionId }),

  /** Hide this window to the system tray instead of closing. */
  hideToTray: () => invoke('hide_to_tray'),

  /** Bring this window forward for a prompt when it is hidden or minimized,
   * one such window at a time. Null when the window is already on screen. */
  promptTurnBegin: () => invoke<number | null>('prompt_turn_begin'),

  promptTurnEnd: (token: number) => invoke('prompt_turn_end', { token }),

  /** Open an empty second workspace; resolves to its label. */
  openNewWindow: () => invoke<string>('open_new_window'),

  /** Raise a window by label (the "it is open over there" refusal's action). */
  focusWindow: (label: string) => invoke<void>('focus_app_window', { label }),

  /** Listen for close-requested event (Rust intercepted the window close).
   * The quit id names the receipt round; the session id names the app-exit
   * capture a cancelled prompt may undo. Both are null for a window ×. */
  onBeforeClose: (callback: (quitId: number | null, sessionId: number | null) => void) => {
    return listen<{ quitId: number | null; sessionId: number | null }>('app:beforeClose', (event) =>
      callback(event.payload?.quitId ?? null, event.payload?.sessionId ?? null),
    );
  },

  /** Listen for the round that runs BEFORE a quit captures the session.
   * Each peer finishes publishing what it has measured and acknowledges; only
   * once every one of them has is the record taken and sealed. Without it a
   * reorder made in this window was sealed over whenever another one exited —
   * the capture ran before anybody was asked anything. */
  onPrepareClose: (callback: (quitId: number) => void) => {
    return listen<{ quitId: number | null }>('app:prepareClose', (event) => {
      const quitId = event.payload?.quitId;
      if (typeof quitId === 'number') callback(quitId);
    });
  },

  /** Listen for the open signal (CLI args, second instance, context menu,
   * virtual printer, pop-out). The payload is drained with `takePendingOpens`
   * rather than carried on the event: a window created FOR an open has no
   * listener yet when the event fires. */
  onOpenFile: (callback: () => void) => {
    return listen('app:openFile', () => callback());
  },

  /** Take (and clear) the opens queued for this window. `index` is the tab
   * position the first file lands at when the open came from a gesture that
   * named one (a dropped tab); null for every other open, which appends.
   * Handover opens stay tracked until the renderer acknowledges the result. */
  takePendingOpens: () =>
    invoke<PendingOpen[]>('take_pending_opens'),

  /** Record the web address a downloaded copy came from, keyed by its temp
   * path in app-wide Rust state. The path — never a per-realm page/document id
   * — is what a cross-window hand-off carries, so keying by it lets any window
   * that later opens that path recover the origin and route Save to Save As. */
  registerWebOrigin: (path: string, url: string) =>
    invoke<void>('register_web_origin', { path, url }),

  /** The web origins Rust knows for these paths (path → url, absent when none).
   * The receiving window's recovery read after a hand-off carried the path but
   * not the provenance. */
  webOriginsFor: (paths: string[]) =>
    invoke<Record<string, string>>('web_origins_for', { paths }),

  /** Listen for tray actions (Quick Merge). */
  onTrayAction: (callback: (action: string) => void) => {
    return listen<string>('app:trayAction', (event) => callback(event.payload));
  },

  /** A session-dependent capability settled after boot (a minimized launch
   * whose tray host registered late); the report is read again. */
  onPlatformCapabilitiesChanged: (callback: () => void) => {
    return listen('app:platformCapabilitiesChanged', () => callback());
  },
};

// ── Scanner (WIA) ─────────────────────────────────────────────────────────
//
// Its own namespace rather than more of `app`: a scan session holds a DEVICE
// LOCK, so which calls open one and which release one has to be readable in
// one place.

export const scanner = {
  /** Attached scanners plus `lastUsed` when it is still one of them (the
   * phantom-default rule). An empty list is the ANSWER, never an error. */
  listScanners: (lastUsed: string | null) =>
    invoke<ScannerList>('list_scanners', { lastUsed }),
  /** One device's scan sources and what each reports it can do — the only
   * thing the dialog's controls are derived from. Opens a session. */
  scannerCapabilities: (deviceId: string) =>
    invoke<ScannerCapabilities>('scanner_capabilities', { deviceId }),
  /** Release a device now rather than at the session's idle timeout. WIA
   * locks a device while an item on it lives, so a dialog that closes without
   * this makes every other imaging application wait the timeout out. */
  scannerClose: (deviceId: string) => invoke<void>('scanner_close', { deviceId }),
  /** The system device picker — the door for a device the enumeration filter
   * drops. Returns an id, which then flows through the ordinary capability
   * path; `null` when the user cancels. */
  scannerSelectDialog: () => invoke<string | null>('scanner_select_dialog'),
  /** Acquire pages. Progress rides a per-invocation channel rather than a
   * named event: two runs sharing one event name would cross their progress.
   * A cancelled run RESOLVES, carrying the pages that completed. */
  scanAcquire: (deviceId: string, settings: ScanSettings, onEvent: (event: ScanEvent) => void) => {
    const channel = new Channel<ScanEvent>();
    channel.onmessage = onEvent;
    return invoke<ScanResult>('scan_acquire', { deviceId, settings, onEvent: channel });
  },
  /** Ask the run in flight to stop at the driver's next callback tick. */
  scanCancel: (deviceId: string) => invoke<void>('scan_cancel', { deviceId }),
  /** Delete one run's staged pages — refused Rust-side for anything outside
   * the scan scratch root, so this can never become a general remove. */
  scanDiscard: (scratch: string) => invoke<void>('scan_discard', { scratch }),
};

// ── Updates ───────────────────────────────────────────────────────────────

export const updates = {
  /** Push both update preferences; Rust holds them app-wide. */
  configure: (prefs: UpdatePrefs) =>
    invoke<void>('update_configure', {
      prefs: { checkOnLaunch: prefs.checkOnLaunch, applyAutomatically: prefs.applyAutomatically },
    }),
  status: () => invoke<UpdateStatus>('update_status'),
  /** Rejects with `{ kind }`. */
  check: () => invoke<{ version: string } | null>('update_check'),
  /** Download, verify and stage the checked version. Idempotent. `automatic`
   * is true when the standing preference asks, false for an Install click. */
  prepare: (automatic = false) => invoke<void>('update_prepare', { automatic }),
  /** The release page URL is compiled into the Rust command; it takes no argument. */
  openRelease: () => invoke<void>('update_open_release'),
  /** Capture Restart now click onset before document, window, and session flushes. */
  beginRestartMeasurement: (clickAgeMs: number) =>
    invoke<void>('begin_update_restart_measurement', { clickAgeMs }),
  onStatus: (callback: (status: UpdateStatus) => void): Promise<UnlistenFn> =>
    listen<UpdateStatus>('update://status', (event) => callback(event.payload)),
};
