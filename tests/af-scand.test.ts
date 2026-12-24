// Date-mask parsing: the same answers as the regex the reference builds, in
// time that stays linear in the text however the mask's tokens are arranged.
import { describe, expect, it } from 'vitest';
import { scand } from '../src/renderer/lib/af-calc';

// Each expected value was produced by the earlier regex-based parser, so this
// table pins that the walk picks the same split a backtracking regex picks.
const CASES: [string, string, boolean, Record<string, number> | null][] = [
  ['hM', '123', true, { year: 2000, month: 0, day: 1, hours: 12, minutes: 3, seconds: 0 }],
  ['hMM', '123', true, { year: 2000, month: 0, day: 1, hours: 1, minutes: 23, seconds: 0 }],
  ['mdyyyy', '1112026', true, { year: 2026, month: 10, day: 1, hours: 0, minutes: 0, seconds: 0 }],
  ['mdyy', '12126', true, { year: 2026, month: 11, day: 1, hours: 0, minutes: 0, seconds: 0 }],
  ['dm', '111', true, { year: 2000, month: 0, day: 11, hours: 0, minutes: 0, seconds: 0 }],
  ['mmmmd', 'March5', true, { year: 2000, month: 2, day: 5, hours: 0, minutes: 0, seconds: 0 }],
  ['mmmd', 'Mar15', true, { year: 2000, month: 2, day: 15, hours: 0, minutes: 0, seconds: 0 }],
  ['Hhtt', '123pm', true, { year: 2000, month: 0, day: 1, hours: 15, minutes: 0, seconds: 0 }],
  ['hMst', '1259591a', true, null],
  ['mdHMs', '1231235959', true, { year: 2000, month: 11, day: 31, hours: 23, minutes: 59, seconds: 59 }],
  ['m/d/yy h:MM:ss tt', '1/2/26 3:04:05 pm', true, { year: 2026, month: 0, day: 2, hours: 15, minutes: 4, seconds: 5 }],
  ['dddd d', 'Monday 5', true, { year: 2000, month: 0, day: 5, hours: 0, minutes: 0, seconds: 0 }],
  ['ddd, mmm d yyyy', 'Tue, Feb 29 2028', true, { year: 2028, month: 1, day: 29, hours: 0, minutes: 0, seconds: 0 }],
  ['m.d', '1.2', true, { year: 2000, month: 0, day: 2, hours: 0, minutes: 0, seconds: 0 }],
  ['m.d', '1x2', true, null],
  ['yyyy\\mm', '2026\\03', true, { year: 2026, month: 2, day: 1, hours: 0, minutes: 0, seconds: 0 }],
  ['hM', '1234567', true, null],
  ['mmm', 'Ma', true, null],
  ['(m)', '(3)', true, { year: 2000, month: 2, day: 1, hours: 0, minutes: 0, seconds: 0 }],
  ['h:M tt', '12:5 AM', true, { year: 2000, month: 0, day: 1, hours: 0, minutes: 5, seconds: 0 }],
  ['ddmmmyy', '05Jun26', true, { year: 2026, month: 5, day: 5, hours: 0, minutes: 0, seconds: 0 }],
  ['mmmmmm', 'June6', true, null],
  ['mmmyyyy', 'May2026', true, { year: 2026, month: 4, day: 1, hours: 0, minutes: 0, seconds: 0 }],
  ['mdhM', '1234', true, { year: 2000, month: 0, day: 2, hours: 3, minutes: 4, seconds: 0 }],
  ['hM', '99', true, { year: 2000, month: 0, day: 1, hours: 9, minutes: 9, seconds: 0 }],
  ['', '', true, { year: 2000, month: 0, day: 1, hours: 0, minutes: 0, seconds: 0 }],
  ['', 'x', true, null],
  ['m d', '1 2', false, { year: 2000, month: 0, day: 2, hours: 0, minutes: 0, seconds: 0 }],
  ['hM', '1234567', false, null],
];

describe('scand', () => {
  it.each(CASES)('mask %j on %j (strict %s)', (mask, text, strict, expected) => {
    const got = scand(mask, text, strict);
    if (expected === null) {
      expect(got).toBeNull();
    } else {
      expect(got).toMatchObject(expected);
    }
  });

  it('returns quickly when adjacent variable-width tokens cannot match', () => {
    // A regex for this mask backtracks through every way of splitting the
    // digits and took close to a minute on the render thread.
    const mask = 'hM'.repeat(15);
    const text = `${'1'.repeat(59)}x`;
    const started = performance.now();
    expect(scand(mask, text, true)).toBeNull();
    expect(scand(mask, text)).toBeNull();
    expect(performance.now() - started).toBeLessThan(50);
  });

  it('handles a very long mask without exhausting the stack', () => {
    const mask = 'h:'.repeat(20000);
    const text = '1:'.repeat(20000);
    expect(scand(mask, text, true)).not.toBeNull();
  });
});
