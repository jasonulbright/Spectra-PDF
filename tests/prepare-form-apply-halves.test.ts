import { describe, expect, it } from 'vitest';
import {
  actionsToDraft,
  appliedActionHalves,
  seedActionsDraft,
} from '../src/renderer/components/FieldActionsControl';
import { mapEngineField } from '../src/renderer/lib/forms';
import type { AuthoredAction } from '../src/renderer/lib/field-actions';

// A data-only edit in Prepare Form used to send the value half too, rebuilt
// from what the recognizer read. That cleared /DV and every value script the
// recognizer does not know. Each half now goes only when it has a pending
// edit, and the value seed carries the field's own /DV.

const uri: AuthoredAction = { trigger: 'U', kind: 'uri', uri: 'https://example.org/' } as AuthoredAction;

describe('Prepare Form apply halves', () => {
  it('a data-only edit does not send the value half', () => {
    const halves = appliedActionHalves(false, undefined, [uri]);
    expect(halves.actions).toBeNull();
    expect(halves.data).toEqual([uri]);
  });

  it('a value-only edit does not send the data half', () => {
    const draft = actionsToDraft({ validate: { min: 1 } });
    const halves = appliedActionHalves(false, draft, undefined);
    expect(halves.actions).toEqual({ validate: { min: 1 } });
    expect(halves.data).toBeUndefined();
  });

  it('a button never sends a value half', () => {
    const draft = actionsToDraft({ defaultValue: 'x' });
    expect(appliedActionHalves(true, draft, [uri]).actions).toBeNull();
  });
});

describe('Prepare Form value seed', () => {
  it('carries the field /DV so a value apply keeps it', () => {
    const draft = seedActionsDraft({ validate: { max: 9 } }, 'Smith');
    expect(draft.defaultValue).toBe('Smith');
    expect(draft.max).toBe('9');
  });

  it('seeds the /DV alone when the field has no recognized scripts', () => {
    expect(seedActionsDraft({}, 'Smith').defaultValue).toBe('Smith');
  });

  it('is the empty draft with no scripts and no /DV', () => {
    expect(seedActionsDraft({})).toEqual(actionsToDraft(null));
  });
});

describe('engine field mapping', () => {
  const base = {
    name: 'Name',
    type: 'text',
    value: '',
    read_only: false,
    required: false,
    widgets: [],
  };

  it('maps default_value to defaultValue', () => {
    expect(mapEngineField({ ...base, default_value: 'Smith' })?.defaultValue).toBe('Smith');
  });

  it('keeps an empty /DV, which is a value', () => {
    expect(mapEngineField({ ...base, default_value: '' })?.defaultValue).toBe('');
  });

  it('has no defaultValue when the engine reports none', () => {
    expect(mapEngineField(base)).not.toHaveProperty('defaultValue');
  });
});

describe('Prepare Form value members', () => {
  // The editor shows only the scripts it recognizes. A member the user did
  // not change can hold a script the editor never showed, so it is not sent.
  it('an edit to the range sends only the validate member', () => {
    const seed = seedActionsDraft({}, undefined);
    const draft = { ...seed, min: '1' };
    const halves = appliedActionHalves(false, draft, undefined, seed);
    expect(halves.members).toEqual(['validate']);
    expect(halves.actions).toEqual({ validate: { min: 1 } });
  });

  it('an edit to the default value leaves the scripts alone', () => {
    const seed = seedActionsDraft({ validate: { max: 9 } }, 'Smith');
    const draft = { ...seed, defaultValue: 'Jones' };
    expect(appliedActionHalves(false, draft, undefined, seed).members).toEqual(['defaultValue']);
  });

  it('a cleared default value is a change', () => {
    const seed = seedActionsDraft({}, 'Smith');
    const draft = { ...seed, defaultValue: '' };
    const halves = appliedActionHalves(false, draft, undefined, seed);
    expect(halves.members).toEqual(['defaultValue']);
    expect(halves.actions).toEqual({});
  });

  it('a draft equal to the document sends no value half', () => {
    const seed = seedActionsDraft({ validate: { min: 2 } }, 'x');
    const halves = appliedActionHalves(false, { ...seed }, undefined, seed);
    expect(halves.members).toEqual([]);
    expect(halves.actions).toBeNull();
  });

  it('with no seed every changed member counts from an empty field', () => {
    const draft = actionsToDraft({ validate: { min: 1 }, defaultValue: 'x' });
    expect(appliedActionHalves(false, draft, undefined).members).toEqual([
      'validate',
      'defaultValue',
    ]);
  });
});
