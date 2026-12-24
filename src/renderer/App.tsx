import React, { useState, useCallback, useEffect, useMemo, useRef } from 'react';
import { AppStateProvider, useAppState, useAppDispatch, useReadAppState, useSubscribeAppState } from './state/AppStateProvider';
import { restoreHistory } from './lib/disk-history';
import { saveFailureNotice } from './lib/save-failure';
import { captureCanvasTextRequest, type CanvasTextRequest } from './lib/extract-text-owner';
import { runPageCommit } from './lib/page-commit-run';
import { documentWritesOf, whileDocumentLeaves, whileDocumentsLeave, withDocumentWrite } from './lib/document-writes';
import { file, app, dialog, batch, tabDrag, pageCommit, setHeldOutputReporter, engine, shellMenu } from './lib/tauri-bridge';
import { residueMessage, residueOf, residueRemovable, residueRequest } from './lib/redaction-residue';
import type { PhysicalScreenPoint, ShellCreate, TabDragReservation, TabDragResult } from './lib/tauri-bridge';
import type { TextBoxAnswer } from './lib/text-box-engine';
import { textBoxRefusalText } from './lib/text-box-edit';
import { errorText, withoutFilePath } from './lib/error-text';
import {
  HAND_OFF_COMMIT_ROUNDS, HandOffGate, flushTabOrder, handOffHold, handOffStop, planHandOff, reservationHolds, tabMoved,
} from './lib/tab-drag';
import {
  decodeToRawSource,
  type AddImageSource,
  type ReplacementSource,
} from './lib/image-replace';
import { editWorkspaceImage, type ImageEdit } from './lib/image-edit-transaction';
import { EDIT_DECLINED } from './lib/edit-text';
import type { RedactionMark } from './lib/redaction';
import { writeRedactionMarks } from './lib/redaction-write';
import { getDocumentProxy } from './lib/pdfDocCache';
import {
  lockNeedsFields,
  signedEditDecision,
  type EditClass,
  type FieldLock,
  type SignaturePolicy,
  parseSignaturePolicy,
  type SignedEditDecision,
} from './lib/signatures';
import type { LinkSpec, LinkTarget } from './lib/links';
import { namedDestinationPage, planLinkFollow, visiblePath } from './lib/link-follow';
import { toEngineFormat } from './lib/af-emit';
import {
  toEngineAction,
  type AuthoredAction,
  type SubmitFormat,
  type WidgetAction,
} from './lib/field-actions';
import type { PayloadPreview } from './lib/form-submit';
import { runSubmission } from './lib/form-submission';
import {
  SubmitConsentDialog,
  type SubmitConsentAnswer,
} from './components/SubmitConsentDialog';
import type { FieldActions } from './lib/form-candidates';
import type { EditImageMaskParam } from './lib/edit-images';
import type { ParagraphEditOpts } from './lib/edit-paragraphs';
import { ConfirmDialog, ConfirmResult } from './components/ConfirmDialog';
import { createConfirmQueue } from './lib/confirm-queue';
import { createUnlockPrompts, type UnlockPrompt } from './lib/unlock-prompts';
import { reportLaunch } from './lib/launch-notices';
import { afterUpdateTrialCommit } from './lib/update-trial-startup';
import { PasswordDialog } from './components/PasswordDialog';
import { copyBlock, selectionPageIds } from './lib/copy-permission';
import {
  closeLeavingDocuments, closeThroughWrites, readyToClose, waitForDocumentWrites, waitForWrites, withdrawRequest,
  type CloseOutcome, type CloseReadiness, type GatedClose, type WriteWait,
} from './lib/close-writes';
import { discardDocumentWorkingCopy, prepareDocumentWorkingCopy, saveWorkingCopy } from './lib/document-open';
import { setStageCredentialCaller } from './lib/stage-credentials';
import { setSealedReader } from './lib/sealed-edit';
import { rememberDocumentPassword } from './lib/document-passwords';
import {
  forgetLostCredential,
  markCredentialLost,
  setCredentialUnlocker,
  unlockLostDocument,
} from './lib/credential-recovery';
import { droppedCredentials, releaseDocumentCredentials } from './lib/credential-release';
import { capabilityBlock, type Capability, type DocumentSecurity } from './lib/document-permissions';
import { capabilityBlockText, PermissionRefusal } from './lib/document-permission-text';
import { CertUnlockDialog } from './components/CertUnlockDialog';
import { SplitPanel } from './panels/SplitPanel';
import { RotatePanel } from './panels/RotatePanel';
import { DeletePanel } from './panels/DeletePanel';
import { CompressPanel } from './panels/CompressPanel';
import { PdfaPanel } from './panels/PdfaPanel';
import { EncryptPanel } from './panels/EncryptPanel';
import { DecryptPanel } from './panels/DecryptPanel';
import { ExtractTextPanel } from './panels/ExtractTextPanel';
import { RepairPanel } from './panels/RepairPanel';
import { RebuildPanel } from './panels/RebuildPanel';
import { RecoverPanel } from './panels/RecoverPanel';
import { GrayscalePanel } from './panels/GrayscalePanel';
import { OptimizePanel } from './panels/OptimizePanel';
import { PdfVersionPanel } from './panels/PdfVersionPanel';
import { WatermarkPanel } from './panels/WatermarkPanel';
import { HeaderFooterPanel } from './panels/HeaderFooterPanel';
import { PageBoxesPanel } from './panels/PageBoxesPanel';
import { PageLabelsPanel } from './panels/PageLabelsPanel';
import { AttachmentsPanel } from './panels/AttachmentsPanel';
import { PortfolioPanel, PortfolioAutoOpen } from './panels/PortfolioPanel';
import { GuidedActionsPanel } from './panels/GuidedActionsPanel';
import { TakeoffPanel } from './panels/TakeoffPanel';
import { SearchRedactPanel } from './panels/SearchRedactPanel';
import { SanitizePanel } from './panels/SanitizePanel';
import { PrepareFormPanel } from './panels/PrepareFormPanel';
import { TableReviewPanel } from './panels/TableReviewPanel';
import { ScanEnhancePanel } from './panels/ScanEnhancePanel';
import { RecognizeMusicPanel } from './panels/RecognizeMusicPanel';
import { ensureAudiverisStatus, registerAudiverisSetupOpener } from './lib/audiveris-status';
import { SpellingPanel } from './panels/SpellingPanel';
import { LayersPanel } from './panels/LayersPanel';
import { AccessibilityPanel } from './panels/AccessibilityPanel';
import { CommentsPanel } from './panels/CommentsPanel';
import { PreflightPanel } from './panels/PreflightPanel';
import { LinksPanel } from './panels/LinksPanel';
import { TagsPanel } from './panels/TagsPanel';
import { ReadingOrderPanel } from './panels/ReadingOrderPanel';
import { FormsPanel } from './panels/FormsPanel';
import { ComparePanel } from './panels/ComparePanel';
import { SignaturesPanel } from './panels/SignaturesPanel';
import { DocumentJsPanel } from './panels/DocumentJsPanel';
import { PrepressPanel } from './panels/PrepressPanel';
import { useEngine } from './hooks/useEngine';
import { useWorkspaceIndexer } from './hooks/useWorkspaceIndexer';
import { indexImportSource, readPublishedBytes } from './lib/workspace';
import type { AppState, PageRef, PdfBuffer } from './state/types';
import { isDocTab, viewOf } from './state/types';
import { documentPermissions, showableDoc, showableDocuments, tabFiles, unsavedAmong } from './state/selectors';
import type { CanvasTool } from './state/types';
import { WorkspaceCanvasView } from './components/canvas/WorkspaceCanvasView';
import { PresentationView } from './components/canvas/PresentationView';
import { usePdfProxies } from './hooks/usePdfProxies';
import type { CanvasDropResolver } from './components/canvas/WorkspaceCanvasView';
import { getExternalDropSurface } from './lib/external-drop-surface';
import { commitPageEdits } from './lib/workspace-commit';
import { awaitSettledWorkspace, indexError, retryFailedIndexes, workspaceSettled } from './lib/workspace-settle';
import { hasPendingPageCommit, recoverPendingPageCommit } from './lib/page-commit-transaction';
import { pageEditDecision, type PageDelta } from './lib/page-edit-gate';
import { opCapability, sequenceEditClass, type OpMethod } from './lib/op-edit-class';
import type { PreserveOutcome, PreserveRefusal } from './lib/preserve-reason';
import { finishCoordinatedExit, sealBeforeClose, shouldMinimizeToTrayOnClose } from './lib/close-sequence';
import { withPromptTurn } from './lib/prompt-turn';
import { setCommitGate, runCommitGate } from './lib/commit-gate';
import { initialViewPlan, parseInitialView, planMovesWorkbench } from './lib/initial-view';
import {
  flushReadingViewHistory,
  flushReadingViewRecord,
  forgetLiveReadingView,
  seedReadingView,
} from './lib/reading-view-store';
import type { FormFieldValue } from './lib/forms';
import { fillFormValues } from './lib/form-fill-transaction';
import { createFormFields } from './lib/form-create-transaction';
import { executeWorkspaceOperation } from './lib/operation-transaction';
import { assertOperationGateResult, captureFileOperationIntent } from './lib/operation-intent';
import { trackInteractive } from './lib/engine-idle-lane';
import type { NewFieldSpec } from './lib/form-authoring';
import { DropZone } from './components/DropZone';
import { OperationsProvider, type PerformOperation } from './hooks/useOperations';
import { OperationQueue } from './components/OperationQueue';
import { QueueProvider, useOperationQueue, isTrackableMethod } from './hooks/useOperationQueue';
import { SearchProvider } from './search/SearchProvider';
import { SeparationPreviewProvider } from './hooks/useSeparationPreview';
import { FlattenerPreviewProvider } from './hooks/useFlattenerPreview';
import { OutputPreviewPanel } from './panels/OutputPreviewPanel';
import { InkManagerPanel } from './panels/InkManagerPanel';
import { PrinterMarksPanel } from './panels/PrinterMarksPanel';
import { HairlinesPanel } from './panels/HairlinesPanel';
import { FlattenerPanel } from './panels/FlattenerPanel';
import { TrapPresetsPanel } from './panels/TrapPresetsPanel';
import { SettingsPanel, getSettings, type PrefCategory } from './panels/SettingsPanel';
import {
  recoverGsCapability,
  gsPathIfAvailable,
  registerGsSetupOpener,
  requireGsPath,
  takeGsLaunchPrompt,
} from './lib/gs-capability';
import { GsMissingDialog } from './components/GsMissingDialog';
import {
  loadPlatformCapabilities,
  onPlatformCapabilitiesChange,
  platformCapability,
} from './lib/platform-capabilities';
import { isPrimaryWindow } from './lib/window-label';
import { MenuBar } from './components/MenuBar';
import { MainToolbar } from './components/MainToolbar';
import { TabStrip } from './components/TabStrip';
import { HomeTab } from './components/HomeTab';
import { AboutDialog } from './components/AboutDialog';
import { HelpDialog } from './components/HelpDialog';
import { isAppTextCopy } from './lib/copy-guard';
import { IccLicenseDialog } from './components/IccLicenseDialog';
import { ensureIccAssent, iccNeedsAssent, registerIccLicenseOpener } from './lib/icc-assent';
import { CustomizeToolbarDialog } from './components/CustomizeToolbarDialog';
import { persistToolbarOverrides } from './lib/toolbar-layout';
import { PropertiesDialog } from './components/PropertiesDialog';
import { PrintDialog } from './components/PrintDialog';
import { BatchOcrDialog } from './components/BatchOcrDialog';
import { DiskRedactDialog } from './components/DiskRedactDialog';
import { FolderFormPrepDialog } from './components/FolderFormPrepDialog';
import { FolderExportDialog } from './components/FolderExportDialog';
import { FolderPreflightDialog } from './components/FolderPreflightDialog';
import { FolderCreatePdfDialog } from './components/FolderCreatePdfDialog';
import { ScanDialog } from './components/ScanDialog';
import { ScheduledRunsDialog } from './components/ScheduledRunsDialog';
import { WatchedFoldersDialog } from './components/WatchedFoldersDialog';
import { CreatePdfDialog } from './components/CreatePdfDialog';
import { CombineDialog } from './components/CombineDialog';
import { OpenFromWebDialog, type OpenFromWebResult } from './components/OpenFromWebDialog';
import { saveRouteFor, type OpenDownloadResult } from './lib/web-open';
import { classify as classifySource, type OutputMode } from './lib/create-pdf';
import type { CombineDestination, CombineTarget } from './lib/combine';
import { contractFailureMessage, shellRefusedNotice, shellSeed, shellSkippedNotice } from './lib/shell-action';
import { ExportImagesDialog } from './components/ExportImagesDialog';
import { ExportDocumentDialog, type DocumentExportFormat } from './components/ExportDocumentDialog';
import { buildBlankPagePdf } from './lib/blank-page';
import { insertAnchor } from './state/selectors';
import { UpdateBar } from './components/UpdateBar';
import { NavPane } from './components/navpane/NavPane';
import { ToolDock } from './components/ToolDock';
import { type Operation } from './commands/operations';
import {
  isRecentStorageKey,
  readRecent,
  persistSuccessfulRecentOpensSafely,
  recordRecentOpen,
  removeRecentEntriesSafely,
  sameRecent,
  sweepDeadRecents,
} from './lib/recent-files';
import { claimPaths, createClaimHolds, departedImportSources, downgradeImportSourceClaims, releasePaths, retainedImportSources, soleOwner, type ClaimRefusal } from './lib/window-claims';
import { confirmDirtySnapshots, dirtyPromptSnapshots, sameDirtyPromptSnapshot, saveAsKeepingLaterEdits, saveKeepingLaterEdits, saveListedFiles, type DirtyPromptSnapshot } from './lib/dirty-prompt';
import { createOpenFlights, createPathOperationLock, openPathOnce } from './lib/open-flights';
import { pendingOpens, type PendingOpenHandle } from './lib/pending-opens';
import { usePendingOpens } from './hooks/usePendingOpens';
import { PendingOpenPane } from './components/PendingOpenPane';
import { writeWorkbenchUi } from './lib/workbench-ui';
import { installTestHarness, TEST_HARNESS_ENABLED } from './testHarness';
import type { TestStateSnapshot } from './testHarness';
import {
  commandBlockText,
  getCanvasServices,
  pushEscapeFallback,
  invokeCommand,
  registerAppCommandHandlers,
  setCommandStateSource,
} from './commands/context';
import { useKeymapDispatcher } from './commands/keymap';
import { useAppModal } from './hooks/useAppModal';
import type { AppCommandHandlers } from './commands/types';
import { useTranslation } from 'react-i18next';
import i18next, { SHIPPED_LOCALES, tChrome, tChromeCount, tCommandTitle, tNumber } from './i18n';
import {
  summarizeOpenOutcomes,
  translateOpenFailure,
  type OpenOutcome,
  type OpenSummary,
} from './lib/open-failure';
import type { SanitizeRequest } from './lib/sanitize-report';

// The Preferences shell — a component (not inline JSX) so it can carry the
// shared dialog keyboard/focus contract (useAppModal).
function PreferencesModal({
  category,
  onClose,
}: {
  category: PrefCategory;
  onClose: () => void;
}): React.ReactElement {
  // Re-render on language change; strings resolve via tChrome.
  useTranslation();
  const shellRef = useAppModal(onClose);
  return (
    <div data-app-modal className="fixed inset-0 bg-black/60 z-50 flex items-center justify-center" onClick={onClose}>
      <div
        ref={shellRef}
        tabIndex={-1}
        role="dialog"
        aria-modal="true"
        aria-label={tChrome('app.prefs.aria')}
        className="bg-neutral-900 border border-neutral-700 rounded-lg shadow-2xl w-[640px] max-h-[90vh] overflow-y-auto"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between px-5 py-3 border-b border-neutral-800">
          <h3 className="text-sm font-semibold">{tChrome('app.prefs.title')}</h3>
          <button data-testid="prefs-close" onClick={onClose} className="text-neutral-500 hover:text-neutral-300 text-sm">
            {tChrome('app.prefs.close')}
          </button>
        </div>
        <div className="p-5">
          <SettingsPanel initialCategory={category} />
        </div>
      </div>
    </div>
  );
}

const panels: Record<Operation, React.ComponentType> = {
  split: SplitPanel, rotate: RotatePanel, delete: DeletePanel,
  compress: CompressPanel, grayscale: GrayscalePanel, optimize: OptimizePanel,
  pdfa: PdfaPanel, pdf_version: PdfVersionPanel,
  encrypt: EncryptPanel, decrypt: DecryptPanel,
  extract_text: ExtractTextPanel,
  watermark: WatermarkPanel, forms: FormsPanel, compare: ComparePanel,
  signatures: SignaturesPanel, document_js: DocumentJsPanel,
  convert_cmyk: PrepressPanel, headerfooter: HeaderFooterPanel, pagebox: PageBoxesPanel,
  pagelabels: PageLabelsPanel, attachments: AttachmentsPanel, portfolio: PortfolioPanel, layers: LayersPanel,
  accessibility: AccessibilityPanel, comments: CommentsPanel, preflight: PreflightPanel,
  outputpreview: OutputPreviewPanel, inkmanager: InkManagerPanel,
  printermarks: PrinterMarksPanel, hairlines: HairlinesPanel, flattener: FlattenerPanel,
  trappresets: TrapPresetsPanel,
  links: LinksPanel, tags: TagsPanel, readingorder: ReadingOrderPanel,
  repair: RepairPanel, rebuild: RebuildPanel, recover: RecoverPanel,
  actions: GuidedActionsPanel, takeoff: TakeoffPanel,
  search_redact: SearchRedactPanel,
  prepareform: PrepareFormPanel,
  sanitize: SanitizePanel,
  tablereview: TableReviewPanel,
  scanenhance: ScanEnhancePanel,
  omr: RecognizeMusicPanel,
  spelling: SpellingPanel,
};

/** One request for the confirm dialog. `id` tells a late answer to an earlier
 * request apart from an answer to the one on screen. */
interface ConfirmRequest {
  id: number;
  message: string;
  kind?: 'unsaved' | 'proceed' | 'notice' | 'choice';
  title?: string;
  affirmLabel?: string;
  alternateLabel?: string;
  resolve: (result: ConfirmResult) => void;
}

