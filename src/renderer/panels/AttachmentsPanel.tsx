import React, { useState, useEffect, useCallback } from 'react';
import { useActiveFile } from '../hooks/useActiveFile';
import { useEngine } from '../hooks/useEngine';
import { useOperations } from '../hooks/useOperations';
import { useOwnedOperationRun } from '../hooks/useOwnedOperationRun';
import { EDIT_DECLINED } from '../lib/edit-text';
import { dialog } from '../lib/tauri-bridge';
import { NoFileOpen } from '../components/NoFileOpen';
import { StatusBar } from '../components/StatusBar';
import { useTranslation } from 'react-i18next';
import { tChrome } from '../i18n';
import { formatBytes } from '../lib/format-bytes';
import { attachmentSaveName } from '../lib/output-names';

interface Attachment {
  name: string;
  /** Null when the file declares no decoded size and the listing decodes nothing. */
  size: number | null;
  description: string;
  mime: string;
}

export function AttachmentsPanel(): React.ReactElement {
  // Re-render on language change; strings resolve via tChrome.
  useTranslation();
  const { activeFile, openNewFiles } = useActiveFile();
  const { call, saveFile } = useEngine();
  const { performOperation } = useOperations();
  const beginRun = useOwnedOperationRun(activeFile);
  const [items, setItems] = useState<Attachment[]>([]);
  const [status, setStatus] = useState('');
  useEffect(() => { setStatus(''); }, [activeFile?.path, activeFile?.workingPath]);
  const [busy, setBusy] = useState(false);

  const buffer = activeFile?.buffer ?? null;
  const workingPath = activeFile?.workingPath ?? null;

  const refresh = useCallback(async () => {
    if (!workingPath) return;
    try {
      const res = await call('list_attachments', { file: workingPath });
      setItems((res as unknown as { attachments: Attachment[] }).attachments ?? []);
    } catch {
      setItems([]);
    }
  }, [workingPath, call]);

  useEffect(() => {
    if (!buffer || !workingPath) {
      setItems([]);
      return;
    }
    void refresh();
  }, [buffer, workingPath, refresh]);

  const handleAdd = useCallback(async () => {
    if (!activeFile) return;
    const run = beginRun();
    if (!run) return;
    setBusy(true);
    try {
      const source = await dialog.pickAnyFile();
      if (!source) return;
      if (run.visible()) setStatus(tChrome('panel.attach.attaching'));
      const r = await run.perform(performOperation, 'add_attachment', { source });
      if (!run.visible()) return;
      if (r === EDIT_DECLINED) {
        setStatus('');
        return;
      }
      setStatus(tChrome('panel.attach.attached', { name: (r as unknown as { name: string }).name }));
    } catch (e: unknown) {
      if (!run.visible()) return;
      setStatus(tChrome('panel.common.error', { message: e instanceof Error ? e.message : String(e) }));
    } finally {
      run.finish();
      setBusy(false);
    }
  }, [activeFile, performOperation, beginRun]);

  const handleExtract = useCallback(
    async (name: string) => {
      if (!activeFile) return;
      const output = await saveFile(attachmentSaveName(name));
      if (!output) return;
      setBusy(true);
      setStatus(tChrome('panel.attach.extracting'));
      try {
        await call('extract_attachment', { file: activeFile.workingPath, name, output });
        setStatus(tChrome('panel.attach.saved', { name }));
      } catch (e: unknown) {
        setStatus(tChrome('panel.common.error', { message: e instanceof Error ? e.message : String(e) }));
      } finally {
        setBusy(false);
      }
    },
    [activeFile, call, saveFile],
  );

  const handleRemove = useCallback(
    async (name: string) => {
      if (!activeFile) return;
      const run = beginRun();
      if (!run) return;
      setBusy(true);
      setStatus(tChrome('panel.attach.removing'));
      try {
        const r = await run.perform(performOperation, 'remove_attachment', { name });
        if (!run.visible()) return;
        if (r === EDIT_DECLINED) {
          setStatus('');
          return;
        }
        setStatus(tChrome('panel.attach.removed', { name }));
      } catch (e: unknown) {
        if (!run.visible()) return;
        setStatus(tChrome('panel.common.error', { message: e instanceof Error ? e.message : String(e) }));
      } finally {
        run.finish();
        setBusy(false);
      }
    },
    [activeFile, performOperation, beginRun],
  );

  if (!activeFile) return <NoFileOpen onOpen={openNewFiles} message={tChrome('panel.attach.open')} />;

  return (
    <div className="flex flex-col gap-4">
      <div className="text-sm text-neutral-400">
        {tChrome('panel.common.workingOn')} <span className="text-neutral-200">{activeFile.name}</span>
      </div>
      <div>
        <button
          data-testid="attach-add"
          onClick={handleAdd}
          disabled={busy}
          className="px-3 py-1.5 bg-blue-600 hover:bg-blue-500 disabled:opacity-60 rounded text-sm font-medium"
        >
          {tChrome('panel.attach.attachFile')}
        </button>
      </div>
      {items.length === 0 ? (
        <p className="text-sm text-neutral-500" data-testid="attach-empty">{tChrome('panel.attach.empty')}</p>
      ) : (
        <div className="flex flex-col gap-1" data-testid="attach-list">
          {items.map((a) => (
            <div key={a.name} data-testid="attach-item" className="flex items-center gap-3 px-3 py-2 bg-neutral-800/60 border border-neutral-800 rounded">
              <div className="flex-1 min-w-0">
                <div className="text-sm text-neutral-200 truncate" title={a.name}>{a.name}</div>
                <div className="text-xs text-neutral-500">
                  {formatBytes(a.size)}{a.mime ? ` · ${a.mime}` : ''}{a.description ? ` · ${a.description}` : ''}
                </div>
              </div>
              <button
                data-testid={`attach-extract-${a.name}`}
                onClick={() => handleExtract(a.name)}
                disabled={busy}
                className="px-2 py-1 text-xs bg-neutral-700 hover:bg-neutral-600 disabled:opacity-60 rounded"
              >
                {tChrome('panel.attach.save')}
              </button>
              <button
                data-testid={`attach-remove-${a.name}`}
                onClick={() => handleRemove(a.name)}
                disabled={busy}
                className="text-xs danger-action is-quiet"
              >
                {tChrome('panel.attach.remove')}
              </button>
            </div>
          ))}
        </div>
      )}
      <StatusBar message={status} busy={busy} />
    </div>
  );
}
