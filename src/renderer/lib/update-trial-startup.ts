export interface TrialStorage {
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
  clear(): void;
}

export interface TrialStorageFence {
  commit(): void;
  abort(): void;
}

const MUTATORS = ['setItem', 'removeItem', 'clear'] as const;

/** Delay WebView storage writes until SYSTEM commits a visible update trial. */
export function fenceTrialStorage(storage: TrialStorage): TrialStorageFence {
  let active = true;
  const queued: Array<() => void> = [];
  const restore: Array<() => void> = [];

  try {
    for (const method of MUTATORS) {
      const own = Object.getOwnPropertyDescriptor(storage, method);
      const original = storage[method];
      Object.defineProperty(storage, method, {
        configurable: true,
        enumerable: own?.enumerable ?? false,
        writable: true,
        value: (...args: Parameters<TrialStorage[typeof method]>) => {
          if (active) {
            queued.push(() => Reflect.apply(original, storage, args));
            return;
          }
          return Reflect.apply(original, storage, args);
        },
      });
      restore.push(() => {
        if (own) Object.defineProperty(storage, method, own);
        else Reflect.deleteProperty(storage, method);
      });
    }
  } catch (error) {
    for (const restoreMethod of restore.reverse()) restoreMethod();
    throw new Error(`Could not fence update-trial storage writes: ${String(error)}`, { cause: error });
  }

  const unpatch = () => {
    for (const restoreMethod of restore.reverse()) restoreMethod();
  };
  return {
    commit() {
      if (!active) return;
      active = false;
      unpatch();
      for (const write of queued.splice(0)) {
        try {
          write();
        } catch (error) {
          console.error('A deferred update-trial storage write failed:', error);
        }
      }
    },
    abort() {
      if (!active) return;
      active = false;
      queued.length = 0;
      unpatch();
    },
  };
}

type StartupState = 'uninitialized' | 'normal' | 'trial' | 'committed';
let startupState: StartupState = 'uninitialized';
let storageFence: TrialStorageFence | undefined;
const afterCommit = new Set<() => void>();

/** Call before mounting React so even mount effects see the trial fence. */
export function initializeUpdateTrialStartup(
  runId: string | null,
  storage?: TrialStorage,
): void {
  startupState = runId ? 'trial' : 'normal';
  if (runId && storage) storageFence = fenceTrialStorage(storage);
  if (startupState === 'normal') flushAfterCommit();
}

/** Run startup effects immediately on an ordinary launch, or after commit. */
export function afterUpdateTrialCommit(effect: () => void): () => void {
  if (startupState === 'normal' || startupState === 'committed') {
    effect();
    return () => {};
  }
  let active = true;
  const deferred = () => {
    if (active) effect();
  };
  afterCommit.add(deferred);
  return () => {
    active = false;
    afterCommit.delete(deferred);
  };
}

/** Release deferred user-state writes only after the visible trial commits. */
export function commitUpdateTrialStartup(): void {
  if (startupState !== 'trial') return;
  startupState = 'committed';
  storageFence?.commit();
  storageFence = undefined;
  flushAfterCommit();
}

function flushAfterCommit(): void {
  for (const effect of afterCommit) effect();
  afterCommit.clear();
}
