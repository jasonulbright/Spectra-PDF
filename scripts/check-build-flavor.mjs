import { existsSync } from 'node:fs';
import { dirname, resolve, win32 } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';

const expected = process.argv[2];
const expectedExitCode = expected === 'update-trial' ? 73 : expected === 'production' ? 74 : null;
if (expectedExitCode === null) {
  process.stderr.write('Usage: check-build-flavor.mjs production|update-trial\n');
  process.exit(2);
}

let config = {};
if (process.env.TAURI_CONFIG) {
  try {
    config = JSON.parse(process.env.TAURI_CONFIG);
  } catch {
    process.stderr.write('Cannot validate the merged Tauri configuration before bundling.\n');
    process.exit(1);
  }
}
const identifier = config.identifier ?? 'com.spectrapdf.app';
const productName = config.productName ?? 'Spectra PDF';
const installerHooks = config.bundle?.windows?.nsis?.installerHooks ?? 'nsis-hooks.nsh';
const mainBinaryName = config.mainBinaryName;
const hookName = win32.basename(installerHooks.replaceAll('/', '\\'));
const removedIdentity = config.identifier === null
  || config.productName === null
  || config.bundle === null
  || config.bundle?.windows === null
  || config.bundle?.windows?.nsis === null
  || config.bundle?.windows?.nsis?.installerHooks === null;
const productionConfig = identifier === 'com.spectrapdf.app'
  && productName === 'Spectra PDF'
  && hookName === 'nsis-hooks.nsh'
  && !removedIdentity
  && (mainBinaryName === undefined || mainBinaryName === null || mainBinaryName === 'spectrapdf');
const trialConfig = identifier === 'com.spectrapdf.update-trial'
  && productName === 'Spectra PDF Update Trial'
  && hookName === 'nsis-hooks-update-trial.nsh'
  && !removedIdentity
  && (mainBinaryName === undefined || mainBinaryName === null || mainBinaryName === 'spectrapdf');
if ((expected === 'production' && !productionConfig) || (expected === 'update-trial' && !trialConfig)) {
  process.stderr.write('Refusing to bundle mismatched app identity, NSIS hooks, and updater mode.\n');
  process.exit(1);
}

const profile = /^(true|1)$/i.test(process.env.TAURI_ENV_DEBUG ?? '') ? 'debug' : 'release';
const manifest = fileURLToPath(new URL('../src-tauri/Cargo.toml', import.meta.url));
const metadata = spawnSync('cargo', ['metadata', '--no-deps', '--format-version', '1', '--manifest-path', manifest], {
  cwd: dirname(manifest),
  encoding: 'utf8',
  windowsHide: true,
});
if (metadata.error || metadata.status !== 0) {
  process.stderr.write('Cannot ask Cargo for the configured target directory before bundling.\n');
  process.exit(1);
}
let targetRoot;
try {
  targetRoot = resolve(JSON.parse(metadata.stdout).target_directory);
} catch {
  process.stderr.write('Cargo returned invalid target directory metadata before bundling.\n');
  process.exit(1);
}
const targetTriple = process.env.TAURI_ENV_TARGET_TRIPLE;
const executable = process.platform === 'win32' ? 'spectrapdf.exe' : 'spectrapdf';
const candidates = targetTriple
  ? [resolve(targetRoot, targetTriple, profile, executable), resolve(targetRoot, profile, executable)]
  : [resolve(targetRoot, profile, executable)];
const apps = [...new Set(candidates.filter(existsSync))];
if (apps.length === 0) {
  process.stderr.write(`Cannot find the ${profile} Spectra PDF executable to check its build mode.\n`);
  process.exit(1);
}

for (const app of apps) {
  const probe = spawnSync(app, ['--spectrapdf-build-mode'], { stdio: 'ignore', windowsHide: true });
  if (probe.error || probe.status !== expectedExitCode) {
    process.stderr.write(
      `Refusing to bundle ${expected} installer settings with an executable from another build mode: ${app}\n`,
    );
    process.exit(1);
  }
}