function AppContent(): React.ReactElement {
  // Re-render on language change; the banner's buttons and every
  // confirm/notice message below resolve via tChrome.
  useTranslation();
  const state = useAppState();
  const dispatch = useAppDispatch();
  const readState = useReadAppState();
  const subscribeState = useSubscribeAppState();
  // The tab model lives in the ui slice so the command registry,
  // menus, and tab strip all read it. focusedTab replaces the old `view`.
  const focusedTab = state.ui.focusedTab;
  const inDocTab = isDocTab(focusedTab);
  const activeOp = state.ui.activeOp as Operation;
  // The tool whose pane the Tools tab shows; null = the tile grid ("no tool
  // open" is a real state, not an absence to paper over). `activeToolId` outlives the
  // document it was opened on (deliberately — Escape disarms the mode, not the
  // tool), so an ops-less tool with nothing to act on has NOTHING to put here:
  // its pane is a fence saying "this works on the page" plus a button that
  // `when`-fails with no document open. A dead button is worse than the grid.
  const setActiveOp = useCallback(
    (op: Operation) => dispatch({ type: 'UI_SET_ACTIVE_OP', op }),
    [dispatch],
  );
  // Which Preferences category is open, or null for closed. Carrying the
  // category (rather than a boolean) is what lets Help ▸ Third-party Licenses
  // land ON the licences, instead of at the top of a scroll.
  const [showSettings, setShowSettings] = useState<PrefCategory | null>(null);
  // Every Ghostscript-gated surface offers the same set-up affordance, and
  // Preferences is reachable from App alone — so App registers the route
  // once (the command-context slot idiom) rather than each of the 25
  // surfaces holding its own.
  useEffect(() => {
    registerGsSetupOpener(() => setShowSettings('engine'));
    return () => registerGsSetupOpener(null);
  }, []);
  useEffect(() => {
    registerAudiverisSetupOpener(() => setShowSettings('engine'));
    void ensureAudiverisStatus();
    return () => registerAudiverisSetupOpener(null);
  }, []);
  // The Ghostscript launch offer. Once per launch, on the PRIMARY window
  // alone: a second window is a second workspace, not a second install, and
  // the answer being offered is machine-wide. `takeGsLaunchPrompt` is what
  // makes "once" true — a remount cannot re-ask, and neither can the second
  // window if it ever becomes the one that mounts first.
  const [showGsMissing, setShowGsMissing] = useState(false);
  useEffect(() => {
    if (!isPrimaryWindow()) return;
    void recoverGsCapability().then((capability) => {
      if (takeGsLaunchPrompt(capability)) setShowGsMissing(true);
    });
  }, []);
  const [showAbout, setShowAbout] = useState(false);
  const [showUserGuide, setShowUserGuide] = useState(false);
  // The colour-profile licence. It opens BY ITSELF exactly once — on a
  // portable copy with no answer on record — because the bundling terms
  // require the text to be presented before the profiles are used, and a
  // portable copy has no installer to present it. Every other appearance is
  // the user re-opening it from a disabled surface's notice, so a decline is
  // final until they change their mind rather than a question re-asked at
  // every launch.
  const [showIccLicense, setShowIccLicense] = useState(false);
  useEffect(() => {
    registerIccLicenseOpener(() => setShowIccLicense(true));
    void ensureIccAssent().then((state) => {
      if (iccNeedsAssent(state)) setShowIccLicense(true);
    });
    return () => registerIccLicenseOpener(null);
  }, []);
  const [showProperties, setShowProperties] = useState(false);
  const [showPrint, setShowPrint] = useState(false);
  const [showBatchOcr, setShowBatchOcr] = useState(false);
  const [showDiskRedact, setShowDiskRedact] = useState(false);
  const [showFormPrepFolder, setShowFormPrepFolder] = useState(false);
  const [showFolderExport, setShowFolderExport] = useState(false);
  const [showFolderPreflight, setShowFolderPreflight] = useState(false);
  const [showFolderCreatePdf, setShowFolderCreatePdf] = useState(false);
  const [showSchedules, setShowSchedules] = useState(false);
  const [showWatchers, setShowWatchers] = useState(false);
  const [showCreatePdf, setShowCreatePdf] = useState(false);
  // File ▸ Open from Web Address. `null` = closed; a string is the address the
  // field OPENS ON — a re-opened recent entry or a dropped link. Pre-filled is
  // as far as it goes: the request happens when the user presses Open.
  const [openWebUrl, setOpenWebUrl] = useState<string | null>(null);
  // Which acquisition the dialog starts on, when it was opened from one of
  // the File ▸ Create siblings rather than from Create PDF itself.
  const [createPdfAutoStart, setCreatePdfAutoStart] = useState<'clipboard' | 'web' | null>(null);
  // Which destination the scan dialog was opened for. `null` = closed; the
  // mode is settled at the entry point rather than inside the dialog, because
  // "append" is only meaningful where there is a document to append to.
  const [scanMode, setScanMode] = useState<'new' | 'append' | null>(null);
  // Sources a drop pre-populates Create PDF with. Cleared on close so
  // the next menu-opened dialog starts empty rather than replaying a drop.
  const [createPdfSeed, setCreatePdfSeed] = useState<string[]>([]);
  // The output mode a File Explorer seed asks for; null for every other open.
  const [createPdfOutputMode, setCreatePdfOutputMode] = useState<OutputMode | null>(null);
  // Combine Files is a dialog now, not a bare picker: it has to
  // show per-row conversion state, page ranges and a target, none of which a
  // native file picker can carry.
  const [showCombine, setShowCombine] = useState(false);
  const [combineSeed, setCombineSeed] = useState<string[]>([]);
  const [combineTarget, setCombineTarget] = useState<CombineTarget | null>(null);
  // Read by the drop handler, which must not re-bind on every open/close.
  const showCombineRef = useRef(false);
  showCombineRef.current = showCombine;
  const [showExportImages, setShowExportImages] = useState(false);
  const [exportDocFormat, setExportDocFormat] = useState<DocumentExportFormat | null>(null);
  const [showCustomizeToolbar, setShowCustomizeToolbar] = useState(false);
  // Full-screen presentation mode: a transient overlay; `startIndex`
  // is the page to open on, resolved from the page being read.
  const [presentation, setPresentation] = useState<{ startIndex: number } | null>(null);
  // Own proxy map (pdfDocCache dedupes against the canvas's) so the overlay
  // renders independently of the reading column — the SearchProvider pattern.
  const presentationProxies = usePdfProxies(state.files);
  // Manual "Check for Updates" (Help menu): bump a signal the UpdateBar
  // watches, so the banner surfaces the available / up-to-date / disabled state.
  const [updateCheckSignal, setUpdateCheckSignal] = useState(0);
  const { items: queue, clear: clearQueue, track: trackOperation } = useOperationQueue();
  const [extractPage, setExtractPage] = useState<CanvasTextRequest | null>(null);
  const [appVersion, setAppVersion] = useState('');
  const recentFiles = state.ui.recentFiles;
  const { call, callLocked, callRaw, openFiles, saveFile } = useEngine();
  useWorkspaceIndexer();

  // Confirm dialog state — 3-choice unsaved (Save / Don't Save / Cancel),
  // 2-choice proceed (Continue / Cancel), or 1-button notice (OK); one
  // dialog, one result type. `confirmState` is the request on screen; the
  // others wait in `confirmQueue`.
  const [confirmState, setConfirmState] = useState<ConfirmRequest | null>(null);
  const [confirmQueue] = useState(() => createConfirmQueue<ConfirmRequest>(setConfirmState));
  const lastConfirmId = useRef(0);
  const requestConfirm = useCallback(
    (request: Omit<ConfirmRequest, 'id'>): void => {
      lastConfirmId.current += 1;
      confirmQueue.push({ ...request, id: lastConfirmId.current });
    },
    [confirmQueue],
  );

  const [unlockState, setUnlockState] = useState<UnlockPrompt | null>(null);
  const [unlockPrompts] = useState(() => createUnlockPrompts(setUnlockState));
  const showPasswordPrompt = unlockPrompts.password;
  const showCertUnlockPrompt = unlockPrompts.certificate;

  const showConfirm = useCallback((message: string): Promise<ConfirmResult> => {
    return new Promise((resolve) => {
      requestConfirm({ message, resolve });
    });
  }, [requestConfirm]);

  /** Two-choice Continue/Cancel confirmation; resolves true on Continue. */
  const showProceedConfirm = useCallback((title: string, message: string): Promise<boolean> => {
    return new Promise((resolve) => {
      requestConfirm({ message, kind: 'proceed', title, resolve: (r) => resolve(r === 'save') });
    });
  }, [requestConfirm]);

  /** Two named actions and Cancel. Resolves which was chosen; Cancel, Escape
   * and closing the dialog all resolve 'cancel'. */
  const showChoice = useCallback(
    (title: string, message: string, affirmLabel: string, alternateLabel: string): Promise<'affirm' | 'alternate' | 'cancel'> =>
      new Promise((resolve) => {
        requestConfirm({
          message,
          kind: 'choice',
          title,
          affirmLabel,
          alternateLabel,
          resolve: (r) => resolve(r === 'save' ? 'affirm' : r === 'discard' ? 'alternate' : 'cancel'),
        });
      }),
    [requestConfirm],
  );

  // The submission consent dialog's state. It resolves ONE answer for ONE
  // request: there is no per-host memory to keep, deliberately, so the state
  // is torn down with the dialog.
  const [submitConsentState, setSubmitConsentState] = useState<{
    fieldName: string;
    url: string;
    format: SubmitFormat;
    method: 'get' | 'post';
    preview: PayloadPreview;
    fieldCount: number;
    resolve: (answer: SubmitConsentAnswer) => void;
  } | null>(null);

  const showSubmitConsent = useCallback(
    (
      fieldName: string,
      url: string,
      format: SubmitFormat,
      method: 'get' | 'post',
      preview: PayloadPreview,
      fieldCount: number,
    ): Promise<SubmitConsentAnswer> =>
      new Promise((resolve) => {
        setSubmitConsentState({ fieldName, url, format, method, preview, fieldCount, resolve });
      }),
    [],
  );

  const handleSubmitConsent = useCallback(
    (answer: SubmitConsentAnswer) => {
      if (submitConsentState) {
        submitConsentState.resolve(answer);
        setSubmitConsentState(null);
      }
    },
    [submitConsentState],
  );

  /** One-button OK notice — errors and outcomes with no choice to make. */
  const showNotice = useCallback((title: string, message: string): Promise<void> => {
    return new Promise((resolve) => {
      requestConfirm({ message, kind: 'notice', title, resolve: () => resolve() });
    });
  }, [requestConfirm]);

  // Every write of a working copy over a user's file. A refused write (a file
  // another program holds, a read-only file, a full disk) leaves the file as
  // it was and the document unsaved; the gestures that start one run from
  // fire-and-forget command handlers, so the refusal is shown here or nowhere.
  const reportSaveFailure = useCallback(
    (dest: string, e: unknown): Promise<void> => {
      const notice = saveFailureNotice(dest, e);
      return showNotice(tChrome('app.save.failedTitle'), tChrome(notice.key, notice.params));
    },
    [showNotice],
  );
  // `deferReport` receives a failed write instead of the notice, for a caller
  // that must release what it holds before the notice is shown.
  const saveOrReport = useCallback(
    async (
      workingPath: string,
      dest: string,
      asked = true,
      deferReport?: (error: unknown) => void,
    ): Promise<boolean> => {
      try {
        const record = [...readState().files.values()].find((f) => f.workingPath === workingPath);
        const name = dest.split(/[\\/]/).pop() ?? dest;
        return await saveWorkingCopy(workingPath, record?.security, dest, {
          // The reseal runs under the copy's write chain: no gated call, so
          // no commit gate runs while the chain is held.
          call: (method, params) => callLocked(method, params),
          saveAs: file.saveAs,
          remove: file.remove,
          ...(asked
            ? {
              confirmSignatureBreak: () => showProceedConfirm(
                tChrome('app.save.signedCertificateTitle'),
                tChrome('app.save.signedCertificate', { name }),
              ),
            }
            : {}),
          reattach: async () => {
            if (!record) return false;
            let error: string | undefined;
            let pfx: string | undefined;
            for (;;) {
              const answer = await showCertUnlockPrompt(record.name, error, pfx);
              if (answer === 'cancel') return false;
              pfx = answer.pfx;
              try {
                await callLocked('pubkey_reattach', {
                  path: workingPath, source: record.path, pfx: answer.pfx, password: answer.password,
                });
                return true;
              } catch (e) {
                error = e instanceof Error ? e.message : String(e);
              }
            }
          },
        });
      } catch (e: unknown) {
        if (deferReport) deferReport(e);
        else await reportSaveFailure(dest, e);
        return false;
      }
    },
    [reportSaveFailure, showProceedConfirm, showCertUnlockPrompt, readState, callLocked],
  );
  const saveOrReportRef = useRef(saveOrReport);
  saveOrReportRef.current = saveOrReport;
  const reportSaveFailureRef = useRef(reportSaveFailure);
  reportSaveFailureRef.current = reportSaveFailure;

  // A closed window's engine worker is killed when its write outlives the
  // drain deadline; the windows still open are the only place to say so.
  useEffect(() => {
    let stop: (() => void) | undefined;
    let active = true;
    void engine.onWriteStopped(() => {
      void showNotice(tChrome('app.engine.writeStoppedTitle'), tChrome('app.engine.writeStopped'));
    }).then((unlisten) => {
      if (active) stop = unlisten;
      else unlisten();
    }, () => {});
    return () => {
      active = false;
      stop?.();
    };
  }, [showNotice]);

  // A launch that corrected a "Start with Windows" entry, or found a record it
  // could not read, did so before any window existed; it reports here.
  useEffect(() => {
    let active = true;
    const cancel = afterUpdateTrialCommit(() => {
      if (!active) return;
      void reportLaunch({
        startupEntryNotice: () => app.startupEntryNotice(),
        explorerMenuRepairNotice: () =>
          platformCapability('explorerMenu') ? shellMenu.repairNotice() : Promise.resolve(''),
        takeUnreadableRecords: () => app.takeUnreadableRecords(),
        saveStartupFlags: () => {
          const settings = getSettings();
          app.setStartMinimized(settings.startMinimized && platformCapability('trayResidency')).catch(() => {});
          app.setRestoreWindowsOnLaunch(settings.restoreWindowsOnLaunch).catch(() => {});
        },
        showNotice,
      });
    });
    return () => { active = false; cancel(); };
  }, [showNotice]);

  // The File Explorer verb labels follow the app's UI language, so the shell
  // handler is told the language at launch and on every switch. A pseudo-locale
  // is not a catalog the handler carries and is not sent.
  useEffect(() => {
    if (!platformCapability('explorerMenu')) return;
    let reported = false;
    let active = true;
    let listening = false;
    const sync = (lng: string) => {
      if (!SHIPPED_LOCALES.includes(lng)) return;
      shellMenu.setLanguage(lng).catch((err: unknown) => {
        if (reported) return;
        reported = true;
        void showNotice(
          tChrome('launch.explorerMenuRepair.title'),
          contractFailureMessage(err, 'set_shell_menu_language'),
        );
      });
    };
    const start = () => {
      if (!active) return;
      sync(i18next.language);
      i18next.on('languageChanged', sync);
      listening = true;
    };
    const cancel = afterUpdateTrialCommit(start);
    return () => {
      active = false;
      cancel();
      if (listening) i18next.off('languageChanged', sync);
    };
  }, [showNotice]);

  /** A refusal that has somewhere to send the user: the affirmative button
   * carries the action's own name rather than a generic Continue. */
  const showActionConfirm = useCallback(
    (title: string, message: string, affirmLabel: string): Promise<boolean> => {
      return new Promise((resolve) => {
        requestConfirm({
          message,
          kind: 'proceed',
          title,
          affirmLabel,
          resolve: (r) => resolve(r === 'save'),
        });
      });
    },
    [requestConfirm],
  );

  const editWarnedPathsRef = useRef<Set<string>>(new Set());
  // What a document's own signatures allow to be changed. The policy is read
  // every time — a file unsigned at the last check may have been signed
  // in-session since, and a refusal must hold on every attempt; only the
  // WARNING is remembered, per file, and only after the user said Continue
  // (caching the bare "checked once" skipped the warning after an in-session
  // sign). `signature_policy` is an internal read, so asking the question does
  // not flush the user's pending annotations to disk.
  const readSignaturePolicy = useCallback(
    async (workingPath: string): Promise<SignaturePolicy> => {
      try {
        return parseSignaturePolicy(await call('signature_policy', { path: workingPath }));
      } catch {
        return parseSignaturePolicy(null);
      }
    },
    [call],
  );

  /** Render one decision. Shared by the whole-file classes and the page tier
   * so the two surfaces cannot drift on how a refusal is shown, only on how
   * the decision was reached. */
  const confirmDecision = useCallback(
    async (path: string, decision: SignedEditDecision): Promise<boolean> => {
      if (decision.kind === 'proceed') return true;
      // The locked-field refusal names what it stopped; every other decision
      // takes no values, and passing an unused one is harmless.
      const body = tChrome(decision.bodyKey, {
        fields: (decision.fields ?? []).join(', '),
        typed: (decision.typed ?? []).join(', '),
      });
      if (decision.kind === 'refuse') {
        await showNotice(tChrome(decision.titleKey), body);
        return false;
      }
      if (editWarnedPathsRef.current.has(path)) return true;
      const proceed = await showProceedConfirm(tChrome(decision.titleKey), body);
      if (!proceed) return false;
      editWarnedPathsRef.current.add(path);
      return true;
    },
    [showNotice, showProceedConfirm],
  );

  const confirmEditOfSignedDoc = useCallback(
    async (
      path: string,
      workingPath: string,
      editClass: EditClass,
      fields: readonly string[] | null = null,
      /** Of `fields`, the ones the caller actually named — the rest are what
       * the document's own calculations would change as a result. A lock that
       * bites only those has to say so, or a user told "Total is locked" after
       * typing into "Item 1" has been told nothing. */
      typed: readonly string[] | null = null,
    ): Promise<boolean> => {
      const policy = await readSignaturePolicy(workingPath);
      return confirmDecision(path, signedEditDecision(policy, editClass, fields, typed));
    },
    [readSignaturePolicy, confirmDecision],
  );

  /** The page tier's gate, taken BEFORE the gesture like every other one.
   *
   * The page tier writes at COMMIT time, so the question is not whether the
   * document is signed but whether the commit's append will carry THIS delta:
   * a rotate on an approval-signed document keeps its signature and must not
   * raise a dialog, while the same rotate on a certified one costs it and
   * must. One selection can span files, so each affected document is decided
   * on its own policy and the first refusal stops the whole gesture — a
   * partially-applied batch is not a thing the page tier can undo halfway. */
  const confirmPageEdit = useCallback(
    async (paths: readonly string[], delta: PageDelta): Promise<boolean> => {
      for (const path of paths) {
        const f = state.files.get(path);
        if (!f) continue;
        const policy = await readSignaturePolicy(f.workingPath);
        if (!(await confirmDecision(path, pageEditDecision(policy, delta)))) return false;
      }
      return true;
    },
    [state.files, readSignaturePolicy, confirmDecision],
  );

  const handleConfirmResult = useCallback((result: ConfirmResult) => {
    if (confirmState) confirmQueue.answer(confirmState.id)?.resolve(result);
  }, [confirmState, confirmQueue]);

  // The choice a wait for running writes offers: the affirm button goes on
  // without them, Cancel keeps what was closing. Returns the answer and how to
  // withdraw this request, by its own id, when the writes finish first: a
  // later request queued behind it must not be the one withdrawn.
  const askWriteWait = useCallback(
    (title: string, message: string, affirmLabel: string): { answer: Promise<boolean>; withdraw: () => void } => {
      let id = 0;
      const answer = new Promise<boolean>((resolve) => {
        requestConfirm({ message, kind: 'proceed', title, affirmLabel, resolve: (r) => resolve(r === 'save') });
        id = lastConfirmId.current;
      });
      return { answer, withdraw: () => { withdrawRequest(confirmQueue, id); } };
    },
    [requestConfirm, confirmQueue],
  );

  // Writes still running hold the last window: it says so, closes by itself
  // when they finish, and closes at once only if the user quits anyway.
  const waitOnWrites = useCallback(
    (): Promise<WriteWait> => {
      let withdraw = (): void => {};
      return waitForWrites({
        ask: () => {
          const asked = askWriteWait(
            tChrome('app.exit.finishingTitle'), tChrome('app.exit.finishing'), tChrome('app.exit.quitAnyway'),
          );
          withdraw = asked.withdraw;
          return asked.answer;
        },
        withdraw: () => withdraw(),
        listen: (onCount) => engine.onWritesInFlight(onCount),
        current: () => engine.writesInFlight(),
      });
    },
    [askWriteWait],
  );

  // The wait a close shows while writes recorded for its documents run. It
  // names the documents with a write and closes by itself when the writes
  // finish. Close Now goes on without them: the write continues, and its
  // result is ignored once its document is no longer open.
  const waitOnDocumentWrites = useCallback(
    (workingPaths: readonly string[]): Promise<WriteWait> => {
      let withdraw = (): void => {};
      return waitForDocumentWrites(
        workingPaths,
        () => {
          const closing = [...readState().files.values()].filter((f) => workingPaths.includes(f.workingPath));
          const writing = closing.filter((f) => documentWritesOf([f.workingPath]) > 0);
          const names = (writing.length ? writing : closing).map((f) => f.name);
          const asked = askWriteWait(
            tChrome('app.close.waitingTitle'),
            names.length === 1
              ? tChrome('app.close.waiting', { name: names[0] })
              : tChrome('app.close.waitingMany', { names: names.join(', ') }),
            tChrome('app.close.closeNow'),
          );
          withdraw = asked.withdraw;
          return asked.answer;
        },
        () => withdraw(),
      );
    },
    [readState, askWriteWait],
  );

  // `documents`: the documents this close ends that no earlier prompt covers
  // to the end, as an Exit's own close step after other windows answered.
  // The close then runs as a leave of them: it waits for their recorded
  // writes, asks again about the bytes those writes produced, and refuses a
  // new gesture on them until the window is gone. A refused gesture calls the
  // close off and says so, as every other close of documents does.
  const closeGated = useCallback(
    (
      close: (force: boolean) => Promise<CloseOutcome>,
      documents?: { working: readonly string[]; recheck: () => Promise<boolean> },
    ): Promise<GatedClose> => {
      if (!documents) return closeThroughWrites(close, waitOnWrites);
      const { working, recheck } = documents;
      return whileDocumentsLeave(working, 'close', (cancelled) => closeLeavingDocuments(
        cancelled,
        { pending: () => documentWritesOf(working), wait: () => waitOnDocumentWrites(working), confirm: recheck },
        close,
        waitOnWrites,
        () => { void showNotice(tCommandTitle('file.exit', 'Exit'), tChrome('app.close.cancelled')); },
      ));
    },
    [waitOnWrites, waitOnDocumentWrites, showNotice],
  );

  // Fetch app version on mount
  useEffect(() => {
    app.getVersion().then((v) => setAppVersion(`v${v}`));
  }, []);

  const recentFilesRef = useRef(recentFiles);
  recentFilesRef.current = recentFiles;

  // localStorage's `storage` event is delivered to the OTHER windows. Adopt
  // their committed transaction so this window's Home/menu state converges
  // without waiting for another local mutation.
  useEffect(() => {
    const onStorage = (event: StorageEvent) => {
      if (!isRecentStorageKey(event.key)) return;
      const stored = readRecent();
      if (!sameRecent(stored, recentFilesRef.current)) {
        dispatch({ type: 'UI_SET_RECENT_FILES', files: stored });
      }
    };
    window.addEventListener('storage', onStorage);
    return () => window.removeEventListener('storage', onStorage);
  }, [dispatch]);

  // Mirror the toolbar overrides the same way.
  useEffect(() => {
    persistToolbarOverrides(state.ui.toolbarOverrides);
  }, [state.ui.toolbarOverrides]);

  // Mirror the nav-pane state to the workbench-ui key. Debounced: a resize
  // drag dispatches a new width per pointermove, and an unthrottled synchronous
  // localStorage write per event competes with the drag for main-thread time
  // (regression). Each change reschedules; only the settled value persists.
  useEffect(() => {
    const t = setTimeout(
      () =>
        writeWorkbenchUi({
          navPane: state.ui.navPane,
          toolDock: state.ui.toolDock,
          toolLock: state.ui.toolLock,
        }),
      200,
    );
    return () => clearTimeout(t);
  }, [state.ui.navPane, state.ui.toolDock, state.ui.toolLock]);

  const activeFile = state.activeFileId ? state.files.get(state.activeFileId) : null;
  // Commit-failure banner: commits triggered from gates/effects have no
  // natural place to report, so failures surface here.
  const [commitError, setCommitError] = useState<string | null>(null);
  const historyRetry = useRef<'undo' | 'redo' | null>(null);
  // A page edit the reducer could not carry onto re-derived documents is
  // refused there, where no surface exists; every increase of the count owes
  // the user one notice. Kept apart from `commitError`, which a later
  // successful commit clears.
  const [pageEditRefused, setPageEditRefused] = useState(false);
  const refusalsSeen = useRef(state.pageEditRefusals);
  useEffect(() => {
    if (state.pageEditRefusals === refusalsSeen.current) return;
    refusalsSeen.current = state.pageEditRefusals;
    setPageEditRefused(true);
  }, [state.pageEditRefusals]);

  // Signed files whose commit could not be appended, waiting to be said out
  // loud. Queued rather than awaited inside the commit: the commit's promise
  // is what the commit gate and every save flow wait on, and parking those
  // behind a modal would put an OK button in front of the engine queue. The
  // rewrite has already landed by the time this runs — the notice reports
  // what happened, it does not gate it.
  const preserveQueue = useRef<PreserveRefusal[]>([]);
  const preserveDraining = useRef(false);
  const reportPreserveRefusals = useCallback(
    (refusals: readonly PreserveRefusal[]) => {
      if (refusals.length === 0) return;
      preserveQueue.current.push(...refusals);
      if (preserveDraining.current) return;
      preserveDraining.current = true;
      void (async () => {
        try {
          for (;;) {
            const next = preserveQueue.current.shift();
            if (!next) break;
            const reason =
              'detail' in next.reason
                ? tChrome(next.reason.key, { detail: next.reason.detail })
                : tChrome(next.reason.key);
            await showNotice(
              tChrome('app.preserve.title'),
              tChrome('app.preserve.notPreserved', {
                name: next.path.split(/[\\/]/).pop() ?? next.path,
                reason,
              }),
            );
          }
        } finally {
          preserveDraining.current = false;
        }
      })();
    },
    [showNotice],
  );

  // Materialize pending in-memory page edits onto the snapshot undo chain.
  // Runs before anything that reads or replaces file bytes (save, whole-file
  // ops, close) — all dirty files commit together because cross-file moves
  // entangle them. The native page transaction owns snapshots/replacement;
  // it does not re-enter this renderer commit gate.
  // The commit gate (`lib/commit-gate.ts`) runs this and then waits for the
  // outstanding publications of the paths its caller names.
  const inflightCommit = useRef<Promise<void> | null>(null);
  const commitPending = useCallback((): Promise<void> => {
    // The shared run planned before this caller; edits made since stay pending.
    if (inflightCommit.current) return inflightCommit.current.then(() => pendingRef.current());
    if (readState().pageDirtyPaths.length === 0 && !hasPendingPageCommit()
        && workspaceSettled(readState())) return Promise.resolve();
    const run = (async () => {
      try {
        // A plan read from superseded documents writes superseded pages; the
        // pending reindex also replays the edits this commit is about to take.
        // The plan is made from the settled revision, inside the lane, with
        // every dirty working path locked; callers fence their own edit intent.
        const outcome = await runPageCommit<{ signatureRefusals: PreserveRefusal[] }>({
          read: readState,
          recover: recoverPendingPageCommit,
          settle: () => awaitSettledWorkspace(readState, subscribeState),
          clean: { signatureRefusals: [] },
          commit: state => commitPageEdits({
            workspace: state.workspace,
            files: state.files,
            dirtyPaths: state.pageDirtyPaths,
            tier: {
              planned: { pageUndoStack: state.pageUndoStack, pageRedoStack: state.pageRedoStack },
              current: readState,
            },
            dispatch,
            transaction: pageCommit,
            writeBuffer: file.writeBuffer,
            remove: file.remove,
            // callRaw, deliberately — this runs INSIDE the commit, so
            // the gated `call` would re-enter commitPageEdits (loud throw).
            // The gate's guarantee ("engine reads bytes matching what the
            // user sees") holds by construction here: we ARE the commit,
            // reading the working copy plus the temp this very run staged.
            // The engine's OUTCOME travels, not a boolean: `applied: false`
            // covers an unsigned file and a refused append equally, and the
            // reason is the only thing that separates the standing behaviour
            // from a signature the user just lost.
            preserveSignatures: async (workingPath, stagedPath) => {
              const r = (await callRaw('transplant_incremental', {
                original: workingPath,
                modified: stagedPath,
                output: stagedPath,
              })) as unknown as PreserveOutcome;
              return r; // the commit boundary validates the actual wire types
            },
            readBack: batch.readFileBuffer,
            // A user-opened file's build and landing (lib/sealed-edit.ts);
            // callRaw for the same re-entry reason as above.
            sealed: callRaw,
            // The text of annotations the build cannot draw in the standard
            // font; callRaw for the same re-entry reason. No document is named.
            textBoxes: async (blocks, draw) => (await callRaw('text_box_appearance', {
              blocks, font_path: await app.getEditFontPath(), draw,
            })) as unknown as TextBoxAnswer,
          }),
        });
        if (!outcome) throw new Error(tChrome('app.history.changed'));
        setCommitError(null);
        reportPreserveRefusals(outcome.value.signatureRefusals);
      } finally {
        inflightCommit.current = null;
      }
    })();
    inflightCommit.current = run;
    return run;
  }, [
    readState,
    subscribeState,
    dispatch,
    callRaw,
    reportPreserveRefusals,
  ]);
  const pendingRef = useRef(commitPending);
  pendingRef.current = commitPending;
  // The commit gate: every dirty file, then every outstanding publication of
  // `paths`, or of any path without them.
  const commitIfNeeded = useCallback((paths?: readonly string[], before?: number): Promise<void> =>
    runCommitGate(paths, before), []);
  const commitRef = useRef(commitIfNeeded);
  commitRef.current = commitIfNeeded;

  // A gesture that writes `path`'s working copy, recorded from its first line
  // to its end: a document moves to another window only once every such
  // gesture has finished, including one that still awaits a gate or a probe
  // before its write starts.
  const writeGesture = useCallback(<T,>(path: string, run: () => Promise<T>): Promise<T> => {
    const working = readState().files.get(path)?.workingPath;
    return working ? withDocumentWrite([working], run) : run();
  }, [readState]);

  // Fire-and-forget variant for gates/effects/buttons: reports instead of
  // throwing. Flows that must abort on failure (save, close) await
  // commitIfNeeded directly and handle the rejection themselves.
  const commitAndReport = useCallback(async () => {
    historyRetry.current = null;
    try {
      await commitRef.current();
    } catch (err) {
      setCommitError(
        tChrome('app.commit.failedRetry', {
          message: errorText(err),
        }),
      );
    }
  }, []);

  // Register the commit gate so panel operations (which snapshot the working
  // file before mutating it) flush pending canvas edits first.
  useEffect(() => {
    setCommitGate(() => pendingRef.current());
    return () => setCommitGate(null);
  }, []);

  useEffect(() => {
    setStageCredentialCaller(callRaw);
    setSealedReader(callRaw);
    return () => {
      setStageCredentialCaller(null);
      setSealedReader(null);
    };
  }, [callRaw]);

  const releaseCredentials = useCallback((path: string, workingPath: string) => {
    forgetLostCredential(workingPath);
    return releaseDocumentCredentials(path, workingPath, readState().files.has(path), callRaw);
  }, [callRaw, readState]);
  const credentialHolders = useRef(new Map<string, string>());
  useEffect(() => {
    for (const { path, workingPath } of droppedCredentials(credentialHolders.current, state.files)) {
      void releaseCredentials(path, workingPath);
    }
  }, [state.files, releaseCredentials]);

  // Create a working copy, open it with its credentials, read bytes + page
  // count. Shared by opening files and by importing a file's pages into a
  // document. Returns null if the user cancelled an encrypted file.
  // The user password goes to the pdf.js password store and nowhere else: the
  // returned object is spread into OPEN_FILE / REGISTER_IMPORT_SOURCE.
  const prepareFileBytes = useCallback(
    async (
      filePath: string,
    ) => {
      const name = filePath.split(/[\\/]/).pop() || filePath;
      return prepareDocumentWorkingCopy(filePath, name, {
        createWorkingCopy: file.createWorkingCopy,
        readBuffer: file.readBuffer,
        rememberPassword: rememberDocumentPassword,
        releaseCredentials,
        removeWorkingCopy: file.remove,
        call: (method, params) => call(method, params) as unknown as Promise<Record<string, unknown>>,
        askPassword: showPasswordPrompt,
        askCertificate: showCertUnlockPrompt,
        wrongPassword: () => tChrome('app.open.incorrectPassword'),
        certificateOpened: (fileName, recipient) => {
          void showNotice(
            tChrome('dialog.certUnlock.openedTitle'),
            tChrome('dialog.certUnlock.opened', { name: fileName, ...recipient }),
          );
        },
      });
    },
    [call, releaseCredentials, showPasswordPrompt, showCertUnlockPrompt, showNotice],
  );

  useEffect(() => {
    setCredentialUnlocker(async (workingPath) => {
      const record = [...readState().files.values()].find((f) => f.workingPath === workingPath);
      if (!record) return true;
      // Locked, never gated or recovered: this runs inside a call's credential
      // recovery, and `open_document_attempt` can decrypt the working copy in
      // place, so it waits for a commit or a reader that holds that copy.
      return unlockLostDocument(record, {
        call: callLocked,
        askPassword: showPasswordPrompt,
        askCertificate: showCertUnlockPrompt,
        wrongPassword: () => tChrome('app.open.incorrectPassword'),
        rememberPassword: rememberDocumentPassword,
      });
    });
    let stop: (() => void) | undefined;
    let active = true;
    void engine.onCredentialLost(markCredentialLost).then((unlisten) => {
      if (active) stop = unlisten;
      else unlisten();
    }, () => {});
    return () => {
      active = false;
      stop?.();
      setCredentialUnlocker(null);
    };
  }, [callLocked, readState, showPasswordPrompt, showCertUnlockPrompt]);

  const stateRef = useRef(state);
  stateRef.current = state;

  // Every flow that closes a document (a tab's ×, Close All, a hand-off, a
  // document retired to an import source) ends with its path leaving the set
  // of real documents. Its reading view is forgotten there, once, so a reopen
  // resolves from the saved row rather than from the closed session's panes.
  const documentPaths = useRef(new Set<string>());
  useEffect(() => {
    const current = new Set<string>();
    for (const [path, entry] of state.files) if (!entry.importOnly) current.add(path);
    for (const path of documentPaths.current) if (!current.has(path)) forgetLiveReadingView(path);
    documentPaths.current = current;
  }, [state.files]);

  // Launch-time dead-recent cleanup (auto-removes only positively confirmed
  // missing local files; never a sourceUrl entry, never anything merely
  // indeterminate — see sweepDeadRecents). Runs once, after hydration, without
  // blocking first render. Reads through stateRef so the list it sweeps is the
  // hydrated one, not the empty pre-hydration closure value.
  useEffect(() => {
    void sweepDeadRecents(
      () => stateRef.current.ui.recentFiles,
      (paths) => file.classifyRecentPaths(paths),
    ).then((result) => {
      if (result) dispatch({ type: 'UI_SET_RECENT_FILES', files: result.next });
    });
    // `dispatch` is stable, so the list is still a once-at-mount effect.
  }, [dispatch]);

  // Documents this window has handed to another and not yet heard the outcome
  // for. A handover moves ownership before the receiving window has opened
  // anything, so a window destroyed in that gap gives the document back — and
  // whether that return means "keep the tab you were about to close" or "open
  // this again" is a question only the hand-off in flight can answer.
  const handOffsInFlight = useRef(new Map<string, { returned: boolean }>());
  const handOffGate = useRef(new HandOffGate());

  // A newly opened document's own initial view. The workbench half (spread
  // direction, navigation pane, reading mode) lands as one reducer act, and
  // only for the document the open lands on: those are window-wide, and a
  // document opened behind it must not move them. The reading-view half
  // (layout, scrolling, zoom, opening page) is parked in the store as a seed
  // for every fresh document; the document's view applies it when it mounts
  // with no live or saved view. With "Use the document's initial view" off,
  // only the spread direction moves. A catalog this cannot read never blocks
  // an open.
  const applyInitialView = useCallback(
    async (path: string, workingPath: string, workbench: boolean) => {
      let view;
      try {
        view = parseInitialView(
          (await call('get_initial_view', { file: workingPath })) as unknown as Record<string, unknown>,
        );
      } catch {
        return;
      }
      const opened = readState().files.get(path);
      if (!opened || opened.importOnly) return;
      const plan = initialViewPlan(view);
      const honour = getSettings().viewHonourDocumentView;
      const applied = honour ? plan : { ...plan, navPane: null, readingMode: null, page: null, seed: null };
      if (workbench && planMovesWorkbench(applied, stateRef.current.ui.spreadDirection)) {
        dispatch({ type: 'UI_APPLY_INITIAL_VIEW', plan: applied });
      }
      if (applied.seed) seedReadingView(path, applied.seed);
    },
    [call, dispatch, readState],
  );

  // Open files, then focus the last opened document's tab (opening a file is
  // an explicit request to view it). Already-open files are
  // re-activated. Recent list accumulates once so a multi-open batch doesn't
  // clobber itself.
  // `focus: false` opens without moving the user: a panel's "Open a PDF"
  // button is a way to give the PANEL a file, not a request to go read it.
  // That difference used to justify a whole second implementation of "open some
  // files" (useActiveFile.openNewFiles), which then diverged from this one FOUR
  // times — including losing encryption support entirely, so a panel's Open
  // button could not open a password-protected PDF at all. One implementation,
  // one flag.
  // Tell the user which window holds what they asked for, and offer to go
  // there. A refusal that names one window is a routing decision rather than a
  // wall; a batch spanning several windows has nowhere single to send them, so
  // it states the fact and stops.
  const reportClaimRefusal = useCallback(
    async (refused: ClaimRefusal[], kind: 'window' | 'import'): Promise<void> => {
      const names = refused
        .map((r) => r.path.split(/[\\/]/).pop() ?? r.path)
        .join(', ');
      const running = refused.find((r) => r.folder);
      if (running?.folder) {
        await showNotice(
          tChrome('app.window.folderRunTitle'),
          tChrome('app.window.openInRunFolder', { names, folder: running.folder }),
        );
        return;
      }
      const title = tChrome('app.window.claimTitle');
      const body = tChrome(
        kind === 'import' ? 'app.window.importElsewhere' : 'app.window.openElsewhere',
        { names },
      );
      const owner = soleOwner(refused);
      if (!owner) {
        await showNotice(title, body);
        return;
      }
      const go = await showActionConfirm(title, body, tChrome('app.window.focusOther'));
      if (go) await app.focusWindow(owner);
    },
    [showNotice, showActionConfirm],
  );

  // Every output picker of this window reports an answer that names an open
  // document here, then asks again.
  useEffect(() => {
    setHeldOutputReporter(async (path, holder) => {
      const name = path.split(/[\\/]/).pop() ?? path;
      const title = tChrome('app.window.outputOpenTitle');
      if (holder.sameWindow) {
        await showNotice(title, tChrome('app.window.outputOpenHere', { name }));
        return;
      }
      const go = await showActionConfirm(
        title,
        tChrome('app.window.outputOpenElsewhere', { name }),
        tChrome('app.window.focusOther'),
      );
      if (go) await app.focusWindow(holder.owner);
    });
    return () => setHeldOutputReporter(null);
  }, [showNotice, showActionConfirm]);

  // ONE notice for a whole open batch, whatever its size. A file that never
  // appears is the one case where silence is wrong: the user made a request
  // and the application did nothing visible. Per-file reasons are carried
  // inside a single message rather than a dialog each, so opening a folder of
  // damaged files stays one interruption.
  const reportOpenSummary = useCallback(
    async (summary: OpenSummary): Promise<void> => {
      if (summary.kind === 'none') return;
      const title = tChrome('app.open.failedTitle');
      if (summary.kind === 'single') {
        await showNotice(
          title,
          tChrome('app.open.failedOne', { name: summary.name, reason: summary.reason }),
        );
        return;
      }
      const failures = summary.failures
        .map((f) => tChrome('app.open.failureItem', { name: f.name, reason: f.reason }))
        .join(' ');
      await showNotice(
        title,
        tChrome('app.open.failedBatch', {
          opened: tNumber(summary.openedCount),
          total: tNumber(summary.totalCount),
          failures,
        }),
      );
    },
    [showNotice],
  );

  // `index` is a tab position for the opens that have one — a tab dropped in
  // from another window lands at the gap its caret marked, and a batch lands
  // in order from there. Every other open appends; a stale index clamps.
  // `webOrigin` is the address a downloaded copy came from (File ▸ Open from
  // Web Address). It travels with the open rather than being looked up later:
  // it decides where File ▸ Save goes for that document, and it is the
  // provenance the recent list shows and re-opens by.
  // `reportFailures: false` takes the notice off this funnel and hands the
  // outcomes back instead — for the one caller that already shows the refusal
  // in its own surface (Open from Web Address, beside the address it typed).
  // Everything else gets the notice, because the alternative is the defect
  // this exists to close: the user picked a file and nothing happened.
  const openFlights = useRef(createOpenFlights());
  // Same-window open and import paths must not replace a source buffer while
  // an import is indexing it or publishing PageRefs that address its pages.
  const sourcePathOperations = useRef(createPathOperationLock());
  const claimHolds = useRef(createClaimHolds());
  // Whether this window still uses `path`: a document or import source of it,
  // or an open or import of it that has not finished. A release is sent only
  // when this answers false at the release's turn.
  const pathInUse = useCallback(
    (path: string): boolean => readState().files.has(path) || claimHolds.current.held(path),
    [readState],
  );
  // An import source leaves `files` once no page references it; its read claim
  // goes with it.
  const filesSeen = useRef(state.files);
  useEffect(() => {
    const retained = retainedImportSources(filesSeen.current, state.files);
    const departed = departedImportSources(filesSeen.current, state.files);
    filesSeen.current = state.files;
    if (retained.length > 0) {
      void downgradeImportSourceClaims(
        retained,
        (path) => readState().files.get(path)?.importOnly === true,
      );
    }
    if (departed.length > 0) void releasePaths(departed, pathInUse);
  }, [state.files, pathInUse, readState]);
  const openByPaths = useCallback(async (
    paths: string[],
    opts?: {
      focus?: boolean;
      index?: number;
      webOrigin?: string;
      reportFailures?: boolean;
      onPathOpenResult?: (path: string, opened: boolean) => void | Promise<void>;
    },
  ): Promise<OpenSummary> => {
    // Every file this batch reached a verdict on. A cancelled password prompt
    // is neither: the user answered the question and the answer was no.
    const outcomes: OpenOutcome[] = [];
    let recent = stateRef.current.ui.recentFiles;
    const successfulOpens: typeof recent = [];
    let lastOpened: string | null = null;
    let inserted = 0;
    // The files this batch really OPENED (not re-activated). Only a fresh open
    // applies an initial view: re-activating a tab must not undo a layout the
    // user chose while it was open.
    const freshlyOpened: { path: string; workingPath: string }[] = [];
    let changed = false;
    // Claimed but not yet accounted for — released in the finally.
    let unopened = new Set<string>();
    // Held from before the claim is sent until the finally: no release by
    // another flow of this window drops the claim this open works under.
    let holding: string[] = [];
    // One placeholder tab per path this batch will actually read (issue #43):
    // the user sees the request land before the claim, the working copy and
    // the engine's first reads. Removed in the finally whatever happened.
    const placeholders = new Map<string, PendingOpenHandle>();
    try {
      // THE PATH-IDENTITY GATE. File identity is the raw path string
      // app-wide (`state.files` keys, tabs, recents, activeFileId,
      // PageRef.sourceDocId), and Windows spells the same file many ways —
      // case, slash direction, 8.3 short names. Rust producers (dialogs,
      // argv, second instance) canonicalize at the source; this covers what
      // arrives through the webview (drops, recents persisted before the
      // gate, the harness), so `C:\a.pdf` and `c:\A.PDF` are ONE file from
      // here on. One authority (the Rust canonicalizer), applied at the one
      // funnel every open flows through — NOT a local string normalize,
      // which is what the old tracked gap warned against.
      const canonical = await app.canonicalizePaths(paths);
      // Web-download provenance must survive a cross-window hand-off (Move to
      // New Window, a torn-off tab), where the handover carries the PATH ONLY —
      // never a page or document id, whose generation counters are per-realm.
      // The origin is registered here on the open that downloaded it and
      // recovered here, by path, on any later open of that temp copy — so
      // `saveRouteFor` still routes Save to Save As in the window it moved to.
      //
      // Both the register and the recover are BEST-EFFORT: this map is only how
      // a HAND-OFF relearns the origin. The window that downloaded the file
      // already carries it in `opts.webOrigin` and threads it straight into
      // OPEN_FILE below — so a failed IPC here can never keep a same-window
      // web-open from routing Save to Save As, nor abort the open itself.
      const canonicalSet = [...new Set(canonical)];
      // Not for a path already open as a document (that is a re-activation,
      // instant) nor one another open of this window is already reading (its
      // placeholder stands for both).
      for (const filePath of canonicalSet) {
        const existing = readState().files.get(filePath);
        if (existing && !existing.importOnly) continue;
        if (openFlights.current.pending(filePath)) continue;
        const handle = pendingOpens.begin(filePath, filePath.split(/[\\/]/).pop() || filePath);
        if (handle) placeholders.set(filePath, handle);
      }
      if (opts?.focus !== false) {
        const first = placeholders.keys().next();
        if (!first.done) pendingOpens.focus(first.value);
      }
      // Asked now and answered later: the recovery read runs beside the
      // claim below rather than as one more serial hop before it, and it is
      // first consulted only once a document lands.
      const recoveringOrigins = opts?.webOrigin
        ? null
        : app.webOriginsFor(canonicalSet).catch(() => ({}) as Record<string, string>);
      let recoveredOrigins: Record<string, string> | null = null;
      const originFor = (filePath: string): string | undefined =>
        opts?.webOrigin ?? recoveredOrigins?.[filePath];
      //
      // The same path twice in one batch is one open. Nothing upstream
      // dedupes: `spectrapdf.exe a.pdf a.pdf` really arrives as two
      // entries — and post-gate, `a.pdf A.PDF` collapses here too. One entry
      // per path is one claim and one outcome in the batch's report.
      // THE OWNERSHIP GATE. A path is live in at most one window, and the
      // claim is taken before any bytes are read: `create_working_copy` mints
      // a fresh temp directory per call, so a second window opening the same
      // file gets an independent edit session on a private copy, and the two
      // are reconciled by whichever bare `save_as` copy lands last. The claim
      // sits here rather than at commit time because by commit time both
      // sessions exist and one of them has to be thrown away.
      holding = canonicalSet;
      claimHolds.current.hold(holding);
      const { granted, refused } = await claimPaths(canonicalSet, 'write');
      if (recoveringOrigins) recoveredOrigins = await recoveringOrigins;
      for (const r of refused) pendingOpens.settle(placeholders.get(r.path));
      if (refused.length > 0) void reportClaimRefusal(refused, 'window');
      unopened = new Set(granted);
      if (opts?.webOrigin) {
        const origin = opts.webOrigin;
        await Promise.all(
          granted.map((p) => app.registerWebOrigin(p, origin).catch(() => {})),
        );
      }
      for (const filePath of granted) {
        const fileName = filePath.split(/[\\/]/).pop() || filePath;
        // An open of this path already in flight (another call of this funnel)
        // is waited for, and its verdict stands: one path, one open.
        const step = await openPathOnce(openFlights.current, filePath, {
          // Already open as a real DOCUMENT → just re-activate it. A byte-only
          // import source doesn't count: it has an entry in `files` but no
          // tab, nothing ever upgrades the flag, and `focusTab` rejects a doc
          // tab for it — so treating it as "already open" made File ▸ Open on
          // a file you had previously imported pages FROM a permanent no-op
          // with no feedback. Fall through and open it properly instead. Read
          // from the store, which every dispatch settles synchronously.
          isOpen: () => {
            const existing = readState().files.get(filePath);
            return !!existing && !existing.importOnly;
          },
          reactivate: async () => {
            outcomes.push({ name: fileName, reason: null });
            dispatch({ type: 'SET_ACTIVE_FILE', path: filePath });
            recent = await recordRecentOpen(recent, filePath, Date.now(), originFor(filePath)); // only on success — a cancel/throw
            const recorded = recent.find((entry) => entry.path === filePath);
            if (recorded) successfulOpens.push(recorded);
            lastOpened = filePath;                  // must not pollute Recent (regression)
            changed = true;
          },
          open: () => sourcePathOperations.current.run([filePath], async () => {
            // Closed while it waited its turn: nothing has been read yet, and
            // like a cancelled password prompt it is no verdict at all.
            const placeholder = placeholders.get(filePath);
            if (placeholder?.cancelled) return false;
            if (readState().files.get(filePath)?.importOnly) {
              // Upgrading a ghost REPLACES bytes that other documents' pending
              // pages still point into (`PageRef.sourceDocId` + a positional
              // `sourcePageIndex`, resolved at commit by `bytesFor`). If the
              // file changed on disk since the import, those indices now mean
              // something else — a silent wrong page, or a throw at commit.
              // Flush first, so the imported pages are materialized into their
              // own files and nothing references these bytes any more.
              // `prepareFileBytes` can't be relied on for this: its only
              // engine call is `check_encrypted`, which is an INTERNAL_METHOD
              // and so deliberately ungated.
              const ghost = readState().files.get(filePath)?.workingPath;
              await runCommitGate(ghost ? [ghost] : undefined);
            }
            // THE REFUSAL SEAM. `prepareFileBytes` mints the working copy and
            // runs the engine's first reads; anything the file is too broken
            // for throws HERE, and used to propagate out of the funnel into a
            // rejection nobody caught. A throw is one file's verdict, never
            // the batch's: the loop continues, the claim on this path is
            // released by the finally, and the batch reports every outcome
            // once at the end.
            let prepared: Awaited<ReturnType<typeof prepareFileBytes>>;
            try {
              prepared = await prepareFileBytes(filePath);
            } catch (err) {
              outcomes.push({
                name: fileName,
                reason: translateOpenFailure(err instanceof Error ? err.message : String(err), {
                  name: fileName,
                  path: filePath,
                }),
              });
              return false;
            }
            if (!prepared) return false; // cancelled encrypted file
            if (placeholder?.cancelled) {
              // Closed while it was opening: the copy is this funnel's to
              // throw away, exactly as a refused open's would be.
              await discardDocumentWorkingCopy(filePath, prepared.workingPath, {
                releaseCredentials,
                removeWorkingCopy: file.remove,
              }).catch(() => {});
              return false;
            }
            outcomes.push({ name: fileName, reason: null });
            dispatch({
              type: 'OPEN_FILE',
              path: filePath,
              ...prepared,
              index: opts?.index === undefined ? undefined : opts.index + inserted,
              webOrigin: originFor(filePath),
            });
            // The placeholder becomes the document. If its loading pane was
            // showing, the document shows now rather than at the batch's end.
            const wasShowing = pendingOpens.snapshot().focused === filePath;
            pendingOpens.settlePath(filePath);
            if (wasShowing && opts?.focus !== false) {
              dispatch({ type: 'UI_FOCUS_TAB', tab: { doc: filePath } });
            }
            inserted += 1;
            recent = await recordRecentOpen(recent, filePath, Date.now(), originFor(filePath));
            const recorded = recent.find((entry) => entry.path === filePath);
            if (recorded) successfulOpens.push(recorded);
            lastOpened = filePath;
            freshlyOpened.push({ path: filePath, workingPath: prepared.workingPath });
            changed = true;
            return true;
          }),
        });
        pendingOpens.settle(placeholders.get(filePath));
        await opts?.onPathOpenResult?.(filePath, step === 'opened' || step === 'reactivated');
        // A document holds the claim now; any other path is released in the
        // finally unless this window uses it by then.
        if (step === 'opened' || step === 'reactivated') unopened.delete(filePath);
      }
    } finally {
      // Flush whatever succeeded even if a later file threw (a malformed PDF
      // mid-batch would otherwise strand the opened tabs unfocused + unrecorded).
      // An awaited hand-off can let another window clear/remove/open entries
      // after this batch's last write. Reconcile only this batch's completed
      // opens with the latest markers and stored list; a stale mirror cannot
      // undo a clear or a removal.
      if (changed) {
        const finalRecent = await persistSuccessfulRecentOpensSafely(successfulOpens).catch(readRecent);
        dispatch({ type: 'UI_SET_RECENT_FILES', files: finalRecent });
      }
      if (lastOpened && opts?.focus !== false) dispatch({ type: 'UI_FOCUS_TAB', tab: { doc: lastOpened } });
      // A claim outlives only what it protects: a cancelled password prompt or
      // a file that threw mid-batch must not leave this window holding a path
      // it never opened.
      for (const handle of placeholders.values()) pendingOpens.settle(handle);
      claimHolds.current.drop(holding);
      if (unopened.size > 0) void releasePaths([...unopened], pathInUse);
    }
    // Outside the finally: an initial view is a courtesy on top of a
    // completed open, never a reason for the open itself to report a failure.
    const landing = opts?.focus !== false ? lastOpened : null;
    await Promise.all(
      freshlyOpened.map((f) => applyInitialView(f.path, f.workingPath, f.path === landing)),
    );
    const summary = summarizeOpenOutcomes(outcomes);
    // Unawaited, like every other notice this funnel raises: the notice is
    // dismissed by the user, and an open that has already done everything it
    // can must not stay pending until they get to it.
    if (opts?.reportFailures !== false) void reportOpenSummary(summary);
    return summary;
  }, [dispatch, readState, pathInUse, prepareFileBytes, releaseCredentials, applyInitialView, reportClaimRefusal, reportOpenSummary]);

  // A loading pane stands over the content only until the user goes
  // somewhere: any change of the focused tab takes it down (the open itself
  // carries on, and its tab stays in the strip).
  const pending = usePendingOpens();
  const pendingShowing = pending.focused === null
    ? null
    : pending.items.find((p) => p.path === pending.focused) ?? null;
  const focusedTabKey = isDocTab(focusedTab) ? `doc:${focusedTab.doc}` : focusedTab;
  useEffect(() => {
    pendingOpens.focus(null);
  }, [focusedTabKey]);

  // Import one or more files' pages INTO an existing document at an index (the
  // add-page ghost and per-position drops). Each file is registered
  // byte-only (no strip) and its pages spliced in — atomic, undoable. Files
  // already open are reused. A cancelled encrypted file is skipped.
  const importFilesIntoDoc = useCallback(
    async (rawPaths: string[], toDocId: string, toIndex: number) => {
      // Adding pages changes the destination's page TREE, which is
      // `page-structure`: the append tier carries it on an approval-signed
      // document and no certification permits it. Asked first, before a claim
      // is taken or a byte is read, so a refusal costs nothing.
      const dest = stateRef.current.workspace.documents.find((d) => d.id === toDocId);
      if (!dest) return;
      const destinationPath = dest.path;
      if (!(await confirmPageEdit([destinationPath], 'page-structure'))) return;
      // Import sources are `files` entries keyed by path too — the same
      // identity gate as openByPaths (a case-variant drop must reuse the
      // already-registered source, not mint a second ghost) INCLUDING its
      // batch dedup: post-canonicalization, two spellings in one dialog
      // batch are the same string, and `state.files` is a stale snapshot
      // for this whole call — without the Set both passes take the
      // "unregistered" branch and IMPORT_PAGES splices duplicate PageRef
      // ids into the document (regression).
      // A READ claim excludes writers in other windows: an import source's
      // pending pages resolve by (source, positional index) at commit time, so
      // a writer changing that file turns those indices into different content.
      // Two readers coexist. Within this window, the arbiter upgrades one
      // owner's read claim to write, so sourcePathOperations also serializes
      // imports with opens through the final IMPORT_PAGES dispatch.
      const canonicalImports = [...new Set(await app.canonicalizePaths(rawPaths))];
      // Held from before the claim is sent until the finally: no release by
      // another flow of this window drops the claim this import reads under.
      claimHolds.current.hold(canonicalImports);
      try {
        await sourcePathOperations.current.run([...canonicalImports, destinationPath], async () => {
          // The target can close while the signed-edit confirmation or source
          // claims are pending. Re-prove the same document still owns these
          // bytes after acquiring both endpoint locks; a reopened tab at the
          // same path is not the stale document the drop targeted.
          const currentDestination = readState().workspace.documents.find((d) => d.id === toDocId);
          if (
            !currentDestination ||
            currentDestination.path !== destinationPath ||
            !readState().files.has(destinationPath)
          ) return;
          // Take the shared cross-window claim only after the local path locks:
          // otherwise a hand-off could transfer an existing write claim while
          // this import waits locally to start reading the same source.
          const claimed = await claimPaths(canonicalImports, 'read');
          if (claimed.refused.length > 0) void reportClaimRefusal(claimed.refused, 'import');
          const filePaths = claimed.granted;
          const toRegister: {
            path: string;
            workingPath: string;
            name: string;
            pageCount: number;
            buffer: PdfBuffer;
            security: DocumentSecurity;
          }[] = [];
          let registered = false;
          try {
            const allPages: PageRef[] = [];
            const sources: { path: string; buffer: PdfBuffer }[] = [];
            for (const filePath of filePaths) {
              // Read only after the shared path lock: an open/import that ran
              // first has now published its bytes and page references, while a
              // later open cannot replace these bytes before IMPORT_PAGES lands.
              const existing = readState().files.get(filePath);
              let src: { workingPath: string; name: string; buffer: PdfBuffer; pageCount: number };
              if (existing?.buffer) {
                src = {
                  workingPath: existing.workingPath,
                  name: existing.name,
                  buffer: existing.buffer,
                  pageCount: existing.pageCount,
                };
              } else {
                const prepared = await prepareFileBytes(filePath);
                if (!prepared) continue;
                toRegister.push({ path: filePath, ...prepared });
                src = prepared;
              }
              const docs = await indexImportSource({
                path: filePath,
                workingPath: src.workingPath,
                name: src.name,
                pageCount: src.pageCount,
                buffer: src.buffer,
                dirty: false,
                undoStack: [],
                redoStack: [],
                importOnly: true,
              });
              for (const d of docs) allPages.push(...d.pages);
              sources.push({ path: filePath, buffer: src.buffer });
            }
            if (allPages.length === 0) return;
            for (const reg of toRegister) dispatch({ type: 'REGISTER_IMPORT_SOURCE', ...reg });
            registered = true;
            dispatch({ type: 'IMPORT_PAGES', toDocId, toIndex, pages: allPages, sources });
          } finally {
            // A source prepared and never registered has no `files` entry for
            // the release effect to notice.
            if (!registered) {
              await Promise.all(toRegister.map((reg) => discardDocumentWorkingCopy(reg.path, reg.workingPath, {
                releaseCredentials,
                removeWorkingCopy: file.remove,
              })));
            }
          }
        });
      } finally {
        claimHolds.current.drop(canonicalImports);
        // Release every source path even when destination revalidation returned
        // before the claim call. At the release's turn, a document, retained
        // import source, open or another import still in use keeps its claim.
        void releasePaths(canonicalImports, pathInUse);
      }
    },
    [
      readState,
      dispatch,
      pathInUse,
      prepareFileBytes,
      reportClaimRefusal,
      confirmPageEdit,
      releaseCredentials,
    ],
  );

  // A created PDF opens through the funnel; `recognize` then opens Scan & OCR
  // on it only when the open left THAT document showable, so a refused open
  // cannot arm OCR on whatever document was already active.
  const openCreatedPdf = useCallback(
    async (path: string, options?: { recognize?: boolean }) => {
      await openByPaths([path]);
      if (!options?.recognize) return;
      const [target] = await app.canonicalizePaths([path]);
      // A refused open has already reported itself through the funnel.
      if (!target || showableDoc(readState()) !== target) return;
      if (invokeCommand('tools.open.ocr')) return;
      void showNotice(
        tChrome('app.recognize.title'),
        commandBlockText('tools.open.ocr') ?? tChrome('app.recognize.unavailable'),
      );
    },
    [openByPaths, readState, showNotice],
  );

  // The canvas publishes its drop resolver here.
  const dropResolverRef = useRef<CanvasDropResolver | null>(null);

  // Where a Create PDF opened by a drop ONTO a document puts its result: the
  // drop point, so converted pages land where they were dropped (#42). Null
  // for every other way the dialog opens; cleared when it closes.
  const createPdfInsertRef = useRef<{ docId: string; index: number } | null>(null);

  // Only PDFs enter the page tier. Images and other convertible sources
  // dropped on a page open the Create PDF dialog (whose result is then
  // inserted at the drop point) instead of failing inside the import; a kind
  // nothing converts is ignored.
  const dropOntoDoc = useCallback(
    async (paths: string[], docId: string, index: number) => {
      const convertible = paths.filter((p) => classifySource(p) !== '' && classifySource(p) !== 'pdf');
      const importable = paths.filter((p) => /\.pdfx?$/i.test(p));
      if (convertible.length > 0) {
        createPdfInsertRef.current = { docId, index };
        setCreatePdfSeed(convertible);
        setCreatePdfOutputMode(null);
        setShowCreatePdf(true);
      }
      if (importable.length > 0) await importFilesIntoDoc(importable, docId, index);
    },
    [importFilesIntoDoc],
  );

  // The Create PDF result: inserted at the drop point when the dialog came
  // from a drop onto a still-open document, else opened as before. Asking for
  // OCR on the result is asking for it as its own document, so that opens.
  const openOrInsertCreatedPdf = useCallback(
    async (path: string, options?: { recognize?: boolean }) => {
      const at = createPdfInsertRef.current;
      if (at && !options?.recognize && readState().workspace.documents.some((d) => d.id === at.docId)) {
        await importFilesIntoDoc([path], at.docId, at.index);
        return;
      }
      await openCreatedPdf(path, options);
    },
    [importFilesIntoDoc, openCreatedPdf, readState],
  );
  const openOrInsertAllCreated = useCallback(
    async (paths: string[]) => {
      const at = createPdfInsertRef.current;
      if (at && readState().workspace.documents.some((d) => d.id === at.docId)) {
        await importFilesIntoDoc(paths, at.docId, at.index);
        return;
      }
      await openByPaths(paths);
    },
    [importFilesIntoDoc, openByPaths, readState],
  );

  // A native drag hovering over the window: the Pages panel draws its
  // insertion marker under the pointer (and clears it off the panel).
  const handleDragHover = useCallback((position?: { x: number; y: number }) => {
    const surface = getExternalDropSurface();
    if (!surface) return;
    if (!position) {
      surface.hover(null);
      return;
    }
    const dpr = window.devicePixelRatio || 1;
    surface.hover({ x: position.x / dpr, y: position.y / dpr });
  }, []);

  const handleFilesDropped = useCallback(
    async (paths: string[], position?: { x: number; y: number }) => {
      // A drop landing ON a document while a doc tab is focused imports its
      // pages into that document at the drop point. A miss falls
      // through to opening the files (which focuses the last one's tab).
      // A zoom refusal from the resolver is recorded, not announced here: the
      // routes below produce different outcomes (a Combine list, the Create-PDF
      // dialog, nothing at all for an unsupported kind), and a notice naming an
      // outcome fires only on the branch that actually produces it.
      let refusedZoom = false;
      // A drop over the Pages panel is the panel's: between two thumbnails it
      // imports there; anywhere else on the panel it falls through to opening,
      // and never to the canvas resolver, which would map the point to
      // whatever board position lies under the pane (#42).
      const surface = position ? getExternalDropSurface() : null;
      const dpr = window.devicePixelRatio || 1;
      const overSurface = !!(position && surface?.contains(position.x / dpr, position.y / dpr));
      if (position && surface && overSurface) {
        const target = surface.resolve(position.x / dpr, position.y / dpr);
        if (target) {
          await dropOntoDoc(paths, target.docId, target.index);
          return;
        }
      } else if (inDocTab && position && dropResolverRef.current) {
        const target = dropResolverRef.current(position.x / dpr, position.y / dpr);
        if (target && 'docId' in target) {
          await dropOntoDoc(paths, target.docId, target.index);
          return;
        }
        if (target) refusedZoom = true;
      }
      // Drop-to-combine: while the Combine dialog is open a
      // drop is an ADD, whatever the kinds are — including PDFs, which the
      // funnel would otherwise open in their own tabs behind the dialog the
      // user is building a list in. Read through a ref so the drop handler
      // does not re-bind every time the dialog opens or closes.
      if (showCombineRef.current) {
        const accepted = paths.filter((p) => classifySource(p) !== '');
        if (accepted.length > 0) {
          setCombineSeed(accepted);
          setCombineTarget(null);
        }
        return;
      }
      // A drop carrying files the open funnel cannot take (a .docx, a
      // .png, a .ps) used to do NOTHING. It now offers to convert them,
      // through the same dialog, pre-populated — and the funnel rule holds,
      // because everything still lands in openByPaths once a PDF exists.
      const convertible = paths.filter((p) => classifySource(p) !== '' && classifySource(p) !== 'pdf');
      const pdfs = paths.filter((p) => classifySource(p) === 'pdf');
      if (convertible.length > 0) {
        createPdfInsertRef.current = null;
        setCreatePdfSeed(convertible);
        setCreatePdfOutputMode(null);
        setShowCreatePdf(true);
      }
      if (pdfs.length > 0) {
        await openByPaths(pdfs);
        // The documents are open by the time this fires, so the past tense is
        // true, and it is fire-and-forget: `showNotice` resolves on dismissal,
        // so awaiting it would hold the drop open behind an OK button for a
        // message about work already finished.
        if (refusedZoom) {
          void showNotice(
            tChrome('dialog.dropImport.zoomTitle'),
            tChrome('dialog.dropImport.zoomBody'),
          );
        }
      }
    },
    [openByPaths, dropOntoDoc, inDocTab, showNotice],
  );

  const handleOpenFile = useCallback(async (): Promise<boolean> => {
    const paths = await openFiles();
    if (paths.length > 0) {
      await openByPaths(paths);
      return true;
    }
    return false;
  }, [openFiles, openByPaths]);

  // The downloaded copy, handed to the ONE open funnel. Nothing here inspects
  // the bytes: whether they are a document is the funnel's existing question,
  // and its refusal comes back as text for the dialog to show beside the
  // address rather than as a throw nobody catches.
  const openDownloadedFile = useCallback(
    async ({ path, url }: OpenFromWebResult): Promise<OpenDownloadResult> => {
      let didOpen = false;
      try {
        // The funnel's own notice is suppressed here and only here: this
        // dialog shows the refusal beside the address the user typed, and two
        // surfaces for one refusal is the noise the open path does not have.
        const summary = await openByPaths([path], {
          webOrigin: url,
          reportFailures: false,
          onPathOpenResult: (_openedPath, opened) => { didOpen = opened; },
        });
        if (didOpen) return { kind: 'opened' };
        // The path is the download's temporary copy, which names nothing the
        // user chose; the dialog already names the address.
        if (summary.kind === 'single') return { kind: 'refused', detail: withoutFilePath(errorText(summary.reason), path) };
        if (summary.kind === 'batch' && summary.failures.length > 0) {
          return { kind: 'refused', detail: withoutFilePath(errorText(summary.failures[0].reason), path) };
        }
        return { kind: 'notOpened' };
      } catch (err) {
        // Once OPEN_FILE has landed, a later courtesy step (such as the
        // initial-view preference) must not make the caller discard the temp
        // source that now backs this tab.
        if (didOpen) return { kind: 'opened' };
        return {
          kind: 'refused',
          detail: withoutFilePath(errorText(err), path),
        };
      }
    },
    [openByPaths],
  );

  // Add-page ghost: pick file(s) and import their pages into a document.
  const handleAddPages = useCallback(
    async (docId: string, toIndex: number) => {
      const paths = await openFiles();
      if (paths.length > 0) await importFilesIntoDoc(paths, docId, toIndex);
    },
    [openFiles, importFilesIntoDoc],
  );

  // Document ▸ Insert Pages ▸ …. Both land AFTER the page being read
  // (`insertAnchor`) and both ride the byte-only import machinery — undoable
  // page-tier work, zero new commit paths.
  const insertPagesFromFile = useCallback(async () => {
    const anchor = insertAnchor(stateRef.current);
    if (!anchor) return;
    await handleAddPages(anchor.docId, anchor.index);
  }, [handleAddPages]);

  // Combine Files. Was a bare `openFiles()` into the page-tier
  // import, which is why it took PDFs only — a .docx cannot enter the page
  // tier. It opens the Combine dialog now: the conversion happens through the
  // one `create_pdf` door and only the RESULT reaches the import machinery,
  // so combining into an open document stays undoable page-tier work.
  //
  // Available with NO document open, deliberately: "combine into a new PDF"
  // is a create, and gating the command on an insert anchor made the Home
  // tab's own Combine action dead on a cold start.
  const combineFiles = useCallback(async () => {
    setCombineSeed([]);
    setCombineTarget(null);
    setShowCombine(true);
  }, []);

  // The documents Combine may add pages to. Ghost-backed ones are excluded by
  // the selector, not here — importing into a ghost would put pages in a
  // document with no tab and no dirty marker (the showableDoc hazard).
  const combineDestinations = useMemo<CombineDestination[]>(
    () =>
      showableDocuments(state).map((d) => ({
        docId: d.id,
        name: d.name,
        pages: d.pages.length,
      })),
    [state],
  );

  // Where a converted member is staged for an append: beside the destination's
  // working copy. That directory exists by construction (create_working_copy
  // made it) and is inside the fs capability's $TEMP/spectrapdf scope, so no
  // new grants and no mkdir — the insertBlankPage precedent.
  const combineWorkingDirFor = useCallback((docId: string): string | null => {
    const s = stateRef.current;
    const doc = s.workspace.documents.find((d) => d.id === docId);
    const destFile = doc ? s.files.get(doc.path) : null;
    if (!destFile) return null;
    return destFile.workingPath.replace(/[\\/][^\\/]+$/, '');
  }, []);

  const appendCombined = useCallback(
    async (docId: string, paths: string[]) => {
      const doc = stateRef.current.workspace.documents.find((d) => d.id === docId);
      if (!doc) return;
      await importFilesIntoDoc(paths, docId, doc.pages.length);
    },
    [importFilesIntoDoc],
  );

  const insertBlankPage = useCallback(async () => {
    const s = stateRef.current;
    const anchor = insertAnchor(s);
    if (!anchor) return;
    const destDoc = s.workspace.documents.find((d) => d.id === anchor.docId);
    const destFile = destDoc ? s.files.get(destDoc.path) : null;
    if (!destFile) return;
    const bytes = await buildBlankPagePdf(
      anchor.neighbor?.width,
      anchor.neighbor?.height,
    );
    // Written beside the destination's working copy: that directory exists by
    // construction (create_working_copy made it) and is inside the fs
    // capability's $TEMP/spectrapdf scope — no new grants, no mkdir.
    const dir = destFile.workingPath.replace(/[\\/][^\\/]+$/, '');
    const sep = destFile.workingPath.includes('\\') ? '\\' : '/';
    const tempPath = `${dir}${sep}blank-${crypto.randomUUID()}.pdf`;
    await file.writeBuffer(tempPath, bytes);
    await importFilesIntoDoc([tempPath], anchor.docId, anchor.index);
  }, [importFilesIntoDoc]);

  /** Where an appended scan assembles: beside the destination's working copy,
   * which exists by construction and is inside the filesystem capability's own
   * scope, so the import reads it back with no new grant. */
  const scanAppendDir = useMemo(() => {
    const anchor = insertAnchor(state);
    return anchor ? combineWorkingDirFor(anchor.docId) : null;
  }, [state, combineWorkingDirFor]);

  /** A scan's assembled PDF into the open document at the insertion anchor —
   * the byte-only import machinery, so the added pages are undoable page-tier
   * work and no new commit path exists. */
  const insertPagesFromScan = useCallback(
    async (path: string) => {
      const anchor = insertAnchor(stateRef.current);
      if (!anchor) return;
      await importFilesIntoDoc([path], anchor.docId, anchor.index);
    },
    [importFilesIntoDoc],
  );

  // Snapshot + perform operation + reload. The engine's answer is RETURNED —
  // an operation that reports a partial result can only reach the surface
  // that must say so through this value.
  //
  // THE SIGNED-DOCUMENT GATE LIVES HERE, once, keyed on the op's own edit
  // class. Every in-place operation flows through this function, so a class
  // in the roster is a question asked on every surface that runs the op —
  // which is the difference between sixteen guarded call sites and fourteen
  // unguarded ones. The two `none` ops own their own confirms, for reasons
  // the roster states.
  //
  // Consent precedes the commit gate. The operation writes only a private
  // stage; complete bytes, working file and history publish as one transaction.
  // The operation doors' permission check: an engine operation, a fill and a
  // field creation each refuse by name before any consent dialog or commit.
  // Native copy from the reading view's text layer is the one copy path no
  // command runs; a document that withholds copying refuses it here. Form
  // fields and other editable text stay the user's own to copy.
  useEffect(() => {
    const onCopy = (event: ClipboardEvent) => {
      const now = readState();
      const pageIds = selectionPageIds(window.getSelection());
      if (pageIds.length === 0 && (!showableDoc(now) || !isDocTab(now.ui.focusedTab))) return;
      const target = event.target;
      // The user guide is application text, not document content. A selection
      // that still holds PDF pages is document content wherever focus sits.
      if (isAppTextCopy(target, pageIds)) return;
      if (target instanceof HTMLElement
          && (target.isContentEditable || target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)) return;
      const block = copyBlock(now, pageIds);
      if (!block) return;
      event.preventDefault();
      void showNotice(tChrome('app.permissions.title'), capabilityBlockText(block));
    };
    document.addEventListener('copy', onCopy, true);
    return () => document.removeEventListener('copy', onCopy, true);
  }, [readState, showNotice]);

  const requireCapabilities = useCallback((path: string, capabilities: readonly Capability[]) => {
    const security = documentPermissions(readState(), path);
    for (const capability of capabilities) {
      const block = capabilityBlock(security, capability);
      if (block) throw new PermissionRefusal(block);
    }
  }, [readState]);

  const performOperation = useCallback<PerformOperation>(async (
    filePath: string,
    method: OpMethod,
    params: Record<string, unknown>,
    options,
  ) => {
    requireCapabilities(filePath, [method, ...(options?.following?.map(step => step.method) ?? [])].map(opCapability));
    const editClass = options?.structuralConsent ? 'structural' : sequenceEditClass(method, options?.following?.map(step => step.method));
    return trackInteractive(() => executeWorkspaceOperation(filePath, method, params, readState, dispatch, {
      confirm: (path, working) => editClass === 'none' ? Promise.resolve(true) : confirmEditOfSignedDoc(path, working, editClass),
      commit: (paths, before) => commitRef.current(paths, before), read: file.readBuffer, write: file.writeBuffer,
      remove: file.remove, index: readPublishedBytes, transaction: pageCommit,
      callStaged: callRaw,
      track: async (name, values, run) => isTrackableMethod(name) ? await trackOperation(name, values, run) as Awaited<ReturnType<typeof run>> : run(),
    }, options));
  }, [readState, callRaw, dispatch, confirmEditOfSignedDoc, trackOperation, requireCapabilities]);

  // Captured synchronously by the gesture, before any font, picker or confirm
  // await: a write dispatched by path alone lands in whichever session holds
  // that path when the await returns, including a reopened one.
  const gestureIntent = useCallback((path: string) => {
    const now = readState(), source = now.files.get(path);
    if (!source) throw new Error(tChrome('refusal.file.noLongerOpen'));
    return captureFileOperationIntent(now, source);
  }, [readState]);

  const redactionGeometry = useCallback(async (page: PageRef, accepted: AppState) => {
    const buffer = accepted.files.get(page.sourceDocId)?.buffer;
    if (!buffer) throw new Error(tChrome('refusal.file.noLongerOpen'));
    const proxy = await getDocumentProxy(page.sourceDocId, buffer);
    const source = await proxy.getPage(page.sourcePageIndex + 1);
    const [x0, y0, x1, y1] = source.view;
    return { box: { x: x0, y: y0, width: x1 - x0, height: y1 - y0 }, bakedRotate: source.rotate };
  }, []);

  // The redacted text can still be spelled outside page content: bookmark
  // titles, names, metadata, field values. The question lists every place and
  // removes nothing until it is answered. A scan that could not read every
  // place says so, with or without places to remove.
  const askRedactionResidue = useCallback(async (result: unknown): Promise<boolean> => {
    const residue = residueOf(result);
    if (!residue) return false;
    if (!residueRemovable(residue)) {
      await showNotice(tChrome('canvas.redact.residue.unreadTitle'), residueMessage(residue));
      return false;
    }
    return showActionConfirm(
      tChrome('canvas.redact.residue.title'),
      residueMessage(residue),
      tChrome('canvas.redact.residue.remove'),
    );
  }, [showActionConfirm, showNotice]);

  const offerRedactionResidue = useCallback((path: string, result: unknown) => writeGesture(path, async () => {
    const residue = residueOf(result);
    if (!residue || !(await askRedactionResidue(result)) || !residueRemovable(residue)) return;
    await performOperation(path, 'remove_redaction_residue', {
      ...residueRequest(residue),
      font_dir: await app.getEditFontPath(),
    }, { intent: gestureIntent(path) });
  }), [askRedactionResidue, performOperation, gestureIntent, writeGesture]);

  const handleRedactFile = useCallback(
    (path: string, marks: readonly RedactionMark[], seen: AppState): Promise<boolean> =>
      writeRedactionMarks(path, marks, seen, 'redact', readState, performOperation, redactionGeometry, gsPathIfAvailable,
        offerRedactionResidue),
    [readState, performOperation, redactionGeometry, offerRedactionResidue],
  );

  const handleSaveRedactionMarks = useCallback(
    (path: string, marks: readonly RedactionMark[], seen: AppState): Promise<boolean> =>
      writeRedactionMarks(path, marks, seen, 'save_redaction_marks', readState, performOperation, redactionGeometry, gsPathIfAvailable),
    [readState, performOperation, redactionGeometry],
  );

  // An address this app will not open is still an address the user wants.
  // One implementation, so every "we don't open this — here it is" path
  // reports a clipboard failure the same way.
  const copyToClipboard = useCallback(
    async (text: string) => {
      try {
        await navigator.clipboard.writeText(text);
      } catch {
        await showNotice(
          tChrome('app.formButton.title'),
          tChrome('app.formButton.clipboardFailed'),
        );
      }
    },
    [showNotice],
  );

  // A widget's data action, fired by the gesture the document authored it on.
  //
  // Every kind that carries no code RUNS: go-to navigates, reset and show/hide
  // and import are engine ops (undoable through the ordinary snapshot), and
  // submit builds the submission in full and then ASKS whether to send it.
  //
  // The submit arm is the app's only outbound-request path, and every step of
  // it is a person's: the document supplies an address, the app builds the
  // payload, the consent dialog shows both, and one click on chrome the app
  // drew is what transmits. The answer is never remembered. A `/URI` is still
  // not opened — there is no general shell-open surface for a
  // document-supplied string to reach — and a script, a go-to into another
  // file and an action this build does not know are reported by name and run
  // nothing.
  //
  // Reaching here at all requires the gesture the document AUTHORED on a
  // widget: this handler is called from the widget overlay's pointer, focus
  // and blur handlers and from nowhere else. No script path exists to it
  // because no script runs — `engine/document_js.py` states that the app
  // never executes document JavaScript, `lib/af-script.ts` only READS what a
  // field's scripts say, and the `javascript` action kind is reported by name
  // in the case below rather than run.
  const handleWidgetAction = useCallback(
    (path: string, fieldName: string, action: WidgetAction | null) => writeGesture(path, async () => {
      if (!action) {
        await showNotice(
          tChrome('app.formButton.title'),
          tChrome('app.formButton.noAction', { field: fieldName }),
        );
        return;
      }
      switch (action.kind) {
        case 'goto': {
          if (action.page === null) {
            await showNotice(
              tChrome('app.formButton.title'),
              tChrome('app.formButton.gotoUnresolved', { field: fieldName }),
            );
            return;
          }
          // Ids are opaque, so the jump resolves the page NUMBER against live
          // workspace state rather than building one.
          const landed = getCanvasServices()?.jumpToFilePage(path, action.page + 1) ?? false;
          if (!landed) {
            await showNotice(
              tChrome('app.formButton.title'),
              tChrome('app.formButton.gotoUnresolved', { field: fieldName }),
            );
          }
          return;
        }
        case 'reset': {
          const intent = gestureIntent(path);
          const params: Record<string, unknown> = {};
          if (action.fields) params.fields = action.fields;
          if (action.exclude) params.exclude = true;
          params.font_dir = await app.getEditFontPath();
          await performOperation(path, 'reset_form_fields', params, { intent });
          return;
        }
        case 'hide': {
          if (action.targets.length === 0) return;
          // A visibility change writes the annotation's own /F bit: the page
          // raster is drawn from the file, so a widget hidden only in memory
          // is still on the page every other reader sees. Annotate-class.
          await performOperation(path, 'set_widget_visibility', {
            targets: action.targets,
            hide: action.hide,
          });
          return;
        }
        case 'import': {
          // The action names a file; this app asks the user instead, so a
          // document can never make it read a path nobody chose. The authored
          // name is shown so the user can find the right file.
          const intent = gestureIntent(path);
          const proceed = await showProceedConfirm(
            tChrome('app.formButton.importTitle'),
            tChrome('app.formButton.import', {
              field: fieldName,
              file: action.file || tChrome('app.formButton.importNoFile'),
            }),
          );
          if (!proceed) return;
          const chosen = await dialog.pickFormDataFile();
          if (!chosen) return;
          await performOperation(path, 'import_form_data', {
            data: chosen,
            font_dir: await app.getEditFontPath(),
          }, { intent });
          return;
        }
        case 'submit': {
          const f = state.files.get(path);
          if (!f) throw new Error(tChrome('refusal.file.noLongerOpen'));
          // The reply imports into the session that submitted, at whatever
          // revision it has reached; never into a session reopened meanwhile.
          const session = f.workingPath;
          // Read-only against the document: the payload is built with the gated
          // call beside it, never through performOperation, which would replace
          // the file with its own submission.
          await runSubmission(
            {
              confirm: showProceedConfirm,
              notice: showNotice,
              consent: (ask) =>
                showSubmitConsent(ask.field, ask.url, ask.format, ask.method, ask.preview, ask.fieldCount),
              payloadPath: (stem, extension) => app.netPayloadPath(stem, extension),
              buildPayload: async (output) =>
                (await call('export_form_data', {
                  file: f.workingPath,
                  output,
                  format: action.format,
                  ...(action.fields ? { fields: action.fields, exclude: action.exclude } : {}),
                  include_empty: action.includeEmpty,
                })) as unknown as { count?: number },
              payloadBytes: (payload) => app.netPayloadBytes(payload),
              payloadSize: (payload) => app.netPayloadSize(payload),
              send: (request) => app.netRequest(request),
              saveTarget: (suggested) => dialog.saveFormDataFile(suggested),
              copyFile: (from, to) => batch.copyFile(from, to),
              copyToClipboard,
              importFormData: async (data) => {
                await performOperation(path, 'import_form_data', {
                  data,
                  font_dir: await app.getEditFontPath(),
                }, { expectedWorkingPath: session });
              },
              openDocument: async (reply) => {
                await openByPaths([reply]);
                const [opened] = await app.canonicalizePaths([reply]);
                return !!readState().files.get(opened) && !readState().files.get(opened)?.importOnly;
              },
              remove: (scratch) => file.remove(scratch),
            },
            { field: fieldName, stem: (f.name || 'form').replace(/\.pdf$/i, ''), action },
          );
          return;
        }
        case 'uri': {
          const copy = await showProceedConfirm(
            tChrome('app.formButton.externalTitle'),
            tChrome('app.formButton.uri', { field: fieldName, uri: action.uri }),
          );
          if (copy) await copyToClipboard(action.uri);
          return;
        }
        case 'javascript':
          await showNotice(
            tChrome('app.formButton.title'),
            tChrome('app.formButton.javascript', { field: fieldName }),
          );
          return;
        case 'remote':
          await showNotice(
            tChrome('app.formButton.title'),
            tChrome('app.formButton.remote', {
              field: fieldName,
              file: action.file || tChrome('app.formButton.importNoFile'),
            }),
          );
          return;
        case 'named':
          await showNotice(
            tChrome('app.formButton.title'),
            tChrome('app.formButton.named', { field: fieldName, action: action.name }),
          );
          return;
        default:
          await showNotice(
            tChrome('app.formButton.title'),
            tChrome('app.formButton.unsupported', { field: fieldName }),
          );
      }
    }),
    [
      state.files,
      call,
      performOperation,
      gestureIntent,
      showNotice,
      showProceedConfirm,
      showSubmitConsent,
      openByPaths,
      copyToClipboard,
      readState,
      writeGesture,
    ],
  );

  // A link the reader clicked in the reading view (`lib/link-follow.ts` holds
  // the routing and its reasons). Read-only against the document: a jump moves
  // the view, and everything that would leave this document asks first. A web
  // address is never opened silently: the reader sees it in full and chooses
  // to open it in the browser or only copy it.
  const handleFollowLink = useCallback(
    async (link: { path: string; workingPath: string; target: LinkTarget }) => {
      const title = tChrome('app.link.title');
      const jump = async (page: number) => {
        if (!(getCanvasServices()?.jumpToFilePage(link.path, page) ?? false)) {
          await showNotice(title, tChrome('app.link.pageUnresolved'));
        }
      };
      const plan = planLinkFollow(link.target, link.path);
      switch (plan.kind) {
        case 'page':
          await jump(plan.page);
          return;
        case 'pageUnresolved':
          await showNotice(title, tChrome('app.link.pageUnresolved'));
          return;
        case 'named': {
          // Resolved at the click, not at open: a document with thousands of
          // names pays nothing until a reader follows one.
          let page: number | null;
          try {
            const listed = (await call('list_named_destinations', { file: link.workingPath })) as unknown as {
              destinations?: { name: string; page: number | null }[];
            };
            page = namedDestinationPage(listed.destinations, plan.name);
          } catch (err) {
            await showNotice(title, errorText(err));
            return;
          }
          if (page === null) {
            await showNotice(title, tChrome('app.link.namedUnresolved', { name: visiblePath(plan.name) }));
            return;
          }
          await jump(page);
          return;
        }
        case 'web': {
          // One dialog, the full address, and nothing by default: Open hands
          // the address to the Rust command (which re-checks it before the
          // system browser sees it); Copy never launches anything.
          const choice = await showChoice(
            tChrome('app.link.externalTitle'),
            tChrome('app.link.web', { url: plan.url }),
            tChrome('app.link.openInBrowser'),
            tChrome('app.link.copyAddress'),
          );
          if (choice === 'alternate') await copyToClipboard(plan.url);
          if (choice === 'affirm') {
            try {
              await app.openWebLink(plan.url);
            } catch (err) {
              await showNotice(title, tChrome('app.link.openFailed', { url: plan.url, message: errorText(err) }));
            }
          }
          return;
        }
        case 'webRefused':
          await showNotice(
            title,
            plan.reason === 'scheme'
              ? tChrome('app.link.webScheme', { url: plan.url, scheme: plan.scheme ?? '' })
              : plan.reason === 'mailField'
                ? tChrome('app.link.webMailField', { url: plan.url, field: plan.field })
                : tChrome('app.link.webMalformed', { url: plan.url }),
          );
          return;
        case 'pdf': {
          const proceed = await showProceedConfirm(title, tChrome('app.link.openPdf', { file: visiblePath(plan.path) }));
          if (!proceed) return;
          await openByPaths([plan.path], { focus: true });
          if (plan.page === null) return;
          const [opened] = await app.canonicalizePaths([plan.path]).catch(() => [plan.path]);
          // The open lands over the next renders; the jump is idempotent and
          // no-ops until the page resolves (`openPathAtPage`'s bounded shape).
          for (let i = 0; i < 15; i++) {
            if (getCanvasServices()?.jumpToFilePage(opened, plan.page)) return;
            await new Promise((r) => setTimeout(r, 120));
          }
          return;
        }
        case 'fileNotRun':
          await showNotice(title, tChrome('app.link.fileNotRun', { file: plan.path }));
          return;
        case 'fileRemote':
          await showNotice(title, tChrome('app.link.fileRemote', { file: plan.path }));
          return;
        case 'launch':
          await showNotice(title, tChrome('app.link.launch', { file: plan.path }));
          return;
        case 'unsupported':
          await showNotice(title, tChrome('app.link.unsupported', { action: plan.action }));
          return;
        default:
          await showNotice(title, tChrome('app.link.none'));
      }
    },
    [call, copyToClipboard, openByPaths, showChoice, showNotice, showProceedConfirm],
  );

  // Link authoring writes /Link annotations, so every link method is
  // annotate-class in the roster: the incremental tier preserves it, and only
  // a certification that forbids commenting has anything to say about it.
  // EVERY link mutation routes through this one function — the canvas
  // gesture, the panel's Create, a retarget, a restyle, a delete — so the
  // four share one shape and one return contract.
  const runLinkEdit = useCallback(
    async (path: string, method: OpMethod, params: Record<string, unknown>): Promise<boolean> => {
      const f = state.files.get(path);
      if (!f) throw new Error(tChrome('refusal.file.noLongerOpen'));
      return (await performOperation(path, method, params)) !== EDIT_DECLINED;
    },
    [state.files, performOperation],
  );

  const handleAddLinks = useCallback(
    async (path: string, links: LinkSpec[]) => {
      await runLinkEdit(path, 'add_links', { links });
    },
    [runLinkEdit],
  );

  const handleFillFormValues = useCallback(
    async (path: string, values: Record<string, FormFieldValue>, options?: import('./lib/form-fill-transaction').FormFillOptions) => {
      requireCapabilities(path, ['fill']);
      const filled = await trackInteractive(() => fillFormValues(path, values, readState, dispatch, {
        confirm: (source, policyPath, targets, typed, flatten) => confirmEditOfSignedDoc(source, policyPath, flatten ? 'structural' : 'form-fill', targets, typed),
        commit: (paths, before) => commitRef.current(paths, before), read: file.readBuffer, write: file.writeBuffer,
        remove: file.remove, index: readPublishedBytes, fontDirectory: app.getEditFontPath,
        callStaged: callRaw, transaction: pageCommit,
        track: async run => { await trackOperation('fill_form_fields', { file: readState().files.get(path)?.workingPath }, run); },
      }, options));
      return filled.completed ? filled : EDIT_DECLINED;
    },
    [readState, dispatch, callRaw, confirmEditOfSignedDoc, trackOperation, requireCapabilities],
  );

  // Single placements and accepted detection batches share one staged edit.
  // Font binding/choice appearances finish before bytes and history publish.
  const handleAddFormFields = useCallback(
    async (path: string, specs: readonly NewFieldSpec[]) => {
      requireCapabilities(path, ['formAuthoring']);
      const created = await createFormFields(path, specs, readState, dispatch, {
        confirm: (source, working) => confirmEditOfSignedDoc(source, working, 'structural'),
        commit: (paths, before) => commitRef.current(paths, before), read: file.readBuffer, write: file.writeBuffer,
        remove: file.remove, index: readPublishedBytes, fontDirectory: app.getEditFontPath,
        // Private staging, within the already gated/locked transaction. A
        // normal call would recursively enter the workspace publication lane.
        callStaged: callRaw, transaction: pageCommit,
      });
      if (!created) return EDIT_DECLINED;
    },
    [readState, dispatch, callRaw, confirmEditOfSignedDoc, requireCapabilities],
  );

  const handleAddFormField = useCallback(
    async (path: string, spec: NewFieldSpec) => handleAddFormFields(path, [spec]),
    [handleAddFormFields],
  );

  // Removing hidden information is a full rewrite by construction: collapsing
  // prior revisions is what drops content an earlier revision still holds, and
  // an incremental append would add a revision rather than remove one. On a
  // signed document that breaks the signatures, so the count the report
  // measured is named BEFORE the choice rather than after it. A certified
  // document states what may change in it, and this changes more than any
  // level permits, so it says so distinctly — and still proceeds, because a
  // tool that refuses to clean a file before it is sent out has failed at the
  // job it exists for.
  const handleSanitizeDocument = useCallback(
    (path: string, request: SanitizeRequest): Promise<boolean> => writeGesture(path, async (): Promise<boolean> => {
      const intent = gestureIntent(path);
      const signed = request.signatures.count + request.signatures.document_timestamps;
      if (signed > 0) {
        const certified = request.signatures.certification !== null;
        const proceed = await showProceedConfirm(
          tChrome(certified ? 'app.sanitize.certifiedTitle' : 'app.sanitize.title'),
          tChromeCount(certified ? 'app.sanitize.certified' : 'app.sanitize.signed', signed),
        );
        if (!proceed) return false;
      }
      await performOperation(path, 'sanitize_pdf', {
        categories: request.categories,
        form_fields_mode: request.formFieldsMode,
        hidden_text_ocr: request.includeOcrLayer,
      }, { intent });
      return true;
    }),
    [gestureIntent, performOperation, showProceedConfirm, writeGesture],
  );

  // The preparer's half of field locking: the seed an UNSIGNED signature field
  // carries, which whoever signs it later is bound by. Writing it rewrites the
  // file, so it is decided as a structural edit like every other one — and
  // `allow_signed` says the decision was already taken here rather than making
  // the engine take it a second time with no way to consent.
  const handleSetFieldLock = useCallback(
    async (path: string, field: string, lock: FieldLock | null): Promise<boolean> => {
      const f = state.files.get(path);
      if (!f) throw new Error(tChrome('refusal.file.noLongerOpen'));
      const r = await performOperation(path, 'set_field_lock', {
        field,
        allow_signed: true,
        ...(lock === null
          ? {}
          : { lock: lock.action, lock_fields: lockNeedsFields(lock.action) ? lock.fields : [] }),
      });
      return r !== EDIT_DECLINED;
    },
    [state.files, performOperation],
  );

  const handleSetFieldActions = useCallback(
    async (
      path: string,
      field: string,
      actions: FieldActions | null,
      data?: AuthoredAction[],
      members?: readonly (keyof FieldActions)[],
    ): Promise<boolean> => {
      const f = state.files.get(path);
      if (!f) throw new Error(tChrome('refusal.file.noLongerOpen'));
      // `members` narrows the value half to the members the caller changed.
      // Without it the whole value half is addressed.
      const has = (member: keyof FieldActions) => !members || members.includes(member);
      // The door is total over what it is ASKED about and inert about the
      // rest. `clear` names the members this call addresses, because the wire
      // cannot distinguish an omitted member from "leave it": passing
      // `actions` takes over the value half, passing `data` takes over every
      // data trigger, and a null/absent half leaves the document's own alone.
      // A button edit must not silently destroy a script it never mentioned.
      const r = await performOperation(path, 'set_field_actions', {
        field,
        allow_signed: true,
        clear: [
          ...(actions && has('format') ? ['format'] : []),
          ...(actions && has('validate') ? ['validate'] : []),
          ...(actions && has('calculate') ? ['calculate'] : []),
          ...(actions && has('defaultValue') ? ['default_value'] : []),
          ...(data ? ['actions'] : []),
        ],
        ...(actions?.format && has('format') ? { format: toEngineFormat(actions.format) } : {}),
        ...(actions?.validate && has('validate') ? { validate: actions.validate } : {}),
        ...(actions?.calculate && has('calculate') ? { calculate: actions.calculate } : {}),
        ...(actions?.defaultValue !== undefined && has('defaultValue')
          ? { default_value: actions.defaultValue }
          : {}),
        ...(data ? { actions: data.map(toEngineAction) } : {}),
      });
      return r !== EDIT_DECLINED;
    },
    [state.files, performOperation],
  );

  const handleApplyOcrLayer = useCallback(
    async (
      path: string,
      pages: { page: number; words: { text: string; rect: [number, number, number, number] }[] }[],
    ) => {
      await performOperation(path, 'apply_ocr_layer', { pages });
    },
    [performOperation],
  );

  const handleEditText = useCallback(
    (path: string, page: number, index: number, newText: string, opts?: { convert?: boolean }): Promise<string | void> => writeGesture(path, async (): Promise<string | void> => {
      const intent = gestureIntent(path);
      if (opts?.convert) {
        // Render the replacement in the bundled fallback
        // font FAMILY — getEditFontPath returns the fonts DIRECTORY and
        // the engine picks the face (serif/sans/mono) matching the run's
        // own font. The path the editor offers when the run's own font
        // can't express the typed characters.
        const fontPath = await app.getEditFontPath();
        const converted = await performOperation(path, 'convert_text_run', {
          page,
          index,
          new_text: newText,
          font_path: fontPath,
        }, { intent });
        if (converted === EDIT_DECLINED) return EDIT_DECLINED;
        return;
      }
      const r = await performOperation(path, 'replace_text_run', { page, index, new_text: newText }, { intent });
      if (r === EDIT_DECLINED) return EDIT_DECLINED;
    }),
    [gestureIntent, performOperation, writeGesture],
  );

  // Run-scoped size/color restyle — same signed-doc gate, text unchanged.
  const handleRestyleText = useCallback(
    async (
      path: string,
      page: number,
      index: number,
      style: { size?: number; color?: [number, number, number] },
    ): Promise<string | void> => {
      const f = state.files.get(path);
      if (!f) throw new Error(tChrome('refusal.file.noLongerOpen'));
      const r = await performOperation(path, 'restyle_text_run', {
        page,
        index,
        ...(style.size != null ? { size: style.size } : {}),
        ...(style.color ? { color: style.color } : {}),
      });
      if (r === EDIT_DECLINED) return EDIT_DECLINED;
    },
    [state.files, performOperation],
  );

  const handleEditParagraph = useCallback(
    (path: string, page: number, para: { index: number; runs: number[]; text: string }, newText: string, spans: { start: number; end: number; run: number }[], opts?: ParagraphEditOpts): Promise<string | void> => writeGesture(path, async (): Promise<string | void> => {
      const intent = gestureIntent(path);
      // The fingerprint (member runs + logical text) makes the engine
      // re-derive its grouping and REFUSE if the page changed underneath —
      // a heuristic must never silently retarget.
      const params: Record<string, unknown> = {
        page,
        paragraph_index: para.index,
        new_text: newText,
        spans,
        expected_runs: para.runs,
        expected_text: para.text,
      };
      // restyle: uniform size (points) / fill colour ([r,g,b] 0-1).
      if (opts?.size !== undefined) params.size = opts.size;
      if (opts?.color !== undefined) params.color = opts.color;
      // substitution: the whole paragraph re-renders in the chosen
      // bundled face (family and/or absolute bold/italic pair).
      if (opts?.family !== undefined) params.family = opts.family;
      if (opts?.bold !== undefined) params.bold = opts.bold;
      if (opts?.italic !== undefined) params.italic = opts.italic;
      // split: a code-point offset — the engine lays out two blocks.
      if (opts?.split_at !== undefined) params.split_at = opts.split_at;
      // A user-chosen split gap (leading multiples) and/or an explicit
      // box resize (points; box_left rides when the LEFT grip dragged).
      if (opts?.split_gap !== undefined) params.split_gap = opts.split_gap;
      if (opts?.box_width !== undefined) params.box_width = opts.box_width;
      if (opts?.box_left !== undefined) params.box_left = opts.box_left;
      if (opts?.convert) params.convert = true;
      // Whole-paragraph OpenType features (small caps / alternates). The
      // engine applies them in place when the paragraph's own font carries the
      // feature, else switches to Libertinus Serif. Per-span features ride
      // span_styles below.
      if (opts?.features !== undefined) params.features = opts.features;
      if (opts?.alt_index !== undefined) params.alt_index = opts.alt_index;
      // Per-span overrides ride ONE span_styles list (colour,
      // face, and size fold independently in the engine). Forward it verbatim
      // — dropping it silently reverts a per-span edit to a plain re-typeset.
      if (opts?.span_styles !== undefined) params.span_styles = opts.span_styles;
      // The bundled fallback faces: convert renders only the
      // characters the mapped fonts cannot express; a substitution re-renders
      // every character. Either way the engine resolves the face from the
      // fonts DIRECTORY.
      // Sent UNCONDITIONALLY now — kerning reads the document's own
      // font, and a non-embedded standard-14 reaches its kern data through
      // the metric twin in that directory. Gating this on substitution would
      // kern some documents and silently not others.
      params.font_path = await app.getEditFontPath();
      const r = await performOperation(path, 'replace_paragraph_text', params, { intent });
      if (r === EDIT_DECLINED) return EDIT_DECLINED;
    }),
    [gestureIntent, performOperation, writeGesture],
  );

  // merge: one engine op, one undo step; both fingerprints ride so the
  // engine refuses a stale view. Structural-class like every content edit.
  const handleMergeParagraph = useCallback(
    (path: string, page: number, prev: { index: number; runs: number[]; text: string }, cur: { index: number; runs: number[]; text: string }, opts?: {
        withNext?: boolean;
        overrideText?: string;
        overrideSpans?: { start: number; end: number; run: number }[];
        restyle?: import('./lib/edit-paragraphs').MergeRestyle;
      }): Promise<string | void> => writeGesture(path, async (): Promise<string | void> => {
      const intent = gestureIntent(path);
      const r = await performOperation(path, 'merge_paragraph_with_previous', {
        page,
        // The engine addresses the SELECTED paragraph: for the shipped
        // previous-merge that is cur (it merges upward); for with_next it
        // is prev (the next merges into it).
        paragraph_index: opts?.withNext ? prev.index : cur.index,
        expected_prev_runs: prev.runs,
        expected_prev_text: prev.text,
        expected_runs: cur.runs,
        expected_text: cur.text,
        ...(opts?.withNext ? { with_next: true } : {}),
        // Whole-paragraph restyle riding the merge (same
        // semantics as replace, same engine pipeline).
        ...(opts?.restyle?.size !== undefined ? { size: opts.restyle.size } : {}),
        ...(opts?.restyle?.color !== undefined ? { color: opts.restyle.color } : {}),
        ...(opts?.restyle?.family !== undefined ? { family: opts.restyle.family } : {}),
        ...(opts?.restyle?.bold !== undefined ? { bold: opts.restyle.bold } : {}),
        ...(opts?.restyle?.italic !== undefined ? { italic: opts.restyle.italic } : {}),
        ...(opts?.overrideText !== undefined
          ? {
              selected_text_override: opts.overrideText,
              selected_spans_override: opts.overrideSpans,
            }
          : {}),
        // A merge re-lays-out text too, so it needs the same kern
        // source an edit gets.
        font_path: await app.getEditFontPath(),
      }, { intent });
      if (r === EDIT_DECLINED) return EDIT_DECLINED;
    }),
    [gestureIntent, performOperation, writeGesture],
  );

  // Add Text: author a NEW text object at `rect` (PDF user-space points,
  // bottom-up — buildSignatureAppearance's output). Engine `add_text_box`
  // subset-embeds a bundled face, so the result is searchable and
  // re-editable by the run and paragraph editors with no special case. Undoable via performOperation;
  // refuses on a signed doc like every other content edit.
  const handleAddText = useCallback(
    (path: string, page: number, rect: [number, number, number, number], text: string, opts?: {
        size?: number;
        color?: [number, number, number];
        family?: 'serif' | 'sans' | 'mono';
        rotate?: number;
        bold?: boolean;
        italic?: boolean;
        /** Pair kerning. Defaults ON engine-side, so only an explicit
         * opt-OUT is ever sent. */
        kern?: boolean;
        /** OpenType features — ['small_caps'] and/or ['salt']. Authoring
         * always renders in a bundled face, so a feature switches to Libertinus
         * Serif (Liberation has none); alt_index picks the salt alternate. */
        features?: string[];
        /** Per-span styling over the text's character positions. `tcy`
         * marks a tate-chu-yoko block: upright inside a column, one em. */
        spans?: {
          start: number;
          end: number;
          size?: number;
          color?: [number, number, number];
          bold?: boolean;
          italic?: boolean;
          tcy?: boolean;
        }[];
        alt_index?: number;
        /** Writing mode — `vertical` derives its column direction from the
         * text; horizontal is the engine default and never travels. */
        writingMode?: 'horizontal' | 'vertical' | 'vertical-rl' | 'vertical-lr';
      }): Promise<string | void> => writeGesture(path, async (): Promise<string | void> => {
      const intent = gestureIntent(path);
      const params: Record<string, unknown> = {
        page,
        rect,
        text,
        font_path: await app.getEditFontPath(),
      };
      if (opts?.size !== undefined) params.size = opts.size;
      if (opts?.color !== undefined) params.color = opts.color;
      if (opts?.family !== undefined) params.family = opts.family;
      if (opts?.rotate !== undefined) params.rotate = opts.rotate;
      if (opts?.bold !== undefined) params.bold = opts.bold;
      if (opts?.italic !== undefined) params.italic = opts.italic;
      if (opts?.kern === false) params.kern = false;
      if (opts?.features !== undefined && opts.features.length > 0) params.features = opts.features;
      if (opts?.alt_index !== undefined) params.alt_index = opts.alt_index;
      if (opts?.spans !== undefined && opts.spans.length > 0) params.spans = opts.spans;
      if (opts?.writingMode !== undefined && opts.writingMode !== 'horizontal') {
        params.writing_mode = opts.writingMode;
      }
      const r = await performOperation(path, 'add_text_box', params, { intent });
      if (r === EDIT_DECLINED) return EDIT_DECLINED;
    }),
    [gestureIntent, performOperation, writeGesture],
  );

  // Delete, transform (move/resize/rotate), or restyle (recolour /
  // line-width) one vector path object. Same undoable snapshot/commit-gate flow
  // as an image edit (structural-class), just a different engine op.
  const handleEditVector = useCallback(
    (kind: 'delete' | 'transform' | 'restyle', path: string, page: number, index: number, opts?: {
        matrix?: number[];
        fill?: [number, number, number];
        stroke?: [number, number, number];
        lineWidth?: number;
      }): Promise<string | void> => writeGesture(path, async (): Promise<string | void> => {
      const f = state.files.get(path);
      if (!f) throw new Error(tChrome('refusal.file.noLongerOpen'));
      if (kind === 'transform') {
        if (!opts?.matrix) throw new Error('transform requires a target matrix');
        const r = await performOperation(path, 'transform_page_vector', { page, index, matrix: opts.matrix });
        if (r === EDIT_DECLINED) return EDIT_DECLINED;
        return;
      }
      if (kind === 'restyle') {
        const params: Record<string, unknown> = { page, index };
        if (opts?.fill) params.fill = opts.fill;
        if (opts?.stroke) params.stroke = opts.stroke;
        if (opts?.lineWidth !== undefined) params.line_width = opts.lineWidth;
        const r = await performOperation(path, 'restyle_page_vector', params);
        if (r === EDIT_DECLINED) return EDIT_DECLINED;
        return;
      }
      const r = await performOperation(path, 'delete_page_vector', { page, index });
      if (r === EDIT_DECLINED) return EDIT_DECLINED;
    }),
    [state.files, performOperation, writeGesture],
  );

  // --- Edit ▸ Images ----------------------------------------------------
  // One handler, three actions. Mutations route through performOperation
  // (gate → snapshot → engine → reload → undoable); extract is a gated read
  // that writes a NEW image file where the user chose. `opts` lets the e2e
  // harness inject what the native dialogs would collect.
  const performImageEdit = useCallback((path: string, edit: ImageEdit) => trackInteractive(() =>
    editWorkspaceImage(path, edit, readState, dispatch, {
      confirm: (source, working) => confirmEditOfSignedDoc(source, working, 'structural'),
      commit: (paths, before) => commitRef.current(paths, before), read: file.readBuffer, write: file.writeBuffer,
      remove: file.remove, index: readPublishedBytes, transaction: pageCommit, callStaged: callRaw,
      pick: dialog.pickImageFile, readSource: batch.readFileBuffer, decode: decodeToRawSource,
      track: async (method, working, run) => { await trackOperation(method, { file: working }, run); },
    })), [readState, dispatch, confirmEditOfSignedDoc, callRaw, trackOperation]);

  const handleEditImage = useCallback(
    (kind: 'delete' | 'replace' | 'extract' | 'transform' | 'crop' | 'opacity', path: string, page: number, index: number, opts?: {
        source?: ReplacementSource;
        outputPrefix?: string;
        matrix?: number[];
        rect?: [number, number, number, number];
        opacity?: number;
        blend?: string;
        mask?: EditImageMaskParam;
      }) => writeGesture(path, async () => {
      const f = state.files.get(path);
      if (!f) throw new Error(tChrome('refusal.file.noLongerOpen'));

      if (kind === 'delete') {
        const r = await performOperation(path, 'delete_page_image', { page, index });
        if (r === EDIT_DECLINED) return EDIT_DECLINED;
        return;
      }

      if (kind === 'transform') {
        // Rewrite the placement's CTM to the gesture's target matrix.
        // User-space M' is invariant to /Rotate, so no rotation re-projection
        // is needed here (unlike signature placement).
        if (!opts?.matrix) throw new Error('transform requires a target matrix');
        const r = await performOperation(path, 'transform_page_image', { page, index, matrix: opts.matrix });
        if (r === EDIT_DECLINED) return EDIT_DECLINED;
        return;
      }

      if (kind === 'crop') {
        // rect is the crop in the image's UNIT space — depth- and
        // rotation-invariant by construction (the engine emits it as a clip
        // at the draw), so like transform it needs no re-projection.
        if (!opts?.rect) throw new Error('crop requires a rect');
        const r = await performOperation(path, 'crop_page_image', { page, index, rect: opts.rect });
        if (r === EDIT_DECLINED) return EDIT_DECLINED;
        return;
      }

      if (kind === 'opacity') {
        // Uniform placement opacity via a page-local ExtGState.
        // The same frame carries the blend mode and/or a gradient soft
        // mask — any combination; the engine merges into ONE frame.
        if (
          opts?.opacity === undefined &&
          opts?.blend === undefined &&
          opts?.mask === undefined
        ) {
          throw new Error('opacity requires a value, a blend mode, or a mask');
        }
        const r = await performOperation(path, 'set_image_opacity', {
          page,
          index,
          ...(opts.opacity !== undefined ? { opacity: opts.opacity } : {}),
          ...(opts.blend !== undefined ? { blend: opts.blend } : {}),
          ...(opts.mask !== undefined ? { mask: opts.mask } : {}),
        });
        if (r === EDIT_DECLINED) return EDIT_DECLINED;
        return;
      }

      if (kind === 'replace') {
        if (!await performImageEdit(path, { kind: 'replace', page, index, source: opts?.source })) return EDIT_DECLINED;
        return;
      }

      if (kind === 'extract') {
        // The listing indexes must describe COMMITTED bytes (extract is not
        // a trackable op, so gate explicitly — the PrintDialog rule). The
        // page/index address the gesture's revision: only its own authored
        // commit may replace it, and nothing may replace it during the picker.
        const intent = gestureIntent(path);
        const gatedWorking = readState().files.get(path)?.workingPath;
        await runCommitGate(gatedWorking ? [gatedWorking] : undefined);
        const committed = readState().files.get(path);
        if (!committed || readState().pageDirtyPaths.includes(path)) throw new Error(tChrome('app.history.changed'));
        assertOperationGateResult(committed, intent);
        let prefix = opts?.outputPrefix ?? null;
        if (!prefix) {
          const dest = await dialog.saveImageFile('image');
          if (!dest) return;
          prefix = dest.replace(/\.(png|jpe?g|tiff?|bmp)$/i, '');
        }
        if (readState().files.get(path) !== committed || readState().pageDirtyPaths.includes(path)) {
          throw new Error(tChrome('app.history.changed'));
        }
        const r = await call('extract_page_image', {
          file: committed.workingPath,
          page,
          index,
          output_prefix: prefix,
        });
        // The engine appends the encoding's REAL extension — surface the
        // actual filename so "photo.png" quietly becoming photo.jpg is
        // seen, not suffered (regression).
        const out = (r as unknown as { output?: string }).output;
        return out ? `Saved ${out.split(/[\\/]/).pop()}` : undefined;
      }
    }),
    [state.files, call, performOperation, performImageEdit, gestureIntent, readState, writeGesture],
  );

  // Multi-select: group transform/delete over N placements on one page —
  // ONE engine call, one snapshot, one undo entry (the whole point of the
  // engine's multi ops; N single calls would churn N undo entries and N page
  // rebuilds for one gesture).
  const handleEditImagesGroup = useCallback(
    (kind: 'transform' | 'delete', path: string, page: number, opts: { targets?: { index: number; matrix: number[] }[]; indexes?: number[] }): Promise<string | void> => writeGesture(path, async (): Promise<string | void> => {
      const f = state.files.get(path);
      if (!f) throw new Error(tChrome('refusal.file.noLongerOpen'));
      if (kind === 'transform') {
        if (!opts.targets?.length) throw new Error('group transform requires targets');
        const r = await performOperation(path, 'transform_page_images', { page, targets: opts.targets });
        if (r === EDIT_DECLINED) return EDIT_DECLINED;
        return;
      }
      if (!opts.indexes?.length) throw new Error('group delete requires indexes');
      const r = await performOperation(path, 'delete_page_images', { page, indexes: opts.indexes });
      if (r === EDIT_DECLINED) return EDIT_DECLINED;
    }),
    [state.files, performOperation, writeGesture],
  );

  // Raster/vector placement and replacement share one private-stage gesture.
  const handleAddImage = useCallback(
    async (path: string, page: number, rect: [number, number, number, number] | null,
      injected?: AddImageSource, at?: [number, number]): Promise<string | void> => {
      if (!await performImageEdit(path, { kind: 'add', page, rect, source: injected, at })) return EDIT_DECLINED;
    },
    [performImageEdit],
  );


  const handleHistory = useCallback(async (direction: 'undo' | 'redo') => {
    try {
      await restoreHistory(direction, readState, dispatch, {
        read: file.readBuffer, write: file.writeBuffer, remove: file.remove,
        index: readPublishedBytes, transaction: pageCommit,
      });
      historyRetry.current = null;
      setCommitError(null);
    } catch (err) {
      historyRetry.current = direction;
      setCommitError(tChrome('app.history.failed', {
        message: errorText(err),
      }));
    }
  }, [readState, dispatch]);
  const handleUndo = useCallback(() => handleHistory('undo'), [handleHistory]);
  const handleRedo = useCallback(() => handleHistory('redo'), [handleHistory]);

  // Run the commit ahead of a dependent step; on failure surface the error
  // and tell the caller to abort (the edits are still pending and retryable).
  // `paths`: the working paths the dependent step reads or writes; the gate
  // then waits only for their publications.
  const commitOrAbort = useCallback(async (paths: readonly string[]): Promise<boolean> => {
    historyRetry.current = null;
    try {
      await commitIfNeeded(paths);
      return true;
    } catch (err) {
      setCommitError(
        tChrome('app.commit.failedAbort', {
          message: errorText(err),
        }),
      );
      return false;
    }
  }, [commitIfNeeded]);

  const confirmCurrentDirtyFiles = useCallback(async (
    paths: () => readonly string[],
    message: (names: string) => string,
    previouslyConfirmed: readonly DirtyPromptSnapshot[] = [],
  ): Promise<boolean> => {
    const snapshots = () => dirtyPromptSnapshots(readState(), paths());
    return confirmDirtySnapshots(
      snapshots,
      (pending) => {
        const names = pending.map(({ path }) => readState().files.get(path)?.name ?? path).join(', ');
        return withPromptTurn(
          { begin: app.promptTurnBegin, end: app.promptTurnEnd },
          () => showConfirm(message(names)),
        );
      },
      async (pending) => {
        const working = pending.flatMap(({ path }) => readState().files.get(path)?.workingPath ?? []);
        if (!(await commitOrAbort(working))) return false;
        for (const { path } of pending) {
          const before = snapshots().find((snapshot) => snapshot.path === path);
          if (!before) continue;
          const file = readState().files.get(path);
          if (!file || !(await saveOrReport(file.workingPath, path))) return false;
          const after = snapshots().find((snapshot) => snapshot.path === path);
          // Do not mark edits made while the write was in flight as saved. They
          // will be named in the next prompt iteration.
          if (after && sameDirtyPromptSnapshot(before, after)) {
            dispatch({ type: 'MARK_SAVED', path });
          }
        }
        return true;
      },
      previouslyConfirmed,
    );
  }, [readState, showConfirm, commitOrAbort, saveOrReport, dispatch]);

  const handleSave = useCallback(async () => {
    if (!activeFile) return;
    // A document downloaded from a web address has no file of the user's
    // underneath it — its `path` is a temporary copy — so Save asks where to
    // keep it. The routing is asked of the selector rather than decided here,
    // for the reason the ghost guard exists: a silent write to the wrong path
    // is not a cosmetic failure.
    if (saveRouteFor(activeFile) === 'saveAs') {
      await handleSaveAsRef.current();
      return;
    }
    if (!(await commitOrAbort([activeFile.workingPath]))) return;
    // An edit that lands while the file is being written is not in what was
    // written, so it stays unsaved.
    const saved = await saveKeepingLaterEdits(
      readState,
      activeFile.path,
      async () => await saveOrReport(activeFile.workingPath, activeFile.path),
    );
    if (saved.markSaved) dispatch({ type: 'MARK_SAVED', path: activeFile.path });
  }, [activeFile, readState, dispatch, commitOrAbort, saveOrReport]);

  // Saves every listed file that holds unsaved changes. A document whose Save
  // routes to Save As (downloaded from an address) gets its own Save As
  // dialog, active or not.
  const handleSaveFiles = useCallback(async (paths: readonly string[]) => {
    const pending = unsavedAmong(readState(), paths);
    if (pending.length === 0) return;
    if (!(await commitOrAbort(pending.flatMap((path) => readState().files.get(path)?.workingPath ?? [])))) return;
    await saveListedFiles(readState, pending, {
      route: (path) => {
        const f = readState().files.get(path);
        return f ? saveRouteFor(f) : null;
      },
      write: async (path) => {
        const f = readState().files.get(path);
        return !!f && await saveOrReport(f.workingPath, path);
      },
      saveAs: (path) => saveFileAsRef.current(path),
      markSaved: (path) => dispatch({ type: 'MARK_SAVED', path }),
    });
  }, [readState, commitOrAbort, saveOrReport, dispatch]);

  // Save As for the open file at `path`; false when cancelled or refused.
  const saveFileAs = useCallback(async (path: string): Promise<boolean> => {
    const file = readState().files.get(path);
    if (!file) return false;
    const dest = await dialog.saveFile({ defaultPath: file.name, ownPath: file.path });
    if (!dest) return false;
    // The destination is a bare byte copy over whatever is there. Writing over
    // a file another window has open replaces the bytes under a live document
    // that has no idea, so the destination is claimed like any other path and
    // released again — Save As does not take ownership of what it wrote.
    // Held until the copy is written: no release by another flow of this
    // window drops the claim the copy is written under.
    claimHolds.current.hold([dest]);
    let granted: string[] = [];
    try {
      const claim = await claimPaths([dest], 'write');
      if (claim.refused.length > 0) {
        await reportClaimRefusal(claim.refused, 'window');
        return false;
      }
      granted = claim.granted;
      if (!(await commitOrAbort([file.workingPath]))) return false;
      // The tab stays on the original, which this did not write, so it stays
      // unsaved with its undo history unless the copy was its save.
      const saved = await saveAsKeepingLaterEdits(
        readState,
        file.path,
        dest,
        saveRouteFor(file) === 'saveAs',
        async () => await saveOrReport(file.workingPath, dest),
      );
      if (!saved.written) return false;
      if (saved.markSaved) dispatch({ type: 'MARK_SAVED', path: file.path });
      return true;
    } finally {
      claimHolds.current.drop([dest]);
      // A document of this window open at `dest` keeps the claim.
      if (granted.length > 0) void releasePaths(granted, pathInUse);
    }
  }, [readState, dispatch, commitOrAbort, reportClaimRefusal, pathInUse, saveOrReport]);
  const saveFileAsRef = useRef(saveFileAs);
  saveFileAsRef.current = saveFileAs;

  const handleSaveAs = useCallback(async () => {
    if (activeFile) await saveFileAs(activeFile.path);
  }, [activeFile, saveFileAs]);

  // Save routes INTO Save As for a downloaded document, and Save As is
  // declared after it. One implementation either way — a second copy of the
  // destination claim and its release is exactly the divergence this avoids.
  const handleSaveAsRef = useRef(handleSaveAs);
  handleSaveAsRef.current = handleSaveAs;

  // File ▸ Send To ▸ Email is a local OS integration. Flush pending page edits
  // and stage a copy of the current working state under the
  // document's real name, and hand it to the default desktop mail client via
  // MAPI. The compose window is the mail client's own — nothing here sends
  // anything by itself; failures (chiefly: no mail client registered) come
  // back fast and named, and are shown rather than swallowed.
  const handleSendToEmail = useCallback(async () => {
    if (!activeFile) return;
    if (!(await commitOrAbort([activeFile.workingPath]))) return;
    try {
      const staged = await app.stageSendCopy(activeFile.workingPath, activeFile.name);
      await app.sendByEmail(staged);
    } catch (e: unknown) {
      // The engine/OS failure text itself stays verbatim; only the notice's
      // TITLE is ours to translate.
      await showNotice(
        tChrome('app.sendEmail.title'),
        e instanceof Error ? e.message : String(e),
      );
    }
  }, [activeFile, commitOrAbort, showNotice]);

  // Export the active document to an editable Office / web format via the
  // bundled LibreOffice. The engine `call` is commit-gated, so pending page
  // edits flush first and the export reflects what the user sees; the output is
  // a NEW external file (never the workspace copy), so there's no reload/undo
  // entry — like Save As, it produces a file and leaves the document as-is.
  const handleExportDocument = useCallback(
    async (format: string) => {
      if (!activeFile) return;
      const soffice_path = await app.getSofficePath();
      const base = activeFile.name.replace(/\.pdf$/i, '');
      const dest = await saveFile(`${base}.${format === 'xhtml' ? 'xhtml' : format}`);
      if (!dest) return;
      // The queue surfaces success and any LibreOffice failure (missing runtime,
      // a corrupt PDF it can't import) — same channel as every whole-file op.
      await call('export_document', { file: activeFile.workingPath, output: dest, fmt: format, soffice_path });
    },
    [activeFile, saveFile, call],
  );

  // Every close of documents: Close, Close All, the window's close and Exit.
  // The documents leave from the first line, so a gesture that starts during
  // the close refuses; the close waits for the writes recorded before it, asks
  // about unsaved changes in the bytes those writes produced, and only then
  // runs `close`, synchronously after the last check. A refused gesture keeps
  // the documents and says so.
  const closeAfterWrites = useCallback(
    <T,>(
      paths: readonly string[],
      title: string,
      confirm: () => Promise<boolean>,
      close: () => T | Promise<T>,
    ): Promise<{ readiness: CloseReadiness; closed?: T }> => {
      const working = paths.flatMap((path) => readState().files.get(path)?.workingPath ?? []);
      return whileDocumentsLeave(working, 'close', async (cancelled) => {
        const readiness = await readyToClose(cancelled, {
          pending: () => documentWritesOf(working),
          wait: () => waitOnDocumentWrites(working),
          confirm,
        });
        if (readiness === 'refused') void showNotice(title, tChrome('app.close.cancelled'));
        return readiness === 'go' ? { readiness, closed: await close() } : { readiness };
      });
    },
    [readState, waitOnDocumentWrites, showNotice],
  );

  // Close file with unsaved changes prompt
  const handleCloseFile = useCallback(async (filePath: string) => {
    await sourcePathOperations.current.run([filePath], async () => {
      await closeAfterWrites(
        [filePath],
        tCommandTitle('file.close', 'Close'),
        () => confirmCurrentDirtyFiles(
          () => [filePath],
          (names) => tChrome('app.close.unsaved', { name: names }),
        ),
        () => {
          if (!readState().files.has(filePath)) return;
          dispatch({ type: 'CLOSE_FILE', path: filePath });
          void releasePaths([filePath], pathInUse);
        },
      );
    });
  }, [readState, dispatch, confirmCurrentDirtyFiles, closeAfterWrites, pathInUse]);

  // Close all open files with unsaved changes prompt
  const handleCloseAll = useCallback(async () => {
    // Keep the invocation's path set: an import already in flight may register
    // a new hidden source while we wait, and that source is retired when its
    // destination closes. Re-reading it as another close target would operate
    // on a path this close-all never locked.
    const paths = Array.from(readState().files.keys());
    await sourcePathOperations.current.run(paths, async () => {
      await closeAfterWrites(
        paths,
        tCommandTitle('file.closeAll', 'Close All'),
        () => confirmCurrentDirtyFiles(
          () => paths,
          (names) => tChrome('app.closeAll.unsaved', { names }),
        ),
        () => {
          for (const path of paths) {
            if (readState().files.has(path)) dispatch({ type: 'CLOSE_FILE', path });
          }
          void releasePaths(paths, pathInUse);
        },
      );
    });
  }, [readState, dispatch, confirmCurrentDirtyFiles, closeAfterWrites, pathInUse]);

  // The documents an Exit closes with this window, for its close step. A write
  // started after the first prompt is waited for there, and the dirty prompt
  // runs again on its result; edits already answered are not asked about again.
  //
  // The baseline advances after each answered recheck: a confirm that returns
  // true has every current snapshot answered, and no event runs between its
  // return and the read below.
  const exitDocuments = useCallback((paths: () => string[]) => {
    let answered = dirtyPromptSnapshots(readState(), paths());
    return {
      working: paths().flatMap((path) => readState().files.get(path)?.workingPath ?? []),
      recheck: async () => {
        const confirmed = await confirmCurrentDirtyFiles(
          paths,
          (names) => tChrome('app.exit.unsaved', { names }),
          answered,
        );
        if (confirmed) answered = dirtyPromptSnapshots(readState(), paths());
        return confirmed;
      },
    };
  }, [readState, confirmCurrentDirtyFiles]);

  // Exit the app (File ▸ Exit / Ctrl+Q) — always quits when clean; the
  // tray-minimize setting governs the window × (below), not an explicit Exit.
  //
  // The first prompt is a close of this window's documents: it waits for the
  // writes recorded for them and asks about the bytes they produced. The
  // documents stop leaving once it is answered, so this window stays usable
  // while other windows answer; its close step leaves again (`exitDocuments`).
  const handleExit = useCallback(async (relaunch?: boolean) => {
    const paths = () => [...readState().files.keys()];
    const { readiness } = await closeAfterWrites(
      paths(),
      tCommandTitle('file.exit', 'Exit'),
      () => confirmCurrentDirtyFiles(
        paths,
        (names) => tChrome('app.exit.unsaved', { names }),
      ),
      () => undefined,
    );
    if (readiness !== 'go') return;
    // The initiating window stays open and interactive while peers complete
    // their own prompts. Carry forward the exact dirty revisions answered
    // here so the final check asks only about later edits.
    const alreadyAnswered = dirtyPromptSnapshots(readState(), paths());
    // The quit SEALS the session record, and the seal takes whatever tab order
    // arrived last. The order publishes serially and nothing waits on it — a
    // reorder made in the seconds before Exit can still be behind an in-flight
    // publish, and the restored session would then arrange this window's tabs
    // the way they were before the user moved them. Flushed here, ahead of the
    // seal, because a post-seal publish is correctly ignored. (Every OTHER
    // window flushes in the quit's own prepare round, which also precedes the
    // capture.)
    //
    // An order that did not land is not flushed: exiting on it would record an
    // arrangement this window has already superseded, so the exit is called off
    // the same way an unanswered peer calls it off.
    flushReadingViewHistory();
    if (!(await flushTabOrder())) {
      await showNotice(tChrome('app.exit.abortedTitle'), tChrome('app.exit.aborted'));
      return;
    }
    // Every other window runs its own close flow and closes itself; whichever
    // window closes last exits the process. A window that cancels keeps both
    // itself and the app, which is what a cancel means.
    //
    // Nothing closes until every other window has acknowledged the request. A
    // window that never answers has not heard it and will not close, and this
    // window closing anyway would leave it standing behind a session record
    // that stopped being written the moment Exit was chosen.
    const result = await finishCoordinatedExit(
      () => app.requestQuit(relaunch === true),
      () => confirmCurrentDirtyFiles(
        paths,
        (names) => tChrome('app.exit.unsaved', { names }),
        alreadyAnswered,
      ),
      (sessionId) => app.quitCancelled(sessionId),
      (sessionId) => closeGated((force) => app.confirmClose(force, sessionId), exitDocuments(paths)),
    );
    if (result === 'cancelled') return;
    // A missing peer receipt, malformed quit result, or failed session
    // capture leaves the window open and is reported through the normal path.
    if (result === 'aborted') {
      await showNotice(tChrome('app.exit.abortedTitle'), tChrome('app.exit.aborted'));
    }
  }, [readState, confirmCurrentDirtyFiles, closeAfterWrites, showNotice, closeGated, exitDocuments]);

  // "Restart now" is an Exit that asks to relaunch. Every early return of the
  // exit sends nothing to Rust, and a quit cancelled later lifts its seal, so
  // no relaunch survives a quit that did not happen.
  const restartForUpdate = useCallback(() => handleExit(true), [handleExit]);

  // Hand a document to another window. A hand-off MOVES: the document leaves
  // this workspace, so two live copies of one file never exist and every
  // "whose" question keeps its structural answer.
  //
  // The message carries a path and nothing else: page and document ids are
  // minted against a per-window generation counter, so the same id string
  // names a different physical page in the other window.
  //
  // Which means the FILE is the only channel the document travels through, and
  // everything it is carrying has to be in it before it leaves. Two writes are
  // involved and they are not the same write. The commit gate flushes the page
  // tier into the WORKING copy — the shipped meaning of leaving a view, and
  // harmless wherever the document ends up. Writing that working copy back over
  // the user's own path is what a MOVE costs, because the receiving window opens
  // the path and mints a working copy from whatever is on disk; without it every
  // unsaved edit is discarded at the moment of the move, with nothing to undo.
  // A document with unsaved work asks first; see the prompt before the reservation.
  //
  // So the order is: flush the page tier, RESERVE the destination, and only
  // then — for a document that is actually leaving — write the file, mark it
  // saved and commit. A release that lands back in this window writes nothing:
  // it is not a hand-off, and marking a document saved discards its undo
  // history.
  //
  // The reservation is what makes that order safe. Classifying the release and
  // then resolving it again are two answers to the same question with the write
  // in between: a pointer released a pixel further on, or a window closed while
  // the file was being written, and the document stays put having already been
  // saved and had its history reset. So the first answer BINDS — the claim and
  // the queued open move under it, and the commit only reports what already
  // happened or hears that the destination is gone.
  //
  // Ownership is handed over in one step, and the receiving window is built
  // only once it has. Releasing the claim and re-taking it around the build
  // leaves the path owned by nobody for as long as the window takes to appear:
  // a third window claiming it in that gap would leave this document with
  // nowhere to arrive, having already left the only window that could open it.
  //
  // One implementation for both gestures — the menu command and a dragged tab
  // differ only in where the document is going, and an explicit menu command
  // has no destination to resolve.
  const handOffDocument = useCallback(
    (path: string, reserve: () => Promise<TabDragReservation>): Promise<boolean> =>
      handOffGate.current.run(() =>
        sourcePathOperations.current.run([path], async () => {
          const beforeCommit = readState().files.get(path);
          if (!beforeCommit || beforeCommit.importOnly) return false;
          // The working copy written back over the user's file must hold every
          // write asked for before the move: the move waits for those. A
          // gesture asked for while the document leaves refuses at once and
          // keeps the document here, until the hand-over itself.
          //
          // A page edit is not a write: it lands in the page tier, which the
          // commit flushes into the working copy. The commit repeats until the
          // tier is at rest, and the revision it rests at is the one the file
          // on disk holds. An edit after that stops the move and stays here,
          // pending; from the seal to the close the store refuses it instead.
          let refused = false;
          let stoppedByEdit = false;
          return whileDocumentLeaves(beforeCommit.workingPath, async (cancelled) => {
            let sealed = false;
            try {
              for (let round = 0; ; round++) {
                if (!(await commitOrAbort([beforeCommit.workingPath]))) return false;
                if (!readState().pageDirtyPaths.includes(path) || round + 1 >= HAND_OFF_COMMIT_ROUNDS) break;
              }
              const noted = readState().files.get(path)?.editRevision ?? 0;
              const committedHold = handOffHold('committed');
              if (committedHold) await committedHold;
              const stop = () => {
                const now = readState();
                return handOffStop({
                  cancelled: cancelled(),
                  noted,
                  revision: now.files.get(path)?.editRevision,
                  pageDirty: now.pageDirtyPaths.includes(path),
                });
              };
              if (stop() === 'edited') {
                stoppedByEdit = true;
                return false;
              }
              // The move writes the user's own file, and clears its undo. That is
              // asked for, not assumed: a document with unsaved work does not leave
              // until the user says to save it. Cancel keeps the document here, as
              // it was. The question comes BEFORE the destination is reserved: a
              // reservation hands the path's claim to the other window, and that
              // window stays usable while a prompt waits. It could open the file as
              // it is on disk, or close and leave the write with nowhere to go. The
              // prompt is modal, so nothing edits the document while it waits; the
              // stop check after it still catches an edit that raced it.
              const unsaved = readState().files.get(path);
              if (unsaved && (unsaved.dirty || readState().pageDirtyPaths.includes(path))) {
                const agreed = await withPromptTurn(
                  { begin: app.promptTurnBegin, end: app.promptTurnEnd },
                  () => showActionConfirm(
                    tCommandTitle('window.moveToNewWindow', 'Move to New Window'),
                    tChrome('app.window.moveSavesFirst', { name: unsaved.name }),
                    tChrome('app.window.moveSaveAndMove'),
                  ),
                );
                if (!agreed) return false;
                if (stop() === 'edited') {
                  stoppedByEdit = true;
                  return false;
                }
              }
              const held = await reserve();
              const handed = readState().files.get(path);
              if (!handed || handed.importOnly) {
                await tabDrag.release(held.token).catch(() => {});
                return false;
              }
              const plan = planHandOff(reservationHolds(held), handed.dirty || readState().pageDirtyPaths.includes(path));
              if (!plan.hand) return false;
              // A destination that dies before it opens the document gives it back, and
              // the window it goes back to is this one. Recorded per path so the return
              // can be told apart from a document arriving from anywhere else: the tab
              // is still open here, and re-opening it would be a second copy.
              const flight = { returned: false };
              handOffsInFlight.current.set(path, flight);
              const stayHere = async (): Promise<false> => {
                handOffsInFlight.current.delete(path);
                await tabDrag.release(held.token).catch(() => {});
                return false;
              };
              let moved: TabDragResult;
              try {
                const beforeSave = stop();
                if (beforeSave) {
                  stoppedByEdit = beforeSave === 'edited';
                  return await stayHere();
                }
                if (plan.saveFirst) {
                  // A failed write gives the document back BEFORE it is reported:
                  // the notice waits on the user, and the reservation must not.
                  const failures: unknown[] = [];
                  if (!(await saveOrReportRef.current(
                    handed.workingPath, handed.path, false, (error) => failures.push(error),
                  ))) {
                    await stayHere();
                    if (failures.length > 0) void reportSaveFailureRef.current(handed.path, failures[0]);
                    return false;
                  }
                }
                // Synchronous from this check to the seal: an edit either lands
                // before the check and keeps the document here, or meets the
                // seal. Marking it saved clears its disk history, so that waits
                // for a move that goes on.
                const beforeHandOver = stop();
                if (beforeHandOver) {
                  stoppedByEdit = beforeHandOver === 'edited';
                  return await stayHere();
                }
                if (plan.saveFirst) dispatch({ type: 'MARK_SAVED', path });
                dispatch({ type: 'SEAL_PAGE_TIER', path });
                sealed = true;
                flushReadingViewRecord(path);
                const sealedHold = handOffHold('sealed');
                if (sealedHold) await sealedHold;
                moved = await tabDrag.commit(held.token);
              } catch (e) {
                // The write a move costs failed. The document is still held somewhere
                // else, and nothing will ever come for it.
                await stayHere();
                throw e;
              }
              handOffsInFlight.current.delete(path);
              // Nothing below this line awaits, so a return that arrives after the
              // check finds no flight and re-opens the document instead.
              if (!tabMoved(moved) || flight.returned) return false;
              // Closed WITHOUT a release — the path already belongs to the receiving
              // window, and releasing here would strip the claim off the window that
              // now holds it. The close lifts the seal.
              dispatch({ type: 'CLOSE_FILE', path });
              return true;
            } finally {
              refused = cancelled();
              if (sealed) dispatch({ type: 'UNSEAL_PAGE_TIER', path });
            }
          }).then((moved) => {
            // A gesture refused during the move did not run, and an owned panel
            // run shows nothing for it: say so, and say whether the document
            // stayed because of it. An edit that stopped the move is pending
            // here; the move runs again once the user asks for it.
            const title = tCommandTitle('window.moveToNewWindow', 'Move to New Window');
            if (stoppedByEdit && !moved) {
              void showNotice(title, tChrome('app.window.moveStoppedByEdit'));
            } else if (refused) {
              void showNotice(title, tChrome(moved ? 'app.window.moveRefusedAction' : 'app.window.moveCancelled'));
            }
            return moved;
          });
        }),
      ),
    [dispatch, commitOrAbort, readState, showNotice, showActionConfirm],
  );

  const handleMoveToNewWindow = useCallback(async () => {
    const current = stateRef.current;
    const target = current.activeFileId ? current.files.get(current.activeFileId) : null;
    if (!target || target.importOnly) return;
    await handOffDocument(target.path, () => tabDrag.reserveNewWindow(target.path));
  }, [handOffDocument]);

  // A release that never left this window's own strip. Nothing crosses, so
  // Rust is not asked: the strip measured the gap itself, and the far side
  // would only answer from a rectangle this window published about geometry
  // this window measured.
  //
  // The commit gate still runs: a released tab flushes the page tier into the
  // WORKING copy, which is a different write from the one a hand-off makes
  // over the user's own file. The reorder itself is arrangement — no file is
  // written, nothing is marked saved, and no history is touched; marking a
  // document saved here would discard its undo chain for a tab that moved.
  const reorderTab = useCallback(
    async (path: string, index: number): Promise<boolean> => {
      // Arrangement writes no bytes: the gate commits the page tier and waits
      // for no publication.
      if (!(await commitOrAbort([]))) return false;
      dispatch({ type: 'REORDER_FILE', path, index });
      // The document did not change hands: the tab is still here, in its new
      // place, and the caller must not close it.
      return false;
    },
    [commitOrAbort, dispatch],
  );

  // A released tab drag. The point is already in physical screen pixels; for
  // anything outside this window's own strip Rust decides from it whether it
  // is another window's strip or nowhere (a new window at the drop point).
  const handleTabDrop = useCallback(
    (path: string, point: PhysicalScreenPoint, reorderTo: number | null) =>
      reorderTo === null
        ? handOffDocument(path, () => tabDrag.reserve(path, point))
        : reorderTab(path, reorderTo),
    [handOffDocument, reorderTab],
  );

  // --- Command layer ----------------------------------------------------
  // Reading mode's Escape exit. A fallback, not a keymap entry: every
  // interceptor (an in-flight drag, an open menu, a tool's selection) takes
  // Escape first, then the next press leaves reading mode.
  const readingModeOn = state.ui.readingMode;
  useEffect(() => {
    if (!readingModeOn) return;
    const pop = pushEscapeFallback(() => {
      dispatch({ type: 'UI_TOGGLE_READING_MODE' });
      return true;
    });
    return pop;
  }, [readingModeOn, dispatch]);

  const commandHandlers: AppCommandHandlers = {
    openFiles: handleOpenFile,
    // The same open, minus the tab jump — the panels' "Open a PDF" button.
    openFilesInPlace: async () => {
      const paths = await openFiles();
      if (paths.length > 0) await openByPaths(paths, { focus: false });
    },
    // Pre-filled, never pre-fetched: opening the dialog is not a request.
    openFromWeb: (url) => setOpenWebUrl(url ?? ''),
    openPath: async (path) => { await openByPaths([path]); },
    // A failed open re-probes the path and drops the entry ONLY when the probe
    // positively proves the file is gone. A file that exists but will not
    // parse (a malformed PDF) keeps its row — removing it would delete the
    // user's only route back to a document they may still repair. One
    // implementation for the Home row and File ▸ Open Recent both, so the two
    // surfaces cannot disagree about whether a dead entry is pruned.
    openRecentEntry: async (entry) => {
      // A downloaded entry re-opens through the DIALOG, pre-filled: its local
      // copy is a temporary path that may already be gone, and a click is not
      // consent to make a request. The user presses Open, as the first time.
      if (entry.sourceUrl) {
        setOpenWebUrl(entry.sourceUrl);
        return;
      }
      const summary = await openByPaths([entry.path]);
      if (summary.kind === 'none') return;
      const statuses = await file
        .classifyRecentPaths([entry.path])
        .catch(() => ['indeterminate'] as const);
      if (statuses[0] === 'missing') {
        const result = await removeRecentEntriesSafely(
          stateRef.current.ui.recentFiles,
          [entry.path],
          [entry],
        );
        if (result.removedPaths.length > 0) {
          dispatch({ type: 'UI_SET_RECENT_FILES', files: result.next });
        }
      }
    },
    openPathAtPage: async (path, pageNumber) => {
      await openByPaths([path], { focus: true });
      // The OPEN_FILE dispatch + index update land over the next renders, so
      // poll jumpToFilePage (idempotent, no-ops until the page resolves) and
      // stop on the first success. Bounded so a page that never indexes
      // (e.g. the file failed to open) doesn't loop forever.
      for (let i = 0; i < 15; i++) {
        if (getCanvasServices()?.jumpToFilePage(path, pageNumber)) return;
        await new Promise((r) => setTimeout(r, 120));
      }
    },
    save: handleSave,
    saveAs: handleSaveAs,
    sendToEmail: handleSendToEmail,
    exportDocument: handleExportDocument,
    closeFile: handleCloseFile,
    closeAll: handleCloseAll,
    undo: handleUndo,
    redo: handleRedo,
    applyPageEdits: commitAndReport,
    openPreferences: () => setShowSettings('general'),
    openProperties: () => setShowProperties(true),
    openPrint: () => setShowPrint(true),
    openBatchOcr: () => setShowBatchOcr(true),
    openDiskRedact: () => setShowDiskRedact(true),
    openFormPrepFolder: () => setShowFormPrepFolder(true),
    openFolderExport: () => setShowFolderExport(true),
    openFolderCreatePdf: () => setShowFolderCreatePdf(true),
    openFolderPreflight: () => setShowFolderPreflight(true),
    openScheduledRuns: () => setShowSchedules(true),
    openWatchedFolders: () => setShowWatchers(true),
    openCreatePdf: () => {
      setCreatePdfSeed([]);
      setCreatePdfOutputMode(null);
      setCreatePdfAutoStart(null);
      setShowCreatePdf(true);
    },
    openCreatePdfFrom: (source) => {
      setCreatePdfSeed([]);
      setCreatePdfOutputMode(null);
      setCreatePdfAutoStart(source);
      setShowCreatePdf(true);
    },
    // An append with nowhere to append to is a new document, not a disabled
    // menu item: the user asked to scan, and the destination is the part that
    // has no answer.
    openScan: (wanted) => setScanMode(wanted === 'append' && !insertAnchor(stateRef.current) ? 'new' : wanted),
    openExportImages: () => setShowExportImages(true),
    openExportDocument: (format) => setExportDocFormat(format),
    openPresentation: () => {
      const doc = stateRef.current.workspace.documents.find(
        (d) => d.path === stateRef.current.activeFileId,
      );
      if (!doc || doc.pages.length === 0) return;
      const cur = stateRef.current.ui.currentPageId;
      const idx = cur ? doc.pages.findIndex((pg) => pg.id === cur) : 0;
      setPresentation({ startIndex: idx < 0 ? 0 : idx });
    },
    insertBlankPage,
    insertPagesFromFile,
    combineFiles,
    openLicenses: () => setShowSettings('licenses'),
    openAbout: () => setShowAbout(true),
    openUserGuide: () => setShowUserGuide(true),
    openCustomizeToolbar: () => setShowCustomizeToolbar(true),
    checkForUpdates: () => setUpdateCheckSignal((n) => n + 1),
    exit: handleExit,
    minimizeToTray: async () => { await app.hideToTray(); },
    newWindow: async () => { await app.openNewWindow(); },
    moveToNewWindow: handleMoveToNewWindow,
    askRedactionResidue,
    sanitizeDocument: handleSanitizeDocument,
    setFieldLock: handleSetFieldLock,
    setFieldActions: handleSetFieldActions,
    addLinks: (path, links) => runLinkEdit(path, 'add_links', { links }),
    retargetLink: (path, page, index, target) =>
      runLinkEdit(path, 'set_link_target', { page, index, target }),
    restyleLink: (path, page, index, appearance) =>
      runLinkEdit(path, 'set_link_appearance', { page, index, appearance }),
    removeLink: (path, page, index) => runLinkEdit(path, 'delete_link', { page, index }),
    confirmPageEdit,
    confirmAction: showActionConfirm,
  };
  const commandHandlersRef = useRef(commandHandlers);
  commandHandlersRef.current = commandHandlers;
  useEffect(() => {
    const h = commandHandlersRef;
    registerAppCommandHandlers({
      openFiles: () => h.current.openFiles(),
      openFilesInPlace: () => h.current.openFilesInPlace(),
      openFromWeb: (url) => h.current.openFromWeb(url),
      openPath: (path) => h.current.openPath(path),
      openRecentEntry: (entry) => h.current.openRecentEntry(entry),
      openPathAtPage: (path, pageNumber) => h.current.openPathAtPage(path, pageNumber),
      save: () => h.current.save(),
      saveAs: () => h.current.saveAs(),
      sendToEmail: () => h.current.sendToEmail(),
      exportDocument: (format) => h.current.exportDocument(format),
      closeFile: (path) => h.current.closeFile(path),
      closeAll: () => h.current.closeAll(),
      undo: () => h.current.undo(),
      redo: () => h.current.redo(),
      applyPageEdits: () => h.current.applyPageEdits(),
      openPreferences: () => h.current.openPreferences(),
      openProperties: () => h.current.openProperties(),
      openPrint: () => h.current.openPrint(),
      openBatchOcr: () => h.current.openBatchOcr(),
      openDiskRedact: () => h.current.openDiskRedact(),
      openFormPrepFolder: () => h.current.openFormPrepFolder(),
      openFolderExport: () => h.current.openFolderExport(),
      openFolderCreatePdf: () => h.current.openFolderCreatePdf(),
      openFolderPreflight: () => h.current.openFolderPreflight(),
      openScheduledRuns: () => h.current.openScheduledRuns(),
      openWatchedFolders: () => h.current.openWatchedFolders(),
      openCreatePdf: () => h.current.openCreatePdf(),
      openCreatePdfFrom: (source) => h.current.openCreatePdfFrom(source),
      openScan: (wanted) => h.current.openScan(wanted),
      openExportImages: () => h.current.openExportImages(),
      openExportDocument: (format) => h.current.openExportDocument(format),
      openPresentation: () => h.current.openPresentation(),
      insertBlankPage: () => h.current.insertBlankPage(),
      insertPagesFromFile: () => h.current.insertPagesFromFile(),
      combineFiles: () => h.current.combineFiles(),
      openLicenses: () => h.current.openLicenses(),
      openAbout: () => h.current.openAbout(),
      openUserGuide: () => h.current.openUserGuide(),
      openCustomizeToolbar: () => h.current.openCustomizeToolbar(),
      checkForUpdates: () => h.current.checkForUpdates(),
      exit: () => h.current.exit(),
      minimizeToTray: () => h.current.minimizeToTray(),
      newWindow: () => h.current.newWindow(),
      moveToNewWindow: () => h.current.moveToNewWindow(),
      askRedactionResidue: (result) => h.current.askRedactionResidue(result),
      sanitizeDocument: (path, request) => h.current.sanitizeDocument(path, request),
      setFieldLock: (path, field, lock) => h.current.setFieldLock(path, field, lock),
      setFieldActions: (path, field, actions, data, members) =>
        h.current.setFieldActions(path, field, actions, data, members),
      addLinks: (path, links) => h.current.addLinks(path, links),
      retargetLink: (path, page, index, target) =>
        h.current.retargetLink(path, page, index, target),
      restyleLink: (path, page, index, appearance) =>
        h.current.restyleLink(path, page, index, appearance),
      removeLink: (path, page, index) => h.current.removeLink(path, page, index),
      confirmPageEdit: (paths, delta) => h.current.confirmPageEdit(paths, delta),
      confirmAction: (title, message, affirmLabel) => h.current.confirmAction(title, message, affirmLabel),
    });
    setCommandStateSource(() => ({ state: readState(), dispatch }));
    return () => {
      registerAppCommandHandlers(null);
      setCommandStateSource(null);
    };
  }, [dispatch, readState]);
  // The ONE window-level shortcut dispatcher.
  useKeymapDispatcher();

  const handleExtractFromCanvas = useCallback((path: string, page: number) => {
    const request = captureCanvasTextRequest(readState(), path, page);
    if (!request) return;
    dispatch({ type: 'SET_ACTIVE_FILE', path });
    setExtractPage(request);
    // The panel proves this view and commits before reading its page number.
    invokeCommand('tools.panel.extract_text');
  }, [dispatch, readState]);

  // Keep refs to current state so the close handler always sees latest values
  const filesRef = useRef(state.files);
  filesRef.current = state.files;

  // Close this window, and say so when it did not close.
  //
  // The last window out captures the session on its way down, and a capture
  // that did not reach disk calls the teardown off: the file still holds the
  // previous run's record, and destroying the window would exit having thrown
  // this session away with nothing left standing to capture it from. Silence
  // there reads as a dead close button.
  const closeOrReport = useCallback(
    async (minimizeToTray: boolean, sessionId: number | null = null): Promise<GatedClose> => {
      flushReadingViewHistory();
      const closed = await closeGated((force) => app.closeWindow(minimizeToTray, force, sessionId));
      if (closed === 'aborted') {
        await showNotice(tChrome('app.exit.abortedTitle'), tChrome('app.exit.aborted'));
      }
      return closed;
    },
    [showNotice, closeGated],
  );

  // A window's engine worker starts on its first request and imports the
  // whole engine before it answers; every surface's first call waits on that.
  const [engineStarting, setEngineStarting] = useState(false);
  useEffect(() => {
    let stop: (() => void) | undefined;
    let active = true;
    void engine.onStarting(setEngineStarting).then((unlisten) => {
      if (active) stop = unlisten;
      else unlisten();
    }, () => {});
    return () => {
      active = false;
      stop?.();
    };
  }, []);

  // The reason Windows shows while a logoff or shutdown waits on a write.
  useEffect(() => {
    void engine.setShutdownBlockReason(tChrome('app.exit.shutdownReason')).catch(() => {});
  }, []);

  // The quit's PREPARE round: finish publishing this window's tab order and
  // say so, before the record is captured.
  //
  // The capture used to run first, so only the initiating window's own flush
  // was ever waited on and a reorder made HERE was sealed over whenever another
  // window hit Exit. This is the same flush-then-acknowledge prologue the close
  // request runs — nothing closes here, and a flush that did not land withholds
  // the receipt, which aborts the quit inside its own bounded wait.
  useEffect(() => {
    const unlisten = app.onPrepareClose(async (quitId) => {
      await sealBeforeClose(quitId, { flush: flushTabOrder, ack: app.quitAck });
    });
    return () => { unlisten.then((fn) => fn()); };
  }, []);

  // Handle window close — Rust intercepts CloseRequested and emits app:beforeClose
  useEffect(() => {
    const unlisten = app.onBeforeClose(async (quitId, sessionId) => {
      // Flush, THEN acknowledge — the ordering `lib/close-sequence` exists to
      // pin. The seal takes whatever order arrived last, and only the sealing
      // window used to flush, so a reorder made in THIS window was sealed over
      // when another one hit Exit. Publishing before the receipt closes that
      // seam inside the abort bound the quit already enforces: a flush that
      // never finishes withholds the receipt and the quit aborts, which is the
      // fail-closed outcome rather than a wedge.
      //
      // The receipt still precedes every DIALOG below: a prompt can take
      // minutes, and a receipt queued behind one reads to the quit as a dead
      // renderer. The flush is bounded by this window's own in-flight publish,
      // which is why it is the one thing allowed in front of it.
      //
      // False means the order did not land. The receipt is withheld rather than
      // given over a record this window has already superseded, and this window
      // stays open — the quit aborts on its own bounded wait. A plain window ×
      // is never refused this way: it has no quit to withhold from.
      if (!(await sealBeforeClose(quitId, { flush: flushTabOrder, ack: app.quitAck }))) return;
      await handOffGate.current.settled();
      const minimizeToTray = shouldMinimizeToTrayOnClose(
        sessionId,
        getSettings().minimizeToTray === true && platformCapability('trayResidency'),
      );
      // Rust decides between hiding and closing, because only it knows whether
      // this is the last workspace window: tray residency is an app-level
      // state, so a second window's × closes that window rather than hiding
      // the app behind the first window's unsaved work.
      // Every path that leaves this window standing also calls off a quit that
      // may have prompted it: an app Exit records the session and freezes the
      // record before any window is asked, and the app is still running. The
      // call is idempotent and harmless when this close was only a window ×.
      //
      // The documents close only once the writes recorded for them finish,
      // and the prompt asks about the bytes those writes produced. Rust hides
      // only the last window to the tray and destroys any other, and this
      // renderer cannot tell which it is, so the wait runs either way.
      const { readiness, closed } = await closeAfterWrites(
        [...filesRef.current.keys()],
        tCommandTitle('file.close', 'Close'),
        () => confirmCurrentDirtyFiles(
          () => [...filesRef.current.keys()],
          (names) => tChrome('app.window.unsaved', { names }),
        ),
        () => closeOrReport(minimizeToTray, sessionId),
      );
      if (readiness !== 'go' || closed === 'stayed') await app.quitCancelled(sessionId);
    });
    return () => { unlisten.then((fn) => fn()); };
  }, [confirmCurrentDirtyFiles, closeOrReport, closeAfterWrites]);

  // Leaving doc-tab-land commits pending page edits (the "in-memory edits
  // exist only while a document tab is focused" invariant — the Tools panels
  // and Home always see materialized state). Doc→doc switches don't commit
  // (the tier is workspace-global). On failure the banner shows and the tier
  // stays pending. Re-keyed from the old view-transition effect.
  const prevInDocRef = useRef(inDocTab);
  useEffect(() => {
    const prev = prevInDocRef.current;
    prevInDocRef.current = inDocTab;
    if (prev && !inDocTab) {
      void commitAndReport();
    }
  }, [inDocTab, commitAndReport]);

  // Focus a document's tab (tray/shell flows), or Home when nothing is open.
  const focusBoardOrHome = useCallback(() => {
    const firstDoc = tabFiles(stateRef.current)[0];
    dispatch({ type: 'UI_FOCUS_TAB', tab: firstDoc ? { doc: firstDoc.path } : 'home' });
  }, [dispatch]);

  // Handle tray actions — land on the document board for Quick Merge, or use
  // the shared dirty-document and peer-acknowledged close flow for Quit.
  useEffect(() => {
    const unlisten = app.onTrayAction((action: string) => {
      if (action === 'merge') focusBoardOrHome();
      if (action === 'quit') void handleExit();
    });
    return () => { unlisten.then((fn) => fn()); };
  }, [focusBoardOrHome, handleExit]);

  // The tray of a minimized launch can settle after the boot read of the
  // capability report. Rust says so to this window; the report is read again
  // and the shell re-renders, so the minimize-to-tray controls appear in this
  // session rather than the next.
  const [, setCapabilitiesRead] = useState(0);
  useEffect(() => {
    const unsubscribe = onPlatformCapabilitiesChange(() => setCapabilitiesRead((n) => n + 1));
    const unlisten = app.onPlatformCapabilitiesChanged(() => {
      void loadPlatformCapabilities();
    });
    return () => {
      unsubscribe();
      unlisten.then((fn) => fn());
    };
  }, []);

  // A File Explorer verb opens Create PDF or Combine with its selection
  // listed; nothing is written until the user runs the dialog, and every
  // output it opens goes through openByPaths. A dialog already open merges
  // the selection into its list.
  const applyShellCreate = useCallback((create: ShellCreate) => {
    const seed = shellSeed(create);
    if (seed.paths.length > 0) {
      if (seed.dialog === 'combine') {
        setCombineSeed(seed.paths);
        setCombineTarget(seed.target);
        setShowCombine(true);
      } else {
        setCreatePdfSeed(seed.paths);
        setCreatePdfOutputMode(seed.outputMode);
        setCreatePdfAutoStart(null);
        setShowCreatePdf(true);
      }
    }
    const notice = shellSkippedNotice(create);
    if (notice) void showNotice(notice.title, notice.message);
  }, [showNotice]);

  // Handle files opened via file association, context menu, or second instance.
  // openByPaths focuses the opened doc's tab (strips + merge-up ARE the merge
  // flow, 2o — a shell "merge" open lands there like any multi-open).
  // The payload is DRAINED from Rust rather than carried on the event: a
  // window created for a pop-out has no listener mounted when its open is
  // routed, and a queue that only this window can drain can neither lose the
  // open nor apply it twice.
  useEffect(() => {
    let cancelled = false;
    const drain = async (): Promise<void> => {
      for (const pending of await app.takePendingOpens()) {
        const token = pending.handover?.token;
        let acknowledged = false;
        let result: boolean | undefined;
        const completeHandover = async (opened: boolean): Promise<void> => {
          if (token === undefined || acknowledged) return;
          result ??= opened;
          try {
            await tabDrag.completeOpen(token, result);
            acknowledged = true;
          } catch {
            // The later fallback retries the same result if IPC did not
            // acknowledge this one.
          }
        };
        if (cancelled) {
          await completeHandover(false);
          continue;
        }
        if (pending.shellRefused !== undefined) {
          const notice = shellRefusedNotice(pending.shellRefused);
          void showNotice(notice.title, notice.message);
          if (pending.files.length === 0) continue;
        }
        if (pending.create) {
          applyShellCreate(pending.create);
          if (pending.files.length === 0) continue;
        }
        try {
          // A dropped tab carries the gap its caret marked in the receiving
          // window; every other queued open carries none and appends.
          await openByPaths(
            pending.files,
            {
              ...(pending.index === null ? {} : { index: pending.index }),
              onPathOpenResult: token === undefined
                ? undefined
                : (_path, opened) => completeHandover(opened),
            },
          );
          // Refused claims and cancelled password prompts can produce no
          // per-path callback. In either case, return the still-unopened path.
          await completeHandover(false);
        } catch (error) {
          await completeHandover(false);
          throw error;
        }
      }
    };
    void drain();
    const unlisten = app.onOpenFile(() => { void drain(); });
    return () => { cancelled = true; unlisten.then((fn) => fn()); };
  }, [openByPaths, applyShellCreate, showNotice]);

  // A document coming back from a handover the receiving window died holding.
  // Ownership is already back here; what is left is where it should appear.
  //
  // Not a queued open, because the answer depends on what this window has
  // already done about the hand-off: one still in flight has a tab open that
  // it was about to close, and opening the document again would make a second
  // copy of it. One that has already closed its tab needs exactly that open.
  useEffect(() => {
    const unlisten = tabDrag.onReturned((path) => {
      const flight = handOffsInFlight.current.get(path);
      if (flight) {
        flight.returned = true;
        return;
      }
      void openByPaths([path]);
    });
    return () => { void unlisten.then((fn) => fn()); };
  }, [openByPaths]);

  // Test harness — only compiled in when VITE_E2E=1 was set at build time.
  const harnessListenersRef = useRef<Set<(s: TestStateSnapshot) => void>>(new Set());
  const harnessSnapshotRef = useRef<() => TestStateSnapshot>(() => ({
    view: 'welcome', focusedTab: 'home', activeOp: 'merge', tool: 'select', activeToolId: null,
    docViewMode: 'document', splitView: false, splitMode: 'off', currentPageId: null, fileCount: 0, activeFileId: null, activeFile: null,
  }));
  harnessSnapshotRef.current = () => ({
    view: viewOf(focusedTab),
    focusedTab,
    activeOp,
    tool: state.ui.tool,
    activeToolId: state.ui.activeToolId,
    docViewMode: state.ui.docViewMode,
    splitView: state.ui.splitView !== 'off',
    splitMode: state.ui.splitView,
    currentPageId: state.ui.currentPageId,
    fileCount: state.files.size,
    activeFileId: state.activeFileId,
    activeFile: activeFile
      ? {
          name: activeFile.name,
          path: activeFile.path,
          workingPath: activeFile.workingPath,
          pageCount: activeFile.pageCount,
          dirty: activeFile.dirty,
        }
      : null,
  });

  // The harness hands out ids from the store, never from the last render: an
  // id the store no longer holds is refused when a spec edits through it.
  const harnessFirstPageRef = useRef<() => { docId: string; pageId: string } | null>(() => null);
  harnessFirstPageRef.current = () => {
    const now = readState();
    const doc = now.workspace.documents.find((d) => d.path === now.activeFileId);
    const page = doc?.pages[0];
    return doc && page ? { docId: doc.id, pageId: page.id } : null;
  };

  const harnessFirstAnnotationRef = useRef<
    () => {
      docId: string;
      pageId: string;
      annotationId: string;
      kind: string;
      color: string;
      note?: string;
      markupType?: string;
      quadCount?: number;
      strokeCount?: number;
      hasImage?: boolean;
    } | null
  >(() => null);
  harnessFirstAnnotationRef.current = () => {
    const now = readState();
    const doc = now.workspace.documents.find((d) => d.path === now.activeFileId);
    const page = doc?.pages[0];
    const annotation = page?.annotations?.[0];
    return doc && page && annotation
      ? {
          docId: doc.id,
          pageId: page.id,
          annotationId: annotation.id,
          kind: annotation.kind,
          color: annotation.color,
          note: annotation.note,
          markupType: annotation.markupType,
          quadCount: annotation.quads ? annotation.quads.length / 4 : undefined,
          strokeCount: annotation.strokes ? annotation.strokes.length : undefined,
          hasImage: annotation.imageData !== undefined,
        }
      : null;
  };

  // Map the legacy harness setView onto the tab model so legacy specs keep
  // working: welcome→Home; canvas→the active (or first) document's tab (a
  // no-op to Home when nothing is open); and 'operations'
  // becomes the NAME-COMPATIBLE BRIDGE: the Tools tab is gone, so it focuses
  // the showable doc tab and opens the right dock, which is where the ~30
  // legacy panel specs' panels actually render now. Their next setActiveOp
  // seats the panel exactly as before.
  const harnessSetView = useCallback(
    (v: 'welcome' | 'operations' | 'canvas') => {
      if (v === 'welcome') dispatch({ type: 'UI_FOCUS_TAB', tab: 'home' });
      else {
        // Harness calls can dispatch synchronously one after another, before
        // React has rendered the first action into stateRef. Resolve the target
        // from the store so setView cannot undo a just-requested focusTab.
        const s = readState();
        // The shared rule, not a copy of it — the harness must answer "which
        // document is in front?" exactly as production does, or 16 e2e specs
        // silently drift from the app they're testing.
        const target = showableDoc(s) ?? tabFiles(s)[0]?.path ?? null;
        dispatch({ type: 'UI_FOCUS_TAB', tab: target ? { doc: target } : 'home' });
        if (v === 'operations') dispatch({ type: 'UI_SET_TOOL_DOCK_OPEN', open: true });
      }
    },
    [dispatch, readState],
  );

  useEffect(() => {
    if (!TEST_HARNESS_ENABLED) return;
    installTestHarness({
      openByPaths: async (paths, opts) => { await openByPaths(paths, opts); },
      setView: (v) => harnessSetView(v),
      focusTab: (tab) => dispatch({ type: 'UI_FOCUS_TAB', tab }),
      setActiveOp: (op) => setActiveOp(op as Operation),
      setToolDockWidth: (width) => dispatch({ type: 'UI_SET_TOOL_DOCK_WIDTH', width }),
      setTool: (tool) => dispatch({ type: 'UI_SET_TOOL', tool: tool as CanvasTool }),
      setDocViewMode: (mode) => dispatch({ type: 'UI_SET_DOC_VIEW_MODE', mode }),
      getStateSnapshot: () => harnessSnapshotRef.current(),
      getHistoryState: () => {
        const current = readState();
        const f = current.activeFileId ? current.files.get(current.activeFileId) : null;
        if (!f?.buffer) return null;
        return { undo: [...f.undoStack], redo: [...f.redoStack],
          buffer: Array.from(f.buffer instanceof ArrayBuffer ? new Uint8Array(f.buffer) : f.buffer) };
      },
      subscribe: (listener) => {
        harnessListenersRef.current.add(listener);
        return () => harnessListenersRef.current.delete(listener);
      },
      getFirstPage: () => harnessFirstPageRef.current(),
      getActiveDocPages: () => {
        const now = readState();
        return now.workspace.documents
          .filter((d) => d.path === now.activeFileId)
          .flatMap((d) => d.pages.map((p) => ({ id: p.id, width: p.width, height: p.height })));
      },
      getFirstPageAnnotation: () => harnessFirstAnnotationRef.current(),
      getPageAnnotations: (docId, pageId) => {
        const d = readState().workspace.documents.find((x) => x.id === docId);
        const p = d?.pages.find((x) => x.id === pageId);
        return (p?.annotations ?? []).map((a) => ({
          id: a.id,
          kind: a.kind,
          x: a.x,
          y: a.y,
          w: a.w,
          h: a.h,
          color: a.color,
          note: a.note,
          shapeType: a.shapeType,
          strokeWidth: a.strokeWidth,
          fillColor: a.fillColor,
          opacity: a.opacity,
          // Which pen drew an ink mark, and how many pen lifts it holds — a
          // freehand highlight and a pen stroke are the same `kind`, so a spec
          // asserting the highlighter placed a HIGHLIGHT needs this to tell
          // them apart at all.
          inkStyle: a.inkStyle,
          strokeCount: a.strokes?.length,
          // The VERTEX list. A snapped point is exact where a
          // raw pointer is not, so the spec's honest question is "is this
          // coordinate the geometry's own?" — which needs the points, not
          // the padded bbox they sit inside.
          points: a.points ? [...a.points] : undefined,
          // The count mark's group/symbol/sequence — spec 107
          // asserts the group RECONSTITUTES from the file, so it has to see
          // what the mark says it belongs to.
          countGroup: a.countGroup,
          // An imported stamp whose own appearance the commit keeps.
          carriedAppearance: a.carriedAppearance !== undefined ? true : undefined,
          // An import with an appearance the canvas can show from the file.
          originalAppearance: a.originalAppearance !== undefined ? true : undefined,
          noRotate: a.noRotate,
          countSymbol: a.countSymbol,
          countSeq: a.countSeq,
          // Which registry symbol a placed stamp / count marker
          // draws, and how many PARTS its carried geometry has — spec 108
          // asserts the artwork travels with the annotation, so "did the
          // geometry survive?" must be answerable without the geometry itself.
          symbolId: a.symbolId,
          symbolParts: a.symbolParts?.length,
        }));
      },
      dispatchAddAnnotation: (docId, pageId, annotation) =>
        dispatch({ type: 'ADD_ANNOTATION', docId, pageId, annotation }),
      dispatchRecolorAnnotation: (docId, pageId, annotationId, color) =>
        dispatch({ type: 'RECOLOR_ANNOTATION', docId, pageId, annotationId, color }),
      dispatchRemoveAnnotation: (docId, pageId, annotationId) =>
        dispatch({ type: 'REMOVE_ANNOTATION', docId, pageId, annotationId }),
      // Returns once the read-back of what the commit wrote has landed, so a
      // spec reads and edits the imports it became: an edit to a baked
      // annotation is refused until then. A read-back that fails rejects with
      // the index's own error: a spec must not go on over the documents the
      // commit composed.
      commitPendingEdits: async () => {
        await commitRef.current();
        await awaitSettledWorkspace(readState, subscribeState).catch((refusal: unknown) => {
          const cause = indexError(refusal);
          throw new Error(`commitPendingEdits: the read-back of the committed bytes failed: ${cause.message}`, { cause });
        });
      },
      closeAllFiles: async () => {
        const paths = [...filesRef.current.values()].map((f) => f.path);
        await sourcePathOperations.current.run(paths, async () => {
          for (const path of paths) {
            if (readState().files.has(path)) dispatch({ type: 'CLOSE_FILE', path });
          }
          await releasePaths(paths, pathInUse);
        });
      },
      importPagesIntoDoc: (filePath, toDocId, toIndex) =>
        importFilesIntoDoc([filePath], toDocId, toIndex),
      dropFilesOntoDoc: (paths, toDocId, toIndex) => dropOntoDoc(paths, toDocId, toIndex),
      exportActiveDocument: async (destPath, format, options) => {
        const af = stateRef.current.activeFileId
          ? stateRef.current.files.get(stateRef.current.activeFileId)
          : null;
        if (!af) throw new Error('exportActiveDocument: no active file');
        const soffice_path = await app.getSofficePath();
        return call('export_document', {
          file: af.workingPath, output: destPath, fmt: format, soffice_path,
          // Slides are the only format Ghostscript renders for; Word, Excel
          // and HTML are LibreOffice's alone, so an absent prerequisite
          // refuses ONE format instead of the export.
          gs_path: format === 'pptx' ? await requireGsPath() : await gsPathIfAvailable(),
          ...(options ?? {}),
        });
      },
      refreshActiveBuffer: () => {
        const now = readState();
        const path = now.activeFileId;
        const current = path ? now.files.get(path) : undefined;
        if (!path || !current?.buffer) throw new Error('refreshActiveBuffer: no active file');
        // Pending page edits would be dropped from history while the documents
        // still show them.
        if (now.pageDirtyPaths.includes(path)) {
          throw new Error('refreshActiveBuffer: the file has uncommitted page edits');
        }
        const buffer = current.buffer instanceof ArrayBuffer
          ? new Uint8Array(current.buffer.slice(0)) : Uint8Array.from(current.buffer);
        // Equal bytes describe equal documents; only the buffer they name moves.
        const documents = now.workspace.documents
          .filter((d) => d.path === path)
          .map((d) => ({ ...d, buffer }));
        dispatch({ type: 'REFRESH_BUFFER', path, buffer, pageCount: current.pageCount, documents });
        if (readState().files.get(path)?.buffer !== buffer) {
          throw new Error('refreshActiveBuffer: the reducer refused the refresh');
        }
      },
    });
  }, [openByPaths, dispatch, importFilesIntoDoc, dropOntoDoc, harnessSetView, setActiveOp, call, readState, subscribeState, pathInUse]);

  // Notify harness subscribers on every state-relevant change.
  useEffect(() => {
    if (!TEST_HARNESS_ENABLED) return;
    const snap = harnessSnapshotRef.current();
    harnessListenersRef.current.forEach((l) => l(snap));
  }, [focusedTab, activeOp, state.ui.tool, state.ui.activeToolId, state.files, state.activeFileId, activeFile?.dirty, activeFile?.pageCount]);

  return (
    <OperationsProvider
      fillFormValues={handleFillFormValues}
      performOperation={performOperation}
      addFormFields={handleAddFormFields}
      confirmSignedEdit={confirmEditOfSignedDoc}
    >
    <DropZone
      onFilesDropped={handleFilesDropped}
      onDragHover={handleDragHover}
      onUrlDropped={(url) => setOpenWebUrl(url)}
    >
    <div className="app-shell h-screen bg-neutral-900 text-neutral-100 flex flex-col overflow-hidden">
      <MenuBar />
      {!(state.ui.readingMode && isDocTab(state.ui.focusedTab)) && <MainToolbar />}

      <PortfolioAutoOpen />
      <UpdateBar checkSignal={updateCheckSignal} onRestart={restartForUpdate} />

      {commitError && (
        <div data-testid="commit-error-bar" className="app-banner flex items-center gap-3 px-4 py-2 bg-red-600/20 border-b border-red-500/40 text-sm text-red-200 shrink-0">
          <span className="flex-1">{commitError}</span>
          <button
            onClick={() => {
              retryFailedIndexes(readState());
              if (historyRetry.current) void handleHistory(historyRetry.current);
              else void commitAndReport();
            }}
            className="px-2 py-0.5 text-xs bg-blue-600 hover:bg-blue-500 text-white rounded font-medium"
          >
            {tChrome('app.commit.retry')}
          </button>
          <button
            onClick={() => setCommitError(null)}
            className="text-red-300 hover:text-red-100 text-xs"
          >
            {tChrome('app.commit.dismiss')}
          </button>
        </div>
      )}

      {pageEditRefused && (
        <div
          data-testid="page-edit-refused-bar"
          role="alert"
          className="app-banner flex items-center gap-3 px-4 py-2 bg-red-600/20 border-b border-red-500/40 text-sm text-red-200 shrink-0"
        >
          <span className="flex-1">
            {state.pageEditRefusalReason === 'moving'
              ? tChrome('app.window.moveRefusedEdit')
              : state.pageEditRefusalReason && 'textBox' in state.pageEditRefusalReason
                ? state.pageEditRefusalReason.notChanged !== undefined
                  ? tChrome('refusal.edit.batchNotChanged', {
                      number: state.pageEditRefusalReason.notChanged,
                      first: textBoxRefusalText(state.pageEditRefusalReason.textBox),
                    })
                  : textBoxRefusalText(state.pageEditRefusalReason.textBox)
                : state.pageEditRefusalReason
                  ? capabilityBlockText(state.pageEditRefusalReason)
                  : tChrome('app.history.changed')}
          </span>
          <button
            onClick={() => setPageEditRefused(false)}
            className="text-red-300 hover:text-red-100 text-xs"
          >
            {tChrome('app.commit.dismiss')}
          </button>
        </div>
      )}

      {!(state.ui.readingMode && isDocTab(state.ui.focusedTab)) && (
        <TabStrip onCloseFile={(path) => void handleCloseFile(path)} onTabDrop={handleTabDrop} />
      )}

      <div className="flex flex-1 overflow-hidden">
          <main className="app-content relative flex-1 flex flex-col overflow-hidden">
          {pendingShowing && (
            <PendingOpenPane
              name={pendingShowing.name}
              onCancel={() => pendingOpens.cancel(pendingShowing.path)}
            />
          )}
          {focusedTab === 'home' ? (
            <HomeTab
              recentFiles={recentFiles}
              onOpen={() => invokeCommand('file.open')}
              // The shared handler, not a second copy of it: File ▸ Open
              // Recent runs the same probe-and-prune through the same method.
              onOpenRecent={(entry) => void commandHandlers.openRecentEntry(entry)}
              onClearRecent={() => invokeCommand('file.clearRecent')}
              onRevealRecent={(entry) => {
                void file.reveal(entry.path).catch(async () => {
                  showNotice(tChrome('chrome.home.recentFiles'), tChrome('chrome.recent.revealFailed'));
                  // A downloaded entry's local copy is a temp path whose
                  // disappearance says nothing about the entry: the web
                  // address is still the way back to the document, so a failed
                  // reveal never prunes one — the same exemption the open path
                  // and the launch sweep make.
                  if (entry.sourceUrl) return;
                  const statuses = await file
                    .classifyRecentPaths([entry.path])
                    .catch(() => ['indeterminate'] as const);
                  if (statuses[0] === 'missing') {
                    const result = await removeRecentEntriesSafely(
                      stateRef.current.ui.recentFiles,
                      [entry.path],
                      [entry],
                    );
                    if (result.removedPaths.length > 0) {
                      dispatch({ type: 'UI_SET_RECENT_FILES', files: result.next });
                    }
                  }
                });
              }}
              onRemoveRecent={(path) => {
                void removeRecentEntriesSafely(stateRef.current.ui.recentFiles, [path]).then(
                  (result) => {
                    if (result.removedPaths.length > 0) {
                      dispatch({ type: 'UI_SET_RECENT_FILES', files: result.next });
                    }
                  },
                );
              }}
              onOpenTool={(id) => invokeCommand(`tools.open.${id}`)}
            />
          ) : (
            <div className="flex-1 flex flex-row overflow-hidden">
              {/* Left navigation pane — thumbnails etc. for the active doc.
                  Hidden entirely in reading mode; navPane.open state is
                  untouched underneath, so exiting restores it exactly. */}
              {!state.ui.readingMode && <NavPane
                activeFile={activeFile ?? null}
                onOpenPage={(_docId, pageId) =>
                  // READ the page — the reading pane replaced the
                  // PageInspector. One implementation (the canvas's
                  // pending-jump path); a local mode-dispatch + jumpToPage
                  // here read a stale view ref and landed on page 1
                  // (regression).
                  getCanvasServices()?.openPageForReading(pageId)
                }
                onExtractText={handleExtractFromCanvas}
              />}
              <div className="flex-1 flex flex-col relative overflow-hidden">
                <WorkspaceCanvasView
                  onOpenFiles={() => void handleOpenFile()}
                  onCloseFile={(path) => void handleCloseFile(path)}
                  onExtractText={handleExtractFromCanvas}
                  onRedactFile={handleRedactFile}
                  onSaveRedactionMarks={handleSaveRedactionMarks}
                  onWidgetAction={handleWidgetAction}
                  onAddLinks={handleAddLinks}
                  onFollowLink={handleFollowLink}
                  onApplyOcrLayer={handleApplyOcrLayer}
                  onSaveFiles={handleSaveFiles}
                  onEditImage={handleEditImage}
                  onEditImagesGroup={handleEditImagesGroup}
                  onEditVector={handleEditVector}
                  onEditText={handleEditText}
                  onRestyleText={handleRestyleText}
                  onEditParagraph={handleEditParagraph}
                  onMergeParagraph={handleMergeParagraph}
                  onAddText={handleAddText}
                  onAddImage={handleAddImage}
                  onAddPages={handleAddPages}
                  onFillFormValues={handleFillFormValues}
                  onAddFormField={handleAddFormField}
                  onAddFormFields={handleAddFormFields}
                  onScriptAlert={(text) =>
                    void showNotice(tChrome('canvas.forms.scriptAlertTitle'), text)
                  }
                  dropResolverRef={dropResolverRef}
                />
              </div>
              {/* The right tool dock: ops panels beside the
                  document. Reading mode collapses it with the rest of the
                  chrome; toolDock.open is untouched underneath, so exiting
                  restores it (the navPane precedent). */}
              {!state.ui.readingMode && state.ui.toolDock.open && (
                <ToolDock
                  panels={panels}
                  extractPage={extractPage}
                  onConsumeExtractPage={(request) => setExtractPage(current => current === request ? null : current)}
                />
              )}
            </div>
          )}
        </main>
      </div>

      {/* Operation queue */}
      <OperationQueue items={queue} onClear={clearQueue} />

      {showProperties && <PropertiesDialog onClose={() => setShowProperties(false)} />}
      {showPrint && <PrintDialog onClose={() => setShowPrint(false)} />}
      {showBatchOcr && <BatchOcrDialog onClose={() => setShowBatchOcr(false)} />}
      {showDiskRedact && <DiskRedactDialog onClose={() => setShowDiskRedact(false)} />}
      {showFormPrepFolder && (
        <FolderFormPrepDialog
          onClose={() => setShowFormPrepFolder(false)}
          // The escalation goes through the ONE open funnel and then seats the
          // tool the way the docless-tool flow does: the reducer owns the rule
          // that arms a tool, and a command re-invoked here would re-read a
          // state React has not flushed yet and refuse itself. The dock opens
          // deliberately — the gesture asked for the review surface, which is
          // the panel.
          onReviewInApp={(path) => {
            void openByPaths([path]).then(() => {
              dispatch({ type: 'UI_SET_ACTIVE_OP', op: 'prepareform' });
              dispatch({ type: 'UI_SET_TOOL_DOCK_OPEN', open: true });
            });
          }}
        />
      )}
      {showFolderExport && <FolderExportDialog onClose={() => setShowFolderExport(false)} />}
      {showFolderPreflight && (
        <FolderPreflightDialog onClose={() => setShowFolderPreflight(false)} />
      )}
      {showFolderCreatePdf && (
        <FolderCreatePdfDialog onClose={() => setShowFolderCreatePdf(false)} />
      )}
      {showSchedules && <ScheduledRunsDialog onClose={() => setShowSchedules(false)} />}
      {showWatchers && <WatchedFoldersDialog onClose={() => setShowWatchers(false)} />}
      {scanMode && (
        <ScanDialog
          mode={scanMode}
          onClose={() => setScanMode(null)}
          onCreated={async (path) => { await openByPaths([path]); }}
          onAppend={insertAnchor(state) ? (path) => insertPagesFromScan(path) : null}
          appendDir={scanAppendDir}
        />
      )}
      {openWebUrl !== null && (
        <OpenFromWebDialog
          initialUrl={openWebUrl}
          onClose={() => setOpenWebUrl(null)}
          onDownloaded={openDownloadedFile}
          discard={file.remove}
        />
      )}
      {showCreatePdf && (
        <CreatePdfDialog
          initialPaths={createPdfSeed}
          initialOutputMode={createPdfOutputMode}
          autoStart={createPdfAutoStart}
          onClose={() => {
            createPdfInsertRef.current = null;
            setShowCreatePdf(false);
            setCreatePdfSeed([]);
            setCreatePdfOutputMode(null);
            setCreatePdfAutoStart(null);
          }}
          onOpenResult={openOrInsertCreatedPdf}
          onOpenAll={openOrInsertAllCreated}
        />
      )}
      {showCombine && (
        <CombineDialog
          initialPaths={combineSeed}
          initialTarget={combineTarget}
          destinations={combineDestinations}
          workingDirFor={combineWorkingDirFor}
          onAppend={appendCombined}
          onClose={() => {
            setShowCombine(false);
            setCombineSeed([]);
            setCombineTarget(null);
          }}
          onOpenResult={async (path) => { await openByPaths([path]); }}
        />
      )}
      {showExportImages && activeFile && (
        <ExportImagesDialog
          file={{ workingPath: activeFile.workingPath, name: activeFile.name }}
          onClose={() => setShowExportImages(false)}
        />
      )}
      {exportDocFormat && activeFile && (
        <ExportDocumentDialog
          file={{ workingPath: activeFile.workingPath, name: activeFile.name }}
          format={exportDocFormat}
          onClose={() => setExportDocFormat(null)}
          // The review is a surface, not a dialog step: it needs the page, so
          // the dialog closes and the dock opens on the panel that owns it.
          onReviewTables={() => {
            setExportDocFormat(null);
            dispatch({ type: 'UI_SET_ACTIVE_OP', op: 'tablereview' });
            dispatch({ type: 'UI_SET_TOOL_DOCK_OPEN', open: true });
          }}
        />
      )}
      {presentation && (() => {
        const doc = state.workspace.documents.find((d) => d.path === state.activeFileId);
        if (!doc || doc.pages.length === 0) return null;
        return (
          <PresentationView
            doc={doc}
            proxies={presentationProxies}
            startIndex={presentation.startIndex}
            onExit={(landedPageId) => {
              setPresentation(null);
              if (landedPageId) getCanvasServices()?.openPageForReading(landedPageId);
            }}
          />
        );
      })()}
      {engineStarting && (
        <div
          role="status"
          data-testid="engine-starting"
          className="fixed bottom-3 end-3 z-50 rounded bg-neutral-800 px-3 py-1 text-xs text-neutral-200 shadow"
        >
          {tChrome('chrome.status.engineStarting')}
        </div>
      )}
      {showAbout && <AboutDialog version={appVersion} onClose={() => setShowAbout(false)} />}
      {showUserGuide && <HelpDialog onClose={() => setShowUserGuide(false)} />}
      {showIccLicense && <IccLicenseDialog onClose={() => setShowIccLicense(false)} />}
      {showGsMissing && <GsMissingDialog onClose={() => setShowGsMissing(false)} />}
      {showCustomizeToolbar && (
        <CustomizeToolbarDialog onClose={() => setShowCustomizeToolbar(false)} />
      )}
      {/* Preferences follows every dialog that can open it ("Set up
          Ghostscript" from Print, the launch offer): equal z-index modals
          stack in document order, so an earlier slot opens behind its
          opener. Confirm and unlock prompts stay above it. */}
      {showSettings !== null && (
        <PreferencesModal category={showSettings} onClose={() => setShowSettings(null)} />
      )}
      <ConfirmDialog
        // A queued request replaces the one on screen without the dialog
        // closing; a new key opens it fresh, as a first request would be, so
        // focus and the announcement start over.
        key={confirmState?.id ?? 0}
        open={confirmState !== null}
        message={confirmState?.message ?? ''}
        kind={confirmState?.kind}
        title={confirmState?.title}
        affirmLabel={confirmState?.affirmLabel}
        alternateLabel={confirmState?.alternateLabel}
        onResult={handleConfirmResult}
      />
      {unlockState?.kind === 'password' && (
        <PasswordDialog
          key={unlockState.id}
          open
          fileName={unlockState.fileName}
          error={unlockState.error}
          onResult={(answer) => unlockPrompts.answer(unlockState, answer)}
        />
      )}
      {unlockState?.kind === 'certificate' && (
        <CertUnlockDialog
          key={unlockState.id}
          open
          fileName={unlockState.fileName}
          error={unlockState.error}
          initialPfx={unlockState.pfx}
          onResult={(answer) => unlockPrompts.answer(unlockState, answer)}
        />
      )}
      {submitConsentState ? (
        <SubmitConsentDialog
          fieldName={submitConsentState.fieldName}
          url={submitConsentState.url}
          format={submitConsentState.format}
          method={submitConsentState.method}
          preview={submitConsentState.preview}
          fieldCount={submitConsentState.fieldCount}
          onAnswer={handleSubmitConsent}
        />
      ) : null}
    </div>
    </DropZone>
    </OperationsProvider>
  );
}

export function App(): React.ReactElement {
  return (
    <QueueProvider>
      <AppStateProvider>
        <SearchProvider>
          <SeparationPreviewProvider>
            <FlattenerPreviewProvider>
              <AppContent />
            </FlattenerPreviewProvider>
          </SeparationPreviewProvider>
        </SearchProvider>
      </AppStateProvider>
    </QueueProvider>
  );
}
