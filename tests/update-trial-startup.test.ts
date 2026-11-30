import { describe, expect, it } from 'vitest';
import { fenceTrialStorage, type TrialStorage } from '../src/renderer/lib/update-trial-startup';

function storage(): TrialStorage & { values: Map<string, string> } {
  const values = new Map<string, string>();
  return {
    values,
    setItem(key, value) { values.set(key, value); },
    removeItem(key) { values.delete(key); },
    clear() { values.clear(); },
  };
}

describe('update-trial WebView storage fence', () => {
  it('replays startup writes in order only after commit', () => {
    const store = storage();
    store.setItem('theme', 'dark');
    const fence = fenceTrialStorage(store);

    store.setItem('theme', 'light');
    store.setItem('restore', 'true');
    store.removeItem('theme');
    expect(store.values).toEqual(new Map([['theme', 'dark']]));

    fence.commit();
    expect(store.values).toEqual(new Map([['restore', 'true']]));
    store.setItem('theme', 'high-contrast');
    expect(store.values).toEqual(new Map([
      ['restore', 'true'],
      ['theme', 'high-contrast'],
    ]));
  });

  it('discards startup writes when the candidate rolls back', () => {
    const store = storage();
    store.setItem('restore', 'false');
    const fence = fenceTrialStorage(store);

    store.clear();
    store.setItem('restore', 'true');
    fence.abort();

    expect(store.values).toEqual(new Map([['restore', 'false']]));
    store.setItem('theme', 'dark');
    expect(store.values).toEqual(new Map([
      ['restore', 'false'],
      ['theme', 'dark'],
    ]));
  });

  it('preserves the cause when storage cannot be fenced', () => {
    const cause = new Error('storage method is not configurable');
    const blocked = new Proxy(storage(), {
      defineProperty() { throw cause; },
    });

    try {
      fenceTrialStorage(blocked);
      throw new Error('expected the storage fence to fail');
    } catch (error) {
      expect(error).toBeInstanceOf(Error);
      expect((error as Error & { cause?: unknown }).cause).toBe(cause);
      expect((error as Error).message).toContain('Could not fence update-trial storage writes');
    }
  });
});
