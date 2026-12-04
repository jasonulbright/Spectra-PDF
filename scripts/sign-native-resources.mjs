// Tauri runs beforeBuildCommand before Cargo stages the declared resources.
// Use that hook for release signing so Cargo and both containers receive the
// same signed source bytes, while the short-lived signing token stays inside
// the single Tauri build step. Developer and non-Windows builds are no-ops.
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

if (process.env.GITHUB_ACTIONS !== 'true' || process.env.SPECTRAPDF_SIGN !== '1') {
  console.log('sign-native-resources: skipped outside the release signing job');
  process.exit(0);
}

if (process.platform !== 'win32') {
  throw new Error('sign-native-resources: release signing is only supported on Windows');
}

const here = dirname(fileURLToPath(import.meta.url));
const script = join(here, 'sign-native-resources.ps1');
const result = spawnSync(
  'powershell.exe',
  ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', script],
  { cwd: join(here, '..'), env: process.env, stdio: 'inherit' },
);
if (result.error) throw result.error;
if (result.status !== 0) {
  throw new Error(`sign-native-resources: PowerShell signer exited ${result.status ?? 'without a status'}`);
}
