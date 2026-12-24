// Opening a non-PDF portfolio member: asked by name first, and a type the host
// refuses offers the folder instead.
import { describe, expect, it, vi } from 'vitest';
import {
  UNSAFE_MEMBER_TYPE,
  isUnsafeMemberType,
  openMemberExternally,
  shownMemberName,
  type ExternalOpenSteps,
} from '../src/renderer/lib/portfolio-member-open';

const EXTRACTED = '/managed/members/report.txt';

function steps(overrides: Partial<ExternalOpenSteps> = {}): ExternalOpenSteps {
  return {
    confirm: vi.fn(async () => true),
    extract: vi.fn(async () => EXTRACTED),
    open: vi.fn(async () => {}),
    offerReveal: vi.fn(async () => true),
    reveal: vi.fn(async () => {}),
    ...overrides,
  };
}

describe('openMemberExternally', () => {
  it('asks by name before extracting, then opens the extracted file', async () => {
    const s = steps();
    expect(await openMemberExternally('report.txt', s)).toBe('opened');
    expect(s.confirm).toHaveBeenCalledWith('report.txt');
    expect(s.open).toHaveBeenCalledWith(EXTRACTED);
    expect(s.offerReveal).not.toHaveBeenCalled();
  });

  it('writes and opens nothing when the reader declines', async () => {
    const s = steps({ confirm: vi.fn(async () => false) });
    expect(await openMemberExternally('report.txt', s)).toBe('declined');
    expect(s.extract).not.toHaveBeenCalled();
    expect(s.open).not.toHaveBeenCalled();
  });

  it('shows a name with a direction override as code points', async () => {
    const s = steps();
    await openMemberExternally('invoice\u202Etxt.exe', s);
    expect(s.confirm).toHaveBeenCalledWith('invoice<U+202E>txt.exe');
  });

  it('offers the folder when the host refuses the type, and reveals the extracted file', async () => {
    const s = steps({ open: vi.fn(async () => { throw UNSAFE_MEMBER_TYPE; }) });
    expect(await openMemberExternally('setup.exe', s)).toBe('revealed');
    expect(s.offerReveal).toHaveBeenCalledTimes(1);
    expect(s.reveal).toHaveBeenCalledWith(EXTRACTED);
  });

  it('reveals nothing when the reader closes the refusal', async () => {
    const s = steps({
      open: vi.fn(async () => { throw new Error(UNSAFE_MEMBER_TYPE); }),
      offerReveal: vi.fn(async () => false),
    });
    expect(await openMemberExternally('setup.exe', s)).toBe('refused');
    expect(s.reveal).not.toHaveBeenCalled();
  });

  it('throws any other failure for the panel to report', async () => {
    const s = steps({ open: vi.fn(async () => { throw 'no handler for this type'; }) });
    await expect(openMemberExternally('report.txt', s)).rejects.toBe('no handler for this type');
    expect(s.offerReveal).not.toHaveBeenCalled();
  });
});

describe('isUnsafeMemberType', () => {
  it('matches only the exact refusal', () => {
    expect(isUnsafeMemberType('UNSAFE_MEMBER_TYPE')).toBe(true);
    expect(isUnsafeMemberType(new Error('UNSAFE_MEMBER_TYPE'))).toBe(true);
    expect(isUnsafeMemberType('UNSAFE_MEMBER_TYPE: setup.exe')).toBe(false);
    expect(isUnsafeMemberType(new Error('unsafe_member_type'))).toBe(false);
    expect(isUnsafeMemberType(undefined)).toBe(false);
  });
});

describe('shownMemberName', () => {
  it('keeps ordinary spaces and spells line breaks', () => {
    expect(shownMemberName('my notes.txt')).toBe('my notes.txt');
    expect(shownMemberName('a\nb.txt')).toBe('a<U+000A>b.txt');
  });
});
