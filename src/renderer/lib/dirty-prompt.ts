import type { AppState } from '../state/types';

/** Snapshot of the unsaved state named by a close or exit confirmation. */
export interface DirtyPromptSnapshot {
  path: string;
  /** User-visible edits, excluding an indexer's read-back of committed bytes. */
  editRevision: number;
  /** Byte identity also catches a reopen or replacement at the same path. */
  bufferRevision: object | null;
}

export function dirtyPromptSnapshots(state: AppState, paths: readonly string[]): DirtyPromptSnapshot[] {
  return paths.flatMap((path) => {
    const file = state.files.get(path);
    if (!file || !(file.dirty || state.pageDirtyPaths.includes(path))) return [];
    return [{ path, editRevision: file.editRevision ?? 0, bufferRevision: file.buffer }];
  });
}

export type DirtyPromptChoice = 'save' | 'discard' | 'cancel';

export function sameDirtyPromptSnapshot(
  left: DirtyPromptSnapshot,
  right: DirtyPromptSnapshot,
): boolean {
  return (
    left.path === right.path &&
    left.editRevision === right.editRevision &&
    left.bufferRevision === right.bufferRevision
  );
}

/** Dirty state that was not represented by an unchanged, already-answered prompt. */
export function unconfirmedDirtySnapshots(
  confirmed: ReadonlyMap<string, DirtyPromptSnapshot>,
  current: readonly DirtyPromptSnapshot[],
): DirtyPromptSnapshot[] {
  return current.filter((snapshot) => {
    const prior = confirmed.get(snapshot.path);
    return !prior || !sameDirtyPromptSnapshot(prior, snapshot);
  });
}

/** Repeat the prompt when new dirty state arrives while a dialog or save is
 * outstanding. Each answer covers only the revisions that the prompt named. */
export async function confirmDirtySnapshots(
  current: () => readonly DirtyPromptSnapshot[],
  decide: (pending: readonly DirtyPromptSnapshot[]) => Promise<DirtyPromptChoice>,
  save: (pending: readonly DirtyPromptSnapshot[]) => Promise<boolean>,
  previouslyConfirmed: readonly DirtyPromptSnapshot[] = [],
): Promise<boolean> {
  const confirmed = new Map(previouslyConfirmed.map((snapshot) => [snapshot.path, snapshot]));
  while (true) {
    const pending = unconfirmedDirtySnapshots(confirmed, current());
    if (pending.length === 0) return true;
    const choice = await decide(pending);
    if (choice === 'cancel') return false;
    if (choice === 'save' && !(await save(pending))) return false;
    for (const snapshot of pending) confirmed.set(snapshot.path, snapshot);
  }
}

/**
 * Write one file in place and report whether it may be marked saved: only when
 * its dirty snapshot is unchanged across the write, so edits made while the
 * write was in flight stay unsaved. `false` from `write` means the write was
 * refused and nothing is marked.
 */
export async function saveKeepingLaterEdits(
  readState: () => AppState,
  path: string,
  write: () => Promise<boolean>,
): Promise<{ written: boolean; markSaved: boolean }> {
  const before = dirtyPromptSnapshots(readState(), [path])[0];
  if (!(await write())) return { written: false, markSaved: false };
  const after = dirtyPromptSnapshots(readState(), [path])[0];
  return { written: true, markSaved: !!before && !!after && sameDirtyPromptSnapshot(before, after) };
}

/**
 * Save As: write a copy to `dest` and report whether the document may be
 * marked saved. The document stays on its own file, which the copy did not
 * touch, so its edits and its undo history stay with it. Two cases are a save
 * of the document after all: the user picked the document's own file, and a
 * document downloaded from an address (`copyIsItsSave`), which has no file of
 * the user's underneath it and is only ever saved this way. Those keep edits
 * made during the write unsaved, as a save in place does.
 */
export async function saveAsKeepingLaterEdits(
  readState: () => AppState,
  path: string,
  dest: string,
  copyIsItsSave: boolean,
  write: () => Promise<boolean>,
): Promise<{ written: boolean; markSaved: boolean }> {
  if (copyIsItsSave || dest === path) return saveKeepingLaterEdits(readState, path, write);
  return { written: await write(), markSaved: false };
}

export interface SaveFilesIo {
  /** How `path` saves, or null when it is no longer open. */
  route: (path: string) => 'save' | 'saveAs' | null;
  /** Write `path` in place; false when the write was refused. */
  write: (path: string) => Promise<boolean>;
  /** Save `path` through the Save As dialog; false when cancelled or refused. */
  saveAs: (path: string) => Promise<boolean>;
  markSaved: (path: string) => void;
}

/**
 * Save each of `paths` in order. A document whose Save routes to Save As is
 * asked for through its own dialog whether or not it is the active one. The
 * run stops at the first refused write or cancelled dialog, and every file
 * not yet saved stays unsaved. True when every file was saved.
 */
export async function saveListedFiles(
  readState: () => AppState,
  paths: readonly string[],
  io: SaveFilesIo,
): Promise<boolean> {
  for (const path of paths) {
    const route = io.route(path);
    if (route === null) continue;
    if (route === 'saveAs') {
      if (!(await io.saveAs(path))) return false;
      continue;
    }
    const saved = await saveKeepingLaterEdits(readState, path, () => io.write(path));
    if (!saved.written) return false;
    if (saved.markSaved) io.markSaved(path);
  }
  return true;
}
