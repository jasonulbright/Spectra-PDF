import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

// __main__ registers generic lazy dispatchers. The authoritative method names
// live in the module-to-handler table used by those dispatchers.
const source = readFileSync(resolve(__dirname, '../../src/engine/rpc_methods.py'), 'utf8');

export const registeredEngineMethods = [
  'ping',
  ...Array.from(
    source.matchAll(/^\s{8}'([a-z_0-9]+)':\s*'[a-z_0-9]+'/gm),
    (match) => match[1],
  ),
];
