"""Release integrity, tooling and hosted validation contracts."""

from __future__ import annotations

import ast
import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import urlsplit

import pytest

import conftest


ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ("ci.yml", "release.yml")


def _git(*args: str, cwd: Path = ROOT) -> str:
    return subprocess.run(
        ["git", *args], cwd=cwd, capture_output=True, text=True, check=True
    ).stdout

#: Every capability axis a test may skip on, mapped to the command that stages
#: it on a clean runner. An axis is declared by a module-level `*_AXIS_SKIP`
#: constant in a `tests/` helper module; the discovery test below refuses an
#: axis that is not registered here, so a new axis cannot reach CI without its
#: provisioning. The zero-skip gate is what makes that mandatory: an axis with
#: nothing staging it does not skip quietly, it reds the whole run.
AXIS_PROVISIONING = {
    ("gs_axis", "PRESENT_AXIS_SKIP"):
        "powershell -ExecutionPolicy Bypass -File "
        "scripts/bundle-ghostscript.ps1",
    ("ghent_corpus", "CORPUS_AXIS_SKIP"): "python scripts/fetch-ghent-suite.py --check",
    ("processing_steps_corpus", "PROCESSING_STEPS_AXIS_SKIP"):
        "python scripts/fetch-processing-steps-suite.py --check",
    ("pdfa_conformance_corpus", "PDFA_CORPUS_AXIS_SKIP"):
        "python scripts/fetch-pdfa-corpus.py --check",
}

#: Every fetched corpus staged the same way: an actions/cache step keyed on
#: the fetch SCRIPT (which is where the archive digests are pinned), a fetch
#: guarded by the cache miss, and an unconditional `--check`. One table so a
#: new corpus cannot arrive with half the pattern.
CACHED_CORPORA = (
    ("ghent-cache", "ghent-corpus", "scripts/fetch-ghent-suite.py"),
    ("processing-steps-cache", "processing-steps-corpus",
     "scripts/fetch-processing-steps-suite.py"),
    ("pdfa-corpus-cache", "pdfa-corpus", "scripts/fetch-pdfa-corpus.py"),
)


#: Vendored runtimes fetched as one large pinned archive rather than as a
#: corpus: the workflow caches the archive itself and the bundle script does
#: the verifying. Keyed on the bundle SCRIPT because that file carries both the
#: version and the SHA-256. Same shape as CACHED_CORPORA, different unit — a
#: runtime has no `--check`, its notice gate runs inside the script.
CACHED_RUNTIME_ARCHIVES = (
    ("libreoffice-msi", ".lo-msi-cache", "scripts/bundle-libreoffice.ps1",
     "SPECTRAPDF_LO_MSI_CACHE"),
)


def _axis_constants() -> set[tuple[str, str]]:
    """Every `*_AXIS_SKIP` constant defined by a tests/ helper module."""
    found: set[tuple[str, str]] = set()
    for path in sorted((ROOT / "tests").glob("*.py")):
        if path.name.startswith("test_"):
            continue
        tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
        for node in tree.body:
            targets = (
                node.targets
                if isinstance(node, ast.Assign)
                else [node.target] if isinstance(node, ast.AnnAssign)
                else []
            )
            for target in targets:
                if isinstance(target, ast.Name) and target.id.endswith("AXIS_SKIP"):
                    found.add((path.stem, target.id))
    return found


def test_the_release_trigger_ignores_non_version_tags() -> None:
    """A tag filter of "v*" also matches non-release tags (the vendor cache
    tag), which starts a release run against a tag carrying no version."""
    text = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    tags = text.index("    tags:\n")
    block = text[tags : text.index("\npermissions:", tags)]
    patterns = [
        line.split("- ", 1)[1].strip().strip('"\'')
        for line in block.splitlines()
        if line.strip().startswith("- ")
    ]
    assert patterns == ["v[0-9]*"]






def test_every_skip_axis_is_registered_with_its_provisioning() -> None:
    assert _axis_constants() == set(AXIS_PROVISIONING)




@pytest.mark.parametrize("workflow", ["release.yml"])
@pytest.mark.parametrize("cache_id,path,script,env_var", CACHED_RUNTIME_ARCHIVES)
def test_each_cached_runtime_archive_precedes_every_use_of_its_script(
    workflow: str, cache_id: str, path: str, script: str, env_var: str
) -> None:
    """Every invocation of the bundle script gets the cache, not just the first.

    Release packaging caches the pinned archive before staging its payload.
    """
    text = (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8")
    assert f"hashFiles('{script}')" in text
    assert f"path: {path}" in text

    runs = [i for i in range(len(text)) if text.startswith(f"-File {script}", i)]
    assert runs, f"{workflow} never runs {script}"
    caches = [i for i in range(len(text)) if text.startswith(f"id: {cache_id}", i)]
    envs = [i for i in range(len(text)) if text.startswith(f"{env_var}: {path}", i)]
    assert len(caches) == len(runs)
    assert len(envs) == len(runs)
    for cache, run, env in zip(caches, runs, envs):
        assert cache < run < env


def test_the_libreoffice_download_falls_back_across_tdf_hosts() -> None:
    """A named mirror leads; the redirector is one host and can be down whole.

    A redirector outage failed a release publish and a CI run inside one hour
    while the named osuosl mirror kept serving, so the order below is the
    contract: named host first, redirector second, archive last. Trust does not
    rest on any of them: the pinned checksum is verified before extraction.
    """
    text = (ROOT / "scripts" / "bundle-libreoffice.ps1").read_text(encoding="utf-8")
    hosts = (
        "ftp.osuosl.org/pub/tdf/libreoffice/stable/",
        "download.documentfoundation.org/libreoffice/stable/",
        "downloadarchive.documentfoundation.org/libreoffice/old/",
    )
    positions = []
    for host in hosts:
        assert host in text
        positions.append(text.index(f"https://{host}"))
    assert positions == sorted(positions), (
        "the download sources must be ordered: " + ", ".join(hosts)
    )
    assert '$ExpectedSha256 = "F15BA07BFCB0186986CF3171063506F5D207C11F8CC051BA0D135209E9E915F9"' in text
    # The verify gates extraction regardless of which source or cache answered.
    assert text.index("Test-PinnedMsi $Msi") < text.index("msiexec.exe")


REDO_VERIFIER_STEP = "Check out the verifier tooling from the workflow's revision"
REDO_REGIME_STEP = "Select the engine payload verification regime from the tag's tree"
REDO_LEGACY_ENGINE_STEP = (
    "Engine payload matches the tag's engine tree (legacy, pre-manifest tag)"
)
ENGINE_MANIFEST = "src/engine/PAYLOAD-MANIFEST.tsv"


def test_the_redo_publisher_takes_product_bytes_from_the_tag() -> None:
    """The redo workflow may overlay download tooling and nothing else.

    It exists so a dead pinned vendor host can be routed around without moving
    or re-cutting a tag. That is only sound while the ONLY file it takes from
    main is the vendor download script, whose archive SHA-256 is pinned inside
    it: any other overlaid file would publish, under the tag's version, code
    the tag does not contain.
    """
    text = (ROOT / ".github" / "workflows" / "release-redo.yml").read_text(encoding="utf-8")
    assert "ref: refs/tags/${{ inputs.tag }}" in text
    overlays = [
        line.strip()
        for line in text.splitlines()
        if "git checkout origin/main --" in line
    ]
    # One overlay per build job, each its own platform's download script.
    assert overlays == [
        "git checkout origin/main -- scripts/bundle-libreoffice.sh",
        "git checkout origin/main -- scripts/bundle-libreoffice.ps1",
    ]
    for job, script in (("linux", "bundle-libreoffice.sh"), ("release", "bundle-libreoffice.ps1")):
        job_text = "\n".join(t for _n, t in _job_steps("release-redo.yml", job))
        assert job_text.count("git checkout origin/main --") == 1, job
        assert f"git checkout origin/main -- scripts/{script}" in job_text, job
    assert "permissions:\n  contents: write" in text
    # The publish steps address the dispatched tag, never a ref the run is on.
    assert "github.ref_name" not in text
    # Verifier tooling is the one other source, checked out beside the tag
    # from the revision the workflow runs at, and it is read, never bundled.
    verifier = dict(_job_steps("release-redo.yml", "release"))[REDO_VERIFIER_STEP]
    assert "ref: ${{ github.sha }}" in verifier
    assert "path: verifier" in verifier
    # Scripts and the Rust test sources only: the draft verifier compiles the
    # updater manifest check into the TAG's package, so the plugin version the
    # tag's binary pins is the one that parses the manifest.
    assert "sparse-checkout: |\n            scripts\n            src-tauri/tests\n" in verifier
    assert "verifier" not in (ROOT / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8")


#: The publishers: (workflow, job) pairs whose last step verifies the
#: publication hold. Both must carry the same gates in the same order.
PUBLISHER_JOBS = (("release.yml", "release"), ("release-redo.yml", "release"))

#: Authenticode signing. The bundler invokes the sign script for every binary
#: it produces, so the app executable is signed before NSIS packs it, the
#: installer after, and the portable zip carries the executable the installer
#: staged. Everything below holds the pipeline that makes that true.
SIGN_SCRIPT = "scripts/sign-windows.ps1"
SIGN_TOOLS_SCRIPT = "scripts/install-signing-tools.ps1"
#: The directory the sign script writes its own log to, under RUNNER_TEMP.
#: Fixed, because the workflows print its contents after the build step.
SIGN_LOG_DIR = "sign-windows"
SIGN_LOG_STEP = "Print the signing logs"
SIGNATURE_GATE_STEP = "Verify the Authenticode signatures on the built artifacts"
SIGNING_TOOLS_STEP = "Install the Artifact Signing client tools"
AZURE_LOGIN_STEP = "Azure login (federated, no secret)"
TOKEN_CACHE_STEP = "Cache a signing-service token"
#: The audience the signing dlib requests. The login caches the management
#: resource, not this one, so a token for it is minted explicitly.
SIGNING_TOKEN_SCOPE = "https://codesigning.azure.net/.default"
SIGNING_ENVIRONMENT = "release"
#: The portable zip's updater signature: signed after the zip is final,
#: verified at once, carried into latest.json, and verified again from the
#: draft's bytes by the draft verifier.
PORTABLE_UPDATER_SIGN_STEP = "Sign the portable zip for the updater"
PORTABLE_UPDATER_VERIFY_STEP = "Verify the portable zip's updater signature"
PORTABLE_UPDATER_ENTRY_STEP = "Upload latest.json with the portable updater entry"
PORTABLE_UPDATER_ENTRY_SCRIPT = "scripts/add-portable-updater-entry.ps1"
MINISIGN_VERIFIER = "scripts/verify_minisign.py"

#: Every gate that runs against the built and uploaded assets, in the order
#: the job runs them. All of them precede the draft hold. The redo carries
#: one more: the legacy engine gate for a tag that predates the manifest.
RELEASE_VERIFICATION_STEPS = {
    "release.yml": (
        "Verify the portable tree against the installer's staging",
        "Portable payload notice map covers every declared resource",
        SIGNATURE_GATE_STEP,
        PORTABLE_UPDATER_VERIFY_STEP,
        "Engine payload manifest is current",
        "Engine payload matches its manifest",
        "Shipped renderer carries no test harness",
        "Verify the draft's assets and updater manifest",
    ),
    "release-redo.yml": (
        "Verify the portable tree against the installer's staging",
        "Portable payload notice map covers every declared resource",
        SIGNATURE_GATE_STEP,
        PORTABLE_UPDATER_VERIFY_STEP,
        "Engine payload manifest is current",
        "Engine payload matches its manifest",
        REDO_LEGACY_ENGINE_STEP,
        "Shipped renderer carries no test harness",
        "Verify the draft's assets and updater manifest",
    ),
}

#: The payload gates: step name and the exact command, so a workflow cannot
#: keep the name and drop the run. release.yml runs the checkout's own copy
#: (mirrored in scripts/ci-parity-gates.sh); the redo runs the WORKFLOW's copy
#: from `verifier/` against the tag checkout, because the tag may predate the
#: script.
RELEASE_PAYLOAD_GATES = {
    "release.yml": (
        ("Engine payload manifest is current",
         "python scripts/gen-engine-payload-manifest.py --check"),
        ("Engine payload matches its manifest", "python scripts/check-engine-payload.py"),
        ("Shipped renderer carries no test harness",
         "python scripts/check-release-bundle.py"),
    ),
    "release-redo.yml": (
        ("Engine payload manifest is current",
         "python verifier/scripts/gen-engine-payload-manifest.py --root . --check"),
        ("Engine payload matches its manifest",
         "python verifier/scripts/check-engine-payload.py --root ."),
        (REDO_LEGACY_ENGINE_STEP,
         "python verifier/scripts/check-engine-payload.py --root . --legacy-rev HEAD"),
        ("Shipped renderer carries no test harness",
         'python verifier/scripts/check-release-bundle.py "$GITHUB_WORKSPACE/dist/renderer"'),
    ),
}

RELEASE_DRAFT_STEP = "Build, sign, and upload to a draft release"
RELEASE_DRAFT_HOLD_STEP = "Keep the verified candidate as a draft for lab migration testing"
RELEASE_VERIFY_DRAFT_STEP = "Verify the draft's assets and updater manifest"
DRAFT_VERIFIER = "scripts/verify-release-draft.ps1"


def _job_steps(workflow: str, job: str) -> list[tuple[str, str]]:
    """(name, text) of each step of `job`, in file order.

    The workflows are read as text, not YAML: the release verifier installs
    only pytest beside the shipped requirement set, which carries no YAML
    parser, and the step layout is the two-space convention every workflow
    in this repository follows.
    """
    lines = (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8").splitlines()
    start = lines.index(f"  {job}:")
    body: list[str] = []
    for line in lines[start + 1:]:
        if line and not line.startswith(" "):
            break
        if line.startswith("  ") and not line.startswith("   "):
            break
        body.append(line)
    steps_at = body.index("    steps:")
    steps: list[list[str]] = []
    for line in body[steps_at + 1:]:
        if line.startswith("      - "):
            steps.append([line])
        elif steps:
            steps[-1].append(line)
    named: list[tuple[str, str]] = []
    for step in steps:
        text = "\n".join(step)
        names = [
            line.split("name:", 1)[1].strip()
            for line in step
            if line.startswith("      - name:") or line.startswith("        name:")
        ]
        named.append((names[0] if names else "", text))
    return named


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_the_draft_hold_is_last_and_every_verification_precedes_it(
    workflow: str, job: str
) -> None:
    """Assets are built and uploaded to a DRAFT; the workflow keeps that hold.

    All asset and signature gates run before the draft hold. A failed gate
    leaves a draft that users and the updater cannot download.
    """
    steps = _job_steps(workflow, job)
    names = [name for name, _ in steps]
    assert names[-1] == RELEASE_DRAFT_HOLD_STEP
    hold = len(names) - 1
    draft = names.index(RELEASE_DRAFT_STEP)
    for gate in RELEASE_VERIFICATION_STEPS[workflow]:
        assert draft < names.index(gate) < hold, (workflow, gate)
    uploads = [i for i, name in enumerate(names) if name.startswith("Upload ")]
    assert uploads, workflow
    # Every upload lands before the read-back verification of the draft.
    verify = names.index(RELEASE_VERIFY_DRAFT_STEP)
    assert max(uploads) < verify
    assert all(draft < i for i in uploads)
    # The read-back is a download-and-hash of every uploaded asset and must be
    # the last gate before the draft hold.
    assert verify == hold - 1
    text = dict(steps)[RELEASE_VERIFY_DRAFT_STEP]
    assert DRAFT_VERIFIER in text and "-ReleaseId $env:RELEASE_ID" in text


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_every_publisher_signs_and_carries_the_portable_updater_entry(
    workflow: str, job: str
) -> None:
    """The portable zip is signed after its Authenticode gate, its signature
    is checked against the shipped key before any upload, the entry is added
    after the Linux entry, and the draft verifier expects it."""
    steps = _job_steps(workflow, job)
    names = [name for name, _ in steps]
    text = dict(steps)
    prefix = "verifier/" if workflow == "release-redo.yml" else ""
    sign = names.index(PORTABLE_UPDATER_SIGN_STEP)
    verify = names.index(PORTABLE_UPDATER_VERIFY_STEP)
    entry = names.index(PORTABLE_UPDATER_ENTRY_STEP)
    assert names.index(SIGNATURE_GATE_STEP) < sign < verify
    assert verify < names.index("Upload the portable zip to the draft")
    assert names.index("Upload latest.json with the Linux updater entry") < entry
    assert entry < names.index(RELEASE_VERIFY_DRAFT_STEP)
    assert "secrets.TAURI_SIGNING_PRIVATE_KEY" in text[PORTABLE_UPDATER_SIGN_STEP]
    assert "npx tauri signer sign --password= " in text[PORTABLE_UPDATER_SIGN_STEP]
    assert "TAURI_SIGNING_PRIVATE_KEY_PASSWORD" not in text[PORTABLE_UPDATER_SIGN_STEP]
    assert f"python -I {prefix}{MINISIGN_VERIFIER} --public-key-from-conf src-tauri/tauri.conf.json" in text[PORTABLE_UPDATER_VERIFY_STEP]
    assert "--expect-file $zips[0].Name" in text[PORTABLE_UPDATER_VERIFY_STEP]
    assert f"-File {prefix}{PORTABLE_UPDATER_ENTRY_SCRIPT} " in text[PORTABLE_UPDATER_ENTRY_STEP]
    assert "if:" not in text[PORTABLE_UPDATER_ENTRY_STEP]
    assert " -ExpectPortableEntry " in text[RELEASE_VERIFY_DRAFT_STEP]
    # The .sig never becomes a release asset.
    for name, body in steps:
        if name.startswith("Upload ") and name != PORTABLE_UPDATER_ENTRY_STEP:
            assert ".zip.sig" not in body, (workflow, name)


def test_the_updater_key_gate_is_mirrored_locally() -> None:
    text = (ROOT / "scripts" / "ci-parity-gates.sh").read_text(encoding="utf-8")
    assert f"{MINISIGN_VERIFIER} --public-key-from-conf src-tauri/tauri.conf.json --key-only" in text


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_installed_update_artifacts_use_the_tag_release_schema(workflow: str, job: str) -> None:
    steps = dict(_job_steps(workflow, job))
    inventory = "Configure the installed update inventory"
    draft = next(name for name in steps if "tauri-apps/tauri-action@" in steps[name])
    sign = "Sign and verify the installed update uninstaller"
    upload = "Upload the portable zip to the draft"
    checksum = "Upload SHA-256 checksums to the draft"
    names = list(steps)
    assert names.index(inventory) < names.index(draft)
    assert "-File scripts/build-portable-zip.ps1 -WriteInstalledUpdateConfig" in steps[inventory]
    assert "--config src-tauri/target/installed-update/tauri.conf.json" in steps[draft]
    assert names.index(PORTABLE_UPDATER_VERIFY_STEP) < names.index(sign) < names.index(upload)
    assert names.index(upload) < names.index(PORTABLE_UPDATER_ENTRY_STEP) < names.index(RELEASE_VERIFY_DRAFT_STEP)
    assert "--expect-file $uninstaller.Name" in steps[sign]
    assert "npx tauri signer sign --password= $uninstaller.FullName" in steps[sign]
    assert "spectrapdf-$version-uninstall.exe" in steps[upload]
    assert "spectrapdf-$version-uninstall.exe" in steps[checksum]
    assert "-IncludeInstalledUpdateArtifacts" in steps[PORTABLE_UPDATER_ENTRY_STEP]
    assert "-ExpectInstalledUpdateArtifacts" in steps[RELEASE_VERIFY_DRAFT_STEP]
    if workflow == "release-redo.yml":
        regime = steps["Select the installed update asset regime from the tag's tree"]
        assert "git grep -q -F -e '-ExpectInstalledUpdateArtifacts' HEAD -- .github/workflows/release.yml" in regime
        assert "if: steps.installed-update-regime.outputs.enabled == 'true'" in steps[inventory]
        assert "steps.installed-update-regime.outputs.enabled == 'true' && '--config " in steps[draft]
        assert "if: steps.installed-update-regime.outputs.enabled == 'true'" in steps[sign]
        for name in (upload, checksum):
            assert "if ($env:STAGED_UPDATE -ceq 'true')" in steps[name]


def test_the_draft_verifier_hashes_the_bytes_github_holds() -> None:
    text = (ROOT / DRAFT_VERIFIER).read_text(encoding="utf-8")
    assert "is already public before verification" in text
    download = text.index('"https://api.github.com/repos/$Repo/releases/assets/$($asset.id)"')
    assert "curl.exe --fail" in text[download:download + 400]
    assert '-H "Accept: application/octet-stream"' in text
    # The hash under comparison is the DOWNLOADED file's, and it is compared
    # against the local build, the downloaded checksum file, and the manifest.
    hashed = text.index("(Get-Sha256 $target)")
    assert download < hashed
    assert "uploaded bytes differ from the built file" in text[hashed:]
    assert "SHA256SUMS.txt is wrong for" in text[hashed:]
    assert "latest.json signature is not the $($want.artifact)'s .sig" in text[hashed:]
    assert 'artifact = "uploaded installer"' in text[hashed:]
    # Never a PowerShell redirection of a native command: it re-encodes bytes.
    assert re.search(r"gh api[^\n]*>\s*\$", text) is None


UPDATER_MANIFEST_TEST = "src-tauri/tests/updater_manifest.rs"
#: The prefix of the integration-test target the draft verifier stages its
#: own copy of UPDATER_MANIFEST_TEST under (`verifier_<16 hex>_updater_manifest`,
#: fresh per run), in whichever package it verifies. Reserved to the verifier:
#: a product revision never commits a file under this prefix, and the verifier
#: refuses a package whose manifest names one, so a tag can never supply the
#: logic that judges its manifest -- and, the name being unpredictable, can
#: never declare a `[[test]]` that claims it.
VERIFIER_TEST_PREFIX = "verifier_"
VERIFIER_TEST_IGNORE = f"src-tauri/tests/{VERIFIER_TEST_PREFIX}*"


def test_the_draft_verifier_parses_the_manifest_with_the_updaters_deserializer() -> None:
    """The manifest's final reader applies the rules of the updater plugin
    that every copy released before automatic updates reads it with.

    The verifier stages this source into the package of whichever tag it
    verifies, including tags whose graph holds no updater plugin, so the
    source names no crate beyond the standard library and `serde_json`.
    """
    text = (ROOT / DRAFT_VERIFIER).read_text(encoding="utf-8")
    assert '"test", "--manifest-path", $packageManifest, "--test", $verifierTest' in text
    assert f'$verifierPrefix = "{VERIFIER_TEST_PREFIX}"' in text
    assert '$verifierTest = "${verifierPrefix}${nonce}_updater_manifest"' in text
    assert '$verifierFunction = "verifies_the_manifest_named_by_the_environment"' in text
    assert '"--test", $verifierTest, "--",\n        "--exact", $verifierFunction, "--test-threads=1"' in text
    rust = (ROOT / UPDATER_MANIFEST_TEST).read_text(encoding="utf-8")
    assert "tauri_plugin_updater" not in rust
    uses = re.findall(r"^use ([A-Za-z_][A-Za-z0-9_]*)::", rust, re.M)
    assert uses and set(uses) <= {"std", "serde_json"}, uses
    assert "serde_json::from_str(manifest)" in rust
    assert "the updater's deserializer refuses latest.json" in rust
    for env_var in (
        "SPECTRAPDF_UPDATER_MANIFEST", "SPECTRAPDF_UPDATER_VERSION",
        "SPECTRAPDF_UPDATER_NOTES_FILE", "SPECTRAPDF_UPDATER_PLATFORMS",
        "SPECTRAPDF_UPDATER_URL", "SPECTRAPDF_UPDATER_SIGNATURE_FILE",
    ):
        assert f'"{env_var}"' in rust, env_var
        assert f"$env:{env_var} = " in text, env_var


def test_the_draft_verifier_never_selects_its_logic_from_the_verified_package() -> None:
    """Verifier code is staged from the verifier's revision on every run.

    The redo runs the script from `verifier/` against a TAG's package. An
    existence check on the package's tests/ would let a tag's own stale or
    accepting `updater_manifest.rs` stand in for the current verifier. The
    script therefore copies its sibling source under a fresh name in the
    reserved prefix unconditionally, hashes the staged bytes against the
    source, proves through cargo's own resolution that the target of that
    name IS the staged file, runs exactly that target, checks the path cargo
    reports having run, and removes the file after.
    """
    text = (ROOT / DRAFT_VERIFIER).read_text(encoding="utf-8")
    staging = text[text.index('$verifierPrefix = "'):]
    assert "RandomNumberGenerator]::GetBytes(8)" in staging
    assert "Copy-Item -LiteralPath $testSource -Destination $testTarget -Force" in staging
    # No presence test guards the copy: the only Test-Path in the staging
    # block is the one that requires the verifier's own source to exist.
    assert staging.count("Test-Path") == 1
    assert "if (-not (Test-Path -LiteralPath $testSource))" in staging
    copy = staging.index("Copy-Item")
    assert "$stagedSha = Get-Sha256 $testTarget" in staging[copy:]
    assert "is not the verifier's source" in staging[copy:]
    # The resolution proof sits between the hash and the run.
    metadata = staging.index("cargo metadata --no-deps --format-version 1 --manifest-path $packageManifest", copy)
    run = staging.index('Invoke-CargoTest (Join-Path $Downloads "cargo-test.local")', metadata)
    proof = staging[metadata:run]
    assert "Test-OrdinalEqual ([string]$_.name) $verifierTest" in proof
    assert "not the staged $stagedPath" in proof
    assert "autotests\\s*=\\s*false" in staging[copy:metadata]
    assert "under the reserved '$verifierPrefix' prefix" in staging[copy:run]
    assert r"'^\s*Running\s+(\S.*?\.rs)\s*\('" in text
    # The parse never sees terminal styling: colour is off in the child's
    # environment and on its command line, and both streams are stripped.
    assert '$startInfo.Environment["CARGO_TERM_COLOR"] = "never"' in text
    assert '$startInfo.ArgumentList.Add("--color")' in text
    assert "$stdoutText = Remove-AnsiEscapes" in text
    assert "$stderrText = Remove-AnsiEscapes" in text
    assert "not the staged verifier $stagedPath" in text
    assert "Test-CargoRanTheStagedVerifier $run.StdErr" in staging[run:]
    assert "Remove-Item -LiteralPath $testTarget" in staging[run:]
    # The package's conventionally named test is never named as a target.
    assert "--test updater_manifest" not in text


def test_the_verifier_test_target_prefix_is_reserved() -> None:
    """No product revision may commit a file under the verifier's prefix.

    The verifier refuses a package whose manifest or tests/ carries any
    target under the prefix, so a tracked file there is a contract breach
    that would fail every release, not a product test. The working tree is
    excluded by .gitignore for the same reason.
    """
    tracked = _git("ls-files", "--", "src-tauri/tests").split()
    assert not [
        path for path in tracked
        if path.removeprefix("src-tauri/tests/").startswith(VERIFIER_TEST_PREFIX)
    ]
    assert VERIFIER_TEST_IGNORE in (ROOT / ".gitignore").read_text(encoding="utf-8").splitlines()
    for staged in (
        f"src-tauri/tests/{VERIFIER_TEST_PREFIX}0123456789abcdef_updater_manifest.rs",
        f"src-tauri/tests/{VERIFIER_TEST_PREFIX}updater_manifest.rs",
    ):
        ignored = subprocess.run(
            ["git", "check-ignore", "-q", staged], cwd=ROOT, capture_output=True,
        )
        assert ignored.returncode == 0, staged


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_every_publisher_runs_the_verifier_target(workflow: str, job: str) -> None:
    """Both publishers run the draft verifier, which runs the reserved target.

    The ordinary release runs the checkout's own script; the redo runs the
    workflow revision's from `verifier/`. Either way the manifest is judged
    by the staged verifier target, after every upload and before the publish
    (test_the_publish_step_is_last_and_every_verification_precedes_it holds
    the order).
    """
    steps = dict(_job_steps(workflow, job))
    verify = steps[RELEASE_VERIFY_DRAFT_STEP]
    expected = "verifier/" + DRAFT_VERIFIER if workflow == "release-redo.yml" else DRAFT_VERIFIER
    assert f"-File {expected} " in verify, (workflow, verify)
    # The redo's sparse checkout must deliver the verifier's Rust source.
    if workflow == "release-redo.yml":
        checkout = steps[REDO_VERIFIER_STEP]
        assert "src-tauri/tests" in checkout
    # No workflow step runs the target directly: the script is the only
    # caller, so the staging and hash check cannot be bypassed.
    for name, text in steps.items():
        assert f"--test {VERIFIER_TEST_PREFIX}" not in text, (workflow, name)


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_the_rust_toolchain_precedes_the_draft_verifier(workflow: str, job: str) -> None:
    steps = _job_steps(workflow, job)
    names = [name for name, _ in steps]
    toolchain = [i for i, (_n, t) in enumerate(steps) if "dtolnay/rust-toolchain@stable" in t]
    assert toolchain and max(toolchain) < names.index(RELEASE_VERIFY_DRAFT_STEP), (workflow, job)


#: The first job of each publisher, where a published tag is refused before
#: any build starts.
FIRST_JOBS = (("release.yml", "verify"), ("release-redo.yml", "regime"))
REFUSE_PUBLISHED_STEP = "Refuse a tag that already has a published release"


@pytest.mark.parametrize("workflow,job", FIRST_JOBS)
def test_a_tag_with_a_published_release_is_refused_before_any_build(workflow: str, job: str) -> None:
    steps = _job_steps(workflow, job)
    names = [name for name, _ in steps]
    assert REFUSE_PUBLISHED_STEP in names, (workflow, job)
    text = dict(steps)[REFUSE_PUBLISHED_STEP]
    # The tags endpoint lists published releases only, so a draft is a 404 and
    # passes. Any other failure to read it refuses too: an unreadable list is
    # never taken as "no release".
    assert "releases/tags/$TAG" in text
    assert "HTTP 404" in text
    assert text.count("exit 1") == 2
    # The refusal sits in the first job, and the Linux build waits for that job
    # directly, so a refused tag builds nothing. The publisher job needs the
    # Linux jobs, and so needs the first job through them.
    release_text = (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8")
    assert release_text.index(REFUSE_PUBLISHED_STEP) < release_text.index("tauri-apps/tauri-action@v1")
    lines = release_text.splitlines()
    linux_at = lines.index("  linux:")
    linux_head = "\n".join(lines[linux_at + 1: linux_at + 8])
    assert f"    needs: {job}" in linux_head, (workflow, "the Linux build must need " + job)
    release_at = lines.index("  release:")
    release_head = "\n".join(lines[release_at + 1: release_at + 8])
    assert "linux," in release_head or "linux]" in release_head, workflow


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_the_release_remains_a_draft_after_all_release_gates(workflow: str, job: str) -> None:
    steps = dict(_job_steps(workflow, job))
    draft = steps[RELEASE_DRAFT_STEP]
    assert "uses: tauri-apps/tauri-action@v1" in draft
    assert "releaseDraft: true" in draft
    assert "id: draft" in draft
    hold = steps[RELEASE_DRAFT_HOLD_STEP]
    assert "-not $release.draft" in hold
    # No step undrafts, and no upload addresses a release by tag: a
    # draft has no tag ref, so a tag-addressed upload could land on a public
    # release for the same tag.
    for name, text in steps.items():
        assert "draft=false" not in text, (workflow, name)
        assert "--method PATCH" not in text, (workflow, name)
        if name.startswith("Upload "):
            assert "steps.draft.outputs.releaseId" in text, (workflow, name)
            assert "gh release upload" not in text, (workflow, name)
    verify = steps[RELEASE_VERIFY_DRAFT_STEP]
    assert "steps.draft.outputs.releaseId" in verify
    assert "steps.draft.outputs.releaseId" in hold


@pytest.mark.parametrize(
    "workflow,job,name,command",
    [(w, j, n, c) for w, j in PUBLISHER_JOBS for n, c in RELEASE_PAYLOAD_GATES[w]],
)
def test_both_payload_gates_run_in_every_publisher(
    workflow: str, job: str, name: str, command: str
) -> None:
    steps = dict(_job_steps(workflow, job))
    assert f"run: {command}" in steps[name], (workflow, name)


def test_the_payload_gates_are_mirrored_locally() -> None:
    text = (ROOT / "scripts" / "ci-parity-gates.sh").read_text(encoding="utf-8")
    for _name, command in RELEASE_PAYLOAD_GATES["release.yml"]:
        assert command.removeprefix("python ") in text
    assert "build-portable-zip.ps1 -CheckMap" in text


LIVE_CLI_ENV = "SPECTRAPDF_REQUIRE_LIVE_CLI"
LIVE_CLI_STEP = "Live CLI tests against the provisioned runtime"
#: The Rust tests that carry the live guard -- they refuse to skip under the
#: live env, whether they launch the product binary or drive the engine worker
#: -- run as one command. `test_every_guarded_rust_test_runs_in_the_provisioned_step`
#: derives the same list from the test sources, so a guarded test that no gate
#: runs cannot land.
LIVE_CLI_TESTS = ("cli_bytecode", "cli_run_action", "engine_workers", "health_worker")
LIVE_CLI_COMMAND = "cargo test " + " ".join(f"--test {name}" for name in LIVE_CLI_TESTS)




def test_every_guarded_rust_test_runs_in_the_provisioned_step() -> None:
    """A Rust test that names the live env carries the guard that turns its
    skip into a failure, and the guard binds only where a step sets the env.
    Every guarded integration test, whether it launches the CLI or not, is in
    the command the provisioned steps run. A guarded unit test could never be
    named by that command, so none may exist."""
    tests = ROOT / "src-tauri" / "tests"
    declared = [
        path.stem if path.name != "main.rs" else path.parent.name
        for path in [*tests.glob("*.rs"), *tests.glob("*/main.rs")]
        if LIVE_CLI_ENV in path.read_text(encoding="utf-8")
    ]
    assert sorted(declared) == sorted(LIVE_CLI_TESTS)
    units = [
        path.relative_to(ROOT).as_posix()
        for path in (ROOT / "src-tauri" / "src").rglob("*.rs")
        if LIVE_CLI_ENV in path.read_text(encoding="utf-8")
    ]
    assert units == []




# ── Toolchain parity: what runs here is what CI installs ──────────────────
#
# CI installs the newest stable Rust, the `.python-version` pin and the newest
# release of the `.node-version` major on every run. The local parity run
# checks this machine against the same sources before any gate uses a
# toolchain, and these pins hold the workflows to those sources.

TOOLCHAIN_CHECK = "scripts/check-toolchains.py"
TOOLCHAINS = ("rust", "python", "node")
EMBED_SCRIPT = "scripts/setup-python-embed.ps1"


_TOOLCHAIN_MODULE: list = []


def _toolchains():
    """The checker, loaded once from its script path (it is not a package)."""
    if not _TOOLCHAIN_MODULE:
        import importlib.util

        spec = importlib.util.spec_from_file_location("check_toolchains", ROOT / TOOLCHAIN_CHECK)
        module = importlib.util.module_from_spec(spec)
        assert spec.loader is not None
        sys.modules[spec.name] = module
        spec.loader.exec_module(module)
        _TOOLCHAIN_MODULE.append(module)
    return _TOOLCHAIN_MODULE[0]


def _workflow_steps() -> list[tuple[str, str]]:
    """(workflow, step text) for every step of every job in every workflow."""
    found = []
    for path in sorted((ROOT / ".github" / "workflows").glob("*.yml")):
        lines = path.read_text(encoding="utf-8").splitlines()
        jobs = lines.index("jobs:")
        for line in lines[jobs + 1:]:
            job = re.fullmatch(r"  ([A-Za-z][\w-]*):", line)
            if job:
                found += [(path.name, text) for _name, text in _job_steps(path.name, job[1])]
    return found




def test_every_rust_toolchain_step_installs_stable() -> None:
    """The Rust check compares this machine with the newest stable. A pinned
    toolchain in a workflow or a toolchain file makes that the wrong target,
    and this pin fails until the check changes with it."""
    steps = [(w, t) for w, t in _workflow_steps() if "rust-toolchain" in t]
    assert steps
    for workflow, text in steps:
        assert re.search(r"uses: dtolnay/rust-toolchain@stable$", text, re.M), (workflow, text)
        assert "toolchain:" not in text, (workflow, text)
    for path in (ROOT / ".github" / "workflows").glob("*.yml"):
        text = path.read_text(encoding="utf-8")
        assert "RUSTUP_TOOLCHAIN" not in text, path.name
        assert not re.search(r"rustup (?:default|override|toolchain install)", text), path.name
    assert _git(
        "ls-files", "--", "rust-toolchain", "rust-toolchain.toml",
        "src-tauri/rust-toolchain", "src-tauri/rust-toolchain.toml",
    ) == ""


def test_every_setup_python_and_setup_node_step_reads_the_one_pin() -> None:
    """One source per toolchain: `.python-version`, which the shipped runtime
    also reads, and `.node-version` with check-latest. The redo builds a tag
    that may predate the file, so it reads the workflow revision's copy from
    `verifier/`, a cone checkout that always carries the root files."""
    python = [(w, t) for w, t in _workflow_steps() if "uses: actions/setup-python@" in t]
    node = [(w, t) for w, t in _workflow_steps() if "uses: actions/setup-node@" in t]
    assert python and node
    for workflow, text in python:
        assert re.search(r"^\s+python-version-file: \.python-version$", text, re.M), workflow
    for workflow, text in node:
        pin = "verifier/.node-version" if workflow == "release-redo.yml" else ".node-version"
        assert re.search(rf"^\s+node-version-file: {re.escape(pin)}$", text, re.M), workflow
        assert re.search(r"^\s+check-latest: true$", text, re.M), workflow
    redo = _job_steps("release-redo.yml", "release")
    names = [name for name, _ in redo]
    verifier = names.index(REDO_VERIFIER_STEP)
    assert "sparse-checkout-cone-mode" not in dict(redo)[REDO_VERIFIER_STEP]
    assert verifier < min(i for i, (_n, t) in enumerate(redo) if "setup-node@" in t)
    embed = (ROOT / EMBED_SCRIPT).read_text(encoding="utf-8-sig")
    assert 'Join-Path $PSScriptRoot "..\\.python-version"' in embed
    assert not re.search(r"\$PythonVersion\s*=\s*[\"']\d", embed)


def test_no_workflow_names_a_node_or_python_version() -> None:
    literal = re.compile(
        r"^\s+(?:node|python)-version:"
        r"|\b(?:nvm|fnm|volta|pyenv|uv python) (?:install|use|pin)\b"
        r"|\b(?:choco|winget|scoop) install\b[^\n]*\b(?:node|python)"
        r"|\bpy -\d|\bpython\d\.\d",
        re.M | re.I,
    )
    for path in (ROOT / ".github" / "workflows").glob("*.yml"):
        hits = literal.findall(path.read_text(encoding="utf-8"))
        assert not hits, (path.name, hits)


def test_the_pins_are_exact_and_the_notice_names_the_shipped_python() -> None:
    python = (ROOT / ".python-version").read_text(encoding="utf-8").split()
    node = (ROOT / ".node-version").read_text(encoding="utf-8").split()
    assert len(python) == 1 and re.fullmatch(r"\d+\.\d+\.\d+", python[0])
    assert len(node) == 1 and re.fullmatch(r"\d+", node[0])
    notices = (ROOT / "THIRD-PARTY-LICENSES.md").read_text(encoding="utf-8")
    assert re.findall(r"\*\*CPython (\S+)\*\*", notices) == python


def _answer(stdout: str = "", status: int = 0, stderr: str = ""):
    return _toolchains().Answer(status, stdout, stderr)


RUSTC_1_98 = (
    "rustc 1.98.1 (48a229cea 2026-09-01)\nbinary: rustc\n"
    "commit-hash: 48a229cea0000000000000000000000000000000\ncommit-date: 2026-09-01\n"
    "host: x86_64-pc-windows-msvc\nrelease: 1.98.1\nLLVM version: 21.1.8\n"
)
RUSTC_1_94 = RUSTC_1_98.replace("1.98.1 (48a229cea 2026-09-01)", "1.94.1 (e408947bf 2026-03-25)")
ACTIVE_STABLE = "stable-x86_64-pc-windows-msvc (default)\n"
STABLE_CURRENT = "stable-x86_64-pc-windows-msvc - up to date: 1.98.1 (48a229cea 2026-09-01)\n"
STABLE_STALE = (
    "stable-x86_64-pc-windows-msvc - update available: "
    "1.97.0 (1d3b2a5c0 2026-07-30) -> 1.98.1 (48a229cea 2026-09-01)\n"
)


def _rust(active=ACTIVE_STABLE, rustc=RUSTC_1_98, check=STABLE_CURRENT, status=0,
          active_status=0, rustc_status=0):
    return _toolchains().rust_verdict(
        _answer(active, active_status), _answer(rustc, rustc_status), _answer(check, status)
    )


def test_the_rust_check_passes_the_newest_stable() -> None:
    passed, lines = _rust()
    assert passed, lines
    other_channels = STABLE_CURRENT + (
        "nightly-x86_64-pc-windows-msvc - update available: "
        "1.100.0-nightly (0a1b2c3d4 2026-09-17) -> 1.100.0-nightly (5e6f7a8b9 2026-09-18)\n"
    )
    passed, lines = _rust(check=other_channels, status=100)
    assert passed, lines


@pytest.mark.parametrize(
    "reason",
    [
        "overridden by environment variable RUSTUP_TOOLCHAIN",
        r"directory override for 'C:\projects\spectra-studio\src-tauri'",
        r"overridden by 'C:\projects\spectra-studio\rust-toolchain.toml'",
    ],
)
def test_the_rust_check_refuses_a_toolchain_other_than_stable(reason: str) -> None:
    passed, lines = _rust(active=f"1.94.1-x86_64-pc-windows-msvc ({reason})\n", rustc=RUSTC_1_94)
    assert not passed
    text = "\n".join(lines)
    assert reason in text
    assert "Local version: rustc 1.94.1 (e408947bf 2026-03-25)" in lines
    assert "Expected version: 1.98.1 (48a229cea 2026-09-01)" in lines
    assert "rustup update stable" in lines[-1]


def test_the_rust_check_refuses_a_stale_stable() -> None:
    rustc = RUSTC_1_98.replace("1.98.1 (48a229cea 2026-09-01)", "1.97.0 (1d3b2a5c0 2026-07-30)")
    passed, lines = _rust(rustc=rustc, check=STABLE_STALE, status=100)
    assert not passed
    assert "Local version: rustc 1.97.0 (1d3b2a5c0 2026-07-30)" in lines
    assert "Expected version: 1.98.1 (48a229cea 2026-09-01)" in lines
    assert lines[-1] == "Fix: rustup update stable"


@pytest.mark.parametrize(
    "case",
    ["no line", "cannot identify", "unknown form", "error exit", "no toolchain", "no rustc"],
)
def test_the_rust_check_fails_closed(case: str) -> None:
    kwargs, cause = {
        "no line": (
            {"check": "beta-x86_64-pc-windows-msvc - up to date: 1.99.0 (x 2026-09-10)\n"},
            "no recognizable line",
        ),
        "cannot identify": (
            {"check": "stable-x86_64-pc-windows-msvc - "
                      "cannot identify installed or update versions\n"},
            "no recognizable line",
        ),
        "unknown form": (
            {"check": "stable-x86_64-pc-windows-msvc - newer: 1.98.1\n"}, "no recognizable line"
        ),
        "error exit": ({"status": 1}, "no recognizable line"),
        "no toolchain": ({"active_status": 1}, "named no toolchain"),
        "no rustc": ({"rustc_status": 1}, "reported no host"),
    }[case]
    passed, lines = _rust(**kwargs)
    assert not passed, case
    assert cause in lines[0], lines
    assert lines[-1].endswith("rustup update stable"), lines


def _python_releases(*names: str, pre: tuple = (), unpublished: tuple = ()) -> object:
    rows = [
        {"name": name, "is_published": name not in unpublished, "pre_release": name in pre}
        for name in names
    ]
    return _toolchains().Fetched(rows)


def _setup_python_manifest(*versions: str, unstable: tuple = (), linux_only: tuple = ()) -> object:
    rows = [
        {
            "version": version,
            "stable": version not in unstable,
            "files": [{"platform": "linux", "arch": "x64"}]
            + ([] if version in linux_only else [{"platform": "win32", "arch": "x64"}]),
        }
        for version in versions
    ]
    return _toolchains().Fetched(rows)


PYTHON_314 = ("Python 3.14.5rc1", "Python 3.14.5", "Python 3.14.6", "Python 3.14.7", "Python 3.14.8", "Python 3.14.9")
SETUP_PYTHON_314 = ("3.15.0-rc.2", "3.14.9", "3.14.8", "3.14.7", "3.14.6", "3.14.5", "3.14.5-rc.1")


def _python(pin="3.14.9", venv="3.14.9\n", releases=None, venv_status=0, manifest=None):
    module = _toolchains()
    return module.python_verdict(
        module.Fetched(pin) if pin is not None else module.Fetched(error=".python-version: missing"),
        _answer(venv, venv_status),
        releases if releases is not None else _python_releases(*PYTHON_314, pre=("Python 3.14.5rc1",)),
        manifest if manifest is not None else _setup_python_manifest(*SETUP_PYTHON_314),
    )


def test_the_python_check_passes_the_newest_pin_in_the_venv() -> None:
    passed, lines = _python()
    assert passed, lines
    newer_elsewhere = _python_releases(
        *PYTHON_314, "Python 3.14.10rc1", "Python 3.14.10", "Python 3.15.2",
        pre=("Python 3.14.5rc1", "Python 3.14.10rc1"),
        unpublished=("Python 3.14.10",),
    )
    passed, lines = _python(releases=newer_elsewhere)
    assert passed, lines
    assert not any(line.startswith("NOTE:") for line in lines), lines


def test_the_python_check_holds_a_release_setup_python_does_not_offer_yet() -> None:
    ahead = _python_releases(*PYTHON_314, "Python 3.14.10", pre=("Python 3.14.5rc1",))
    for manifest in (
        _setup_python_manifest(*SETUP_PYTHON_314),
        _setup_python_manifest("3.14.10", *SETUP_PYTHON_314, unstable=("3.14.10",)),
        _setup_python_manifest("3.14.10", *SETUP_PYTHON_314, linux_only=("3.14.10",)),
    ):
        passed, lines = _python(releases=ahead, manifest=manifest)
        assert passed, lines
        assert lines[-1] == ("NOTE: python 3.14.10 released; pinned 3.14.9 until "
                             "actions/setup-python offers it")


@pytest.mark.parametrize("pin,offered,expected", [
    ("3.14.8", SETUP_PYTHON_314, "3.14.9"),
    ("3.14.9", tuple(version for version in SETUP_PYTHON_314 if version != "3.14.9"), "3.14.8"),
])
def test_the_python_check_requires_the_newest_release_both_offer(pin, offered, expected) -> None:
    releases = _python_releases(*PYTHON_314, pre=("Python 3.14.5rc1",))
    passed, lines = _python(pin=pin, venv=f"{pin}\n", releases=releases,
                            manifest=_setup_python_manifest(*offered))
    assert not passed
    assert f"Expected version: {expected}" in lines
    assert f"python-{expected}-embed-amd64.zip" in lines[-1]


def test_the_python_check_refuses_a_pin_behind_python_org() -> None:
    passed, lines = _python(pin="3.14.5", venv="3.14.5\n")
    assert not passed
    assert "Local version: 3.14.5" in lines
    assert "Expected version: 3.14.9" in lines
    assert ".python-version" in lines[-1] and EMBED_SCRIPT in lines[-1]


def test_the_python_check_refuses_a_venv_off_the_pin() -> None:
    passed, lines = _python(venv="3.14.3\n")
    assert not passed
    assert "Local version: 3.14.3" in lines
    assert "Expected version: 3.14.9" in lines
    assert "-m venv --clear .venv" in lines[-1]


@pytest.mark.parametrize(
    "case", ["no pin", "inexact pin", "no releases", "no manifest", "no venv"]
)
def test_the_python_check_fails_closed(case: str) -> None:
    module = _toolchains()
    kwargs, cause = {
        "no pin": ({"pin": None}, ".python-version: missing"),
        "inexact pin": ({"pin": "3.14"}, "not major.minor.patch"),
        "no releases": (
            {"releases": module.Fetched(error="python.org: timed out")}, "python.org: timed out"
        ),
        "no manifest": (
            {"manifest": module.Fetched(error="manifest: timed out")}, "manifest: timed out"
        ),
        "no venv": ({"venv_status": 1}, "did not report its version"),
    }[case]
    passed, lines = _python(**kwargs)
    assert not passed, case
    assert cause in "\n".join(lines[:-3]), lines
    assert lines[-3].startswith("Local version: ") and lines[-1].startswith("Fix: ")


NODE_INDEX = [
    {"version": "v26.9.0", "npm": "11.19.1"},
    {"version": "v24.20.0", "npm": "11.18.0"},
    {"version": "v24.21.0", "npm": "11.19.0"},
    {"version": "v22.23.2", "npm": "10.9.8"},
]


def _node(pin="24", node="v24.21.0\n", npm="11.19.0\n", index=None, node_status=0, npm_status=0):
    module = _toolchains()
    return module.node_verdict(
        module.Fetched(pin) if pin is not None else module.Fetched(error=".node-version: missing"),
        _answer(node, node_status),
        _answer(npm, npm_status),
        index if index is not None else module.Fetched(NODE_INDEX),
    )


def test_the_node_check_passes_the_newest_release_of_the_major() -> None:
    passed, lines = _node()
    assert passed, lines


@pytest.mark.parametrize(
    "local,npm", [("v22.23.2\n", "10.9.8\n"), ("v24.20.0\n", "11.18.0\n")]
)
def test_the_node_check_refuses_another_major_or_an_older_patch(local: str, npm: str) -> None:
    passed, lines = _node(node=local, npm=npm)
    assert not passed
    assert f"Local version: {local.strip()}" in lines
    assert "Expected version: v24.21.0" in lines
    assert "Fix: install Node.js v24.21.0 from https://nodejs.org/dist/v24.21.0/node-v24.21.0-x64.msi" in lines
    assert "Fix: npm install --global npm@11.19.0" in lines


def test_the_node_check_refuses_an_npm_the_release_does_not_bundle() -> None:
    passed, lines = _node(npm="11.20.0\n")
    assert not passed
    assert lines == [
        "FAIL: local npm is 11.20.0; Node.js v24.21.0 bundles npm 11.19.0, which CI runs.",
        "Local version: 11.20.0",
        "Expected version: 11.19.0",
        "Fix: npm install --global npm@11.19.0",
    ]


@pytest.mark.parametrize(
    "case", ["no pin", "not a major", "no index", "no release", "no node", "no npm"]
)
def test_the_node_check_fails_closed(case: str) -> None:
    module = _toolchains()
    kwargs, cause = {
        "no pin": ({"pin": None}, ".node-version: missing"),
        "not a major": ({"pin": "24.21"}, "not a major version"),
        "no index": (
            {"index": module.Fetched(error="nodejs.org: timed out")}, "nodejs.org: timed out"
        ),
        "no release": ({"pin": "99"}, "lists no v99 release"),
        "no node": ({"node_status": 1}, "node --version did not answer"),
        "no npm": ({"npm_status": 1}, "npm --version did not answer"),
    }[case]
    passed, lines = _node(**kwargs)
    assert not passed, case
    assert cause in "\n".join(lines[:-3]), lines
    assert lines[-3].startswith("Local version: ") and lines[-1].startswith("Fix: ")


def test_each_check_asks_the_sources_ci_reads(monkeypatch) -> None:
    module = _toolchains()
    ran, fetched = [], []

    def run(*args, cwd=module.ROOT):
        ran.append((args, cwd))
        return module.Answer(1, "")

    monkeypatch.setattr(module, "run", run)
    monkeypatch.setattr(module, "fetch_json", lambda url: fetched.append(url) or module.Fetched())
    for name in TOOLCHAINS:
        assert module.main([name]) == 1
    assert (("rustup", "show", "active-toolchain"), module.CRATE) in ran
    assert (("rustc", "-vV"), module.CRATE) in ran
    assert (("rustup", "check", "--no-self-update"), module.CRATE) in ran
    assert (("node", "--version"), module.ROOT) in ran
    assert (("npm", "--version"), module.ROOT) in ran
    venv = [args for args, _cwd in ran if args[0].endswith(("python.exe", "python"))]
    assert venv and Path(venv[0][0]).parent.parent == module.ROOT / ".venv"
    assert fetched == [
        "https://www.python.org/api/v2/downloads/release/?is_published=true",
        "https://raw.githubusercontent.com/actions/python-versions/main/versions-manifest.json",
        "https://nodejs.org/dist/index.json",
    ]
    assert module.PYTHON_PIN == ROOT / ".python-version"
    assert module.NODE_PIN == ROOT / ".node-version"
    assert module.main([]) == 2
    monkeypatch.setitem(module.CHECKS, "rust", lambda: (True, ["OK: stub"]))
    assert module.main(["rust"]) == 0


def test_a_check_never_installs_a_toolchain_or_colours_its_output(monkeypatch) -> None:
    module = _toolchains()
    seen = {}

    def fake(args, **kwargs):
        seen.update(kwargs["env"])
        return subprocess.CompletedProcess(args, 0, "", "")

    monkeypatch.setattr(module.subprocess, "run", fake)
    module.run("rustup", "show", "active-toolchain")
    assert seen["RUSTUP_AUTO_INSTALL"] == "0"
    assert seen["RUSTUP_TERM_COLOR"] == "never"




#: How many of the newest released tags the redo-regime tests cover. The tags
#: are resolved inside each test, never at collection: a checkout without tags
#: (the default shallow actions/checkout) would otherwise raise during import
#: and abort collection of the entire suite instead of failing these tests.
RELEASED_TAG_COUNT = 3


def _released_tags(count: int) -> list[str]:
    tags = [
        t for t in _git("tag", "--sort=-v:refname").split()
        if re.fullmatch(r"v\d+\.\d+\.\d+", t)
    ]
    # A release run verifies its own tag: HEAD is that tag, and that tag is not
    # released history. It stays in the parametrised set -- the newest tree is
    # exactly the one whose regime is least exercised -- but it does not count
    # toward the precondition, which asks whether the checkout can see released
    # history at all.
    head = _git("rev-parse", "HEAD^{commit}")
    history = [t for t in tags if _git("rev-parse", t + "^{commit}") != head]
    # Never a skip: the zero-skip gate aside, a runner that cannot see the tags
    # cannot prove which regime the redo selects for a released tag, and an
    # unprovable contract is a failure.
    assert len(history) >= count, (
        f"this checkout carries {len(history)} released tags that are not HEAD's "
        f"own tag, expected at least {count}; a shallow actions/checkout fetches "
        "none, so the checkout step of any job running pytest needs "
        "`fetch-tags: true`"
    )
    return tags[:count]


def _released_tag(index: int) -> str:
    return _released_tags(RELEASED_TAG_COUNT)[index]


def _tag_has(tag: str, path: str) -> bool:
    return subprocess.run(
        ["git", "cat-file", "-e", f"{tag}:{path}"], cwd=ROOT, capture_output=True
    ).returncode == 0


def _redo_regime(tag: str) -> str:
    """The selection the redo's regime step makes, from the tag's tree."""
    return "manifest" if _tag_has(tag, ENGINE_MANIFEST) else "legacy"


def _redo_signs(tag: str) -> bool:
    """The selection the redo's signing-regime step makes, from the tag's tree.

    A tag cut before signing existed configures no sign command, so the redo
    skips the signing steps for it and their scripts need not be in that tag.
    """
    if not _tag_has(tag, "src-tauri/tauri.conf.json"):
        return False
    blob = subprocess.run(
        ["git", "show", f"{tag}:src-tauri/tauri.conf.json"], cwd=ROOT, capture_output=True, text=True
    )
    return blob.returncode == 0 and "signCommand" in blob.stdout


def _redo_signs_native(tag: str) -> bool:
    """Whether the tag contains the release's native signing helper."""
    return _tag_has(tag, "scripts/sign-native-resources.ps1")


def _redo_script_references() -> list[tuple[str, str, str]]:
    """(step name, condition, script path) for every script a redo step runs."""
    refs = []
    for name, text in _job_steps("release-redo.yml", "release"):
        cond = ""
        for line in text.splitlines():
            if line.strip().startswith("if: "):
                cond = line.split("if:", 1)[1].strip()
        for match in re.finditer(r"(?<![\w/])(?:\./)?((?:verifier/)?scripts/[\w.-]+)", text):
            refs.append((name, cond, match.group(1)))
    return refs


PYTEST_SUITE_RUN = "python -m pytest tests/"


def _workflow_jobs(workflow: str) -> list[str]:
    lines = (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8").splitlines()
    jobs: list[str] = []
    in_jobs = False
    for line in lines:
        if line == "jobs:":
            in_jobs = True
            continue
        if in_jobs and line and not line.startswith(" "):
            break
        match = re.fullmatch(r"  ([\w-]+):", line) if in_jobs else None
        if match:
            jobs.append(match.group(1))
    return jobs


def _jobs_running_the_suite() -> list[tuple[str, str]]:
    found = []
    for workflow in sorted(p.name for p in (ROOT / ".github" / "workflows").glob("*.yml")):
        for job in _workflow_jobs(workflow):
            if any(PYTEST_SUITE_RUN in text for _name, text in _job_steps(workflow, job)):
                found.append((workflow, job))
    return found




LINT_RUN = "run: npm run lint"
TYPECHECK_RUN = "run: npm run typecheck"




@pytest.mark.parametrize("index", range(RELEASED_TAG_COUNT))
def test_the_redo_selects_a_regime_every_released_tag_can_run(index: int) -> None:
    """Every script the redo runs exists where the redo will look for it.

    The redo checks out the TAG, so a tag-side `scripts/x` must exist in the
    tag; a `verifier/scripts/x` must exist at the workflow's own revision. A
    gate conditioned on a regime is only required to resolve when that regime
    is the one the tag selects. The verifier copies are also required in the
    working tree, which is what the sparse checkout will provide.
    """
    tag = _released_tag(index)
    text = (ROOT / ".github" / "workflows" / "release-redo.yml").read_text(encoding="utf-8")
    assert f"git cat-file -e HEAD:{ENGINE_MANIFEST}" in text
    regime = _redo_regime(tag)
    installed_update = "-ExpectInstalledUpdateArtifacts" in _git("show", f"{tag}:.github/workflows/release.yml")
    steps = dict(_job_steps("release-redo.yml", "release"))
    for step in ("Engine payload manifest is current", "Engine payload matches its manifest"):
        assert "if: steps.engine-regime.outputs.regime == 'manifest'" in steps[step]
    assert "if: steps.engine-regime.outputs.regime == 'legacy'" in steps[REDO_LEGACY_ENGINE_STEP]

    # Tracked, or untracked and not ignored: an ignored file (scratch) never
    # reaches the sparse checkout, whatever the working tree holds.
    head_tracked = set(
        _git("ls-files", "--cached", "--others", "--exclude-standard", "--", "scripts").split()
    )
    checked = 0
    for step, cond, ref in _redo_script_references():
        if step == "Select the native payload signing regime from the tag's tree":
            continue
        if "outputs.regime ==" in cond and f"'{regime}'" not in cond:
            continue
        if "signing-regime.outputs.signed" in cond and not _redo_signs(tag):
            continue
        if "native-signing-regime.outputs.native" in cond and not _redo_signs_native(tag):
            continue
        if "installed-update-regime.outputs.enabled" in cond and not installed_update:
            continue
        # A step gated on the tag carrying its script runs only for such a tag.
        if f"hashFiles('{ref}') != ''" in cond and not _tag_has(tag, ref):
            continue
        if ref.startswith("verifier/"):
            rel = ref.removeprefix("verifier/")
            assert rel in head_tracked, (tag, step, ref)
            assert (ROOT / rel).is_file(), (tag, step, ref)
        elif ref == "scripts/bundle-libreoffice.ps1":
            assert "scripts/bundle-libreoffice.ps1" in head_tracked
        else:
            assert _tag_has(tag, ref), f"{tag} lacks {ref}, run by the redo step {step!r}"
        checked += 1
    assert checked >= 20, "the redo's script references were not found"


@pytest.mark.parametrize("index", range(RELEASED_TAG_COUNT))
def test_the_legacy_engine_verifier_runs_against_the_released_tag(
    index: int, tmp_path: Path
) -> None:
    """The regime the redo picks for the tag verifies the tag's real tree.

    A scratch worktree at the tag stands in for the redo's checkout, and the
    regime is selected from that tag's tree exactly as release-redo.yml selects
    it -- a manifest-era tag is never driven through the legacy verifier, which
    would expect rows the staging never carries. The built engine tree is
    whatever that regime's bundler produced: under the manifest, the rows
    `src-tauri/build.rs` stages (the manifest excludes itself, so the staged
    tree does not carry it); before it, a copy of the whole checked-out
    `src/engine`. The verifier accepts that tree, refuses planted bytecode, and
    refuses a byte change -- all from the workflow's copy of the script, with
    the tag never having carried it.
    """
    tag = _released_tag(index)
    regime = _redo_regime(tag)
    worktree = tmp_path / "tag"
    _git("worktree", "add", "--detach", str(worktree), tag)
    try:
        built = worktree / "src-tauri" / "target" / "release" / "engine"
        verifier = ROOT / "scripts" / "check-engine-payload.py"
        args = [sys.executable, str(verifier), "--root", str(worktree)]
        if regime == "manifest":
            manifest = worktree / ENGINE_MANIFEST
            assert manifest.is_file()
            current = subprocess.run(
                [sys.executable, str(ROOT / "scripts" / "gen-engine-payload-manifest.py"),
                 "--check", "--root", str(worktree)],
                capture_output=True, text=True,
            )
            assert current.returncode == 0, current.stdout + current.stderr
            built.mkdir(parents=True)
            for line in manifest.read_text(encoding="utf-8").splitlines()[1:]:
                if not line:
                    continue
                rel = line.split("	", 1)[0]
                dest = built / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(worktree / "src" / "engine" / rel, dest)
            assert not (built / "PAYLOAD-MANIFEST.tsv").exists()
        else:
            shutil.copytree(worktree / "src" / "engine", built)
            args += ["--legacy-rev", "HEAD"]
            assert not (worktree / ENGINE_MANIFEST).exists()
        run = subprocess.run(args, capture_output=True, text=True)
        assert run.returncode == 0, run.stdout + run.stderr
        assert f"engine payload OK ({regime}" in run.stdout

        cache = built / "__pycache__"
        cache.mkdir()
        (cache / "check.cpython-314.pyc").write_bytes(b"\x00")
        run = subprocess.run(args, capture_output=True, text=True)
        assert run.returncode == 1
        assert "cached bytecode in the engine payload" in run.stdout
        shutil.rmtree(cache)

        target = built / "__startup__.py"
        target.write_bytes(target.read_bytes() + b"#")
        run = subprocess.run(args, capture_output=True, text=True)
        assert run.returncode == 1
        assert "payload bytes differ" in run.stdout
    finally:
        _git("worktree", "remove", "--force", str(worktree))


#: GitHub's asset rename, in Python, for the fixtures: characters outside
#: [A-Za-z0-9._-] become '.', leading and trailing '.' are dropped. The rule
#: itself ships as scripts/github-asset-name.ps1 and is shared by the release
#: workflows' checksum step and the draft verifier; this is the fixture's
#: model of what GitHub actually serves, checked against it below.
def _github_asset_name(name: str) -> str:
    return re.sub(r"[^A-Za-z0-9._-]", ".", name).strip(".")


def _fixture_minisign_key():
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

    key = Ed25519PrivateKey.generate()
    key_id = b"test-key"

    def b64(data: bytes) -> str:
        return base64.b64encode(data).decode("ascii")

    public = b64(("untrusted comment: fixture public key\n" + b64(b"Ed" + key_id + key.public_key().public_bytes_raw()) + "\n").encode())

    def sign(payload: bytes, name: str) -> str:
        signature = key.sign(payload)
        comment = f"file:{name}"
        fields = [
            "untrusted comment: fixture signature",
            b64(b"Ed" + key_id + signature),
            f"trusted comment: {comment}",
            b64(key.sign(signature + comment.encode("ascii"))),
        ]
        return b64(("\n".join(fields) + "\n").encode("ascii"))

    return public, sign


def test_portable_builder_checks_the_signed_inventory_inside_nsis(tmp_path: Path) -> None:
    _require_shell("powershell")
    nsis = Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")) / "NSIS"
    compiler = next((path for path in (
        nsis / "Bin" / "makensis.exe", nsis / "makensis.exe", Path(shutil.which("makensis.exe") or "."),
    ) if path.is_file()), None)
    if compiler is None:
        pytest.skip("NSIS compiler is unavailable")
    version = "9.9.9"
    signed_name = f"spectrapdf-{version}-payload-files.txt"
    public, sign = _fixture_minisign_key()
    tauri_config = tmp_path / "tauri.json"
    tauri_config.write_text(json.dumps({"plugins": {"updater": {"pubkey": public}}}), encoding="utf-8")
    resources = {
        "THIRD-PARTY-LICENSES.md": ROOT / "THIRD-PARTY-LICENSES.md",
        "THIRD-PARTY-LICENSES-RUST.html": tmp_path / "rust-notices.html",
        "icc/Adobe-Color-Profile-License.txt": tmp_path / "icc-license.txt",
        "payload-files.txt": tmp_path / signed_name,
        "payload-files.txt.sig": tmp_path / f"{signed_name}.sig",
    }
    names = sorted([*resources, "spectrapdf.exe"])
    inventory = ("\n".join(names) + "\n").encode("utf-8")
    signature = sign(inventory, signed_name).encode("ascii")
    for name, content in (
        ("THIRD-PARTY-LICENSES-RUST.html", b"rust notices"),
        ("icc/Adobe-Color-Profile-License.txt", b"icc license"),
        ("payload-files.txt", inventory),
        ("payload-files.txt.sig", signature),
    ):
        resources[name].write_bytes(content)
    app = tmp_path / "spectrapdf.exe"
    app.write_bytes(b"fixture application")
    installer = tmp_path / "setup.exe"
    manifest = tmp_path / "installer.nsi"
    lines = [
        'Unicode true', 'Name "Portable inventory fixture"', 'RequestExecutionLevel user',
        f'OutFile "{installer}"', 'SetCompressor /SOLID lzma',
        '!define MAINBINARYNAME "spectrapdf"', f'!define MAINBINARYSRCPATH "{app}"',
        f'!define VERSION "{version}"', 'Section', 'SetOutPath "$INSTDIR"', 'File "${MAINBINARYSRCPATH}"',
    ]
    lines.extend('File /a "/oname={}" "{}"'.format(name.replace("/", "\\"), src) for name, src in resources.items())
    lines.extend(['WriteUninstaller "$INSTDIR\\uninstall.exe"', 'SectionEnd', 'Section "Uninstall"', 'SectionEnd'])
    manifest.write_text("\n".join(lines), encoding="utf-8-sig")
    built = subprocess.run([str(compiler), "/V2", "/INPUTCHARSET", "UTF8", str(manifest)], capture_output=True, text=True)
    assert built.returncode == 0 and installer.is_file(), built.stdout + built.stderr

    output = tmp_path / "portable"
    command = [
        "powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(ROOT / "scripts" / "build-portable-zip.ps1"),
        "-ProjectRoot", str(ROOT), "-Installer", str(installer), "-Manifest", str(manifest),
        "-TauriConfig", str(tauri_config), "-OutputDirectory", str(output), "-Python", sys.executable,
        "-IncludeInstalledUpdateArtifacts",
    ]
    # Let Windows PowerShell pick its own stock modules when pytest's parent
    # is PowerShell 7 with an inherited PSModulePath.
    shell_env = {key: value for key, value in os.environ.items() if key.upper() != "PSMODULEPATH"}
    # Ignore mutable staging copies of the list and signature. The release
    # gate must validate the bytes actually embedded by NSIS.
    resources["payload-files.txt"].write_bytes(b"staging changed after bundle\n")
    resources["payload-files.txt.sig"].write_bytes(b"staging changed after bundle\n")
    staged = subprocess.run(command, capture_output=True, text=True, env=shell_env)
    assert staged.returncode == 0, staged.stdout + staged.stderr
    with zipfile.ZipFile(output / f"spectrapdf-{version}-portable.zip") as archive:
        assert sorted(archive.namelist()) == names
        assert archive.read("payload-files.txt") == inventory
        assert archive.read("payload-files.txt.sig") == signature
    assert (output / f"spectrapdf-{version}-uninstall.exe").read_bytes().startswith(b"MZ")
    verified = subprocess.run(command + ["-Verify", str(output / "tree.staging")], capture_output=True, text=True, env=shell_env)
    assert verified.returncode == 0, verified.stdout + verified.stderr

    # A signed list can be genuine and still be stale for the final File map.
    lines.insert(9, f'File /a "/oname=changed.txt" "{app}"')
    manifest.write_text("\n".join(lines), encoding="utf-8-sig")
    refused = subprocess.run(command, capture_output=True, text=True, env=shell_env)
    assert refused.returncode != 0
    assert "signed installed inventory differs from the installer File map" in refused.stderr


def _draft_fixture(
    root: Path, version: str = "1.2.3", linux: bool = False,
    installed_update: bool = False, uninstaller_signed_name: str | None = None,
) -> tuple[list[str], Path]:
    """A built release beside the 'downloaded' draft GitHub would serve.

    The build's installer and portable names carry a space; GitHub serves them
    dotted, so the draft's assets, the checksum file and the downloaded files
    all use the dotted names, as the real drafts do. With `linux`, the build
    also holds the five Linux files, the draft the four Linux uploads, and the
    manifest the `linux-x86_64` entry the release workflow's own script adds;
    the verifier is then run with -LinuxDir.
    """
    bundle = root / "nsis"
    portable = root / "portable"
    downloaded = root / "downloaded"
    linux_dir = root / "linux"
    for d in (bundle, portable, downloaded) + ((linux_dir,) if linux else ()):
        d.mkdir()
    installer = f"Spectra PDF_{version}_x64-setup.exe"
    portable_zip = f"Spectra PDF_{version}_x64-portable.zip"
    files = {
        bundle / installer: b"MZ" + bytes(range(256)) * 4,
        bundle / f"{installer}.sig": b"dW50cnVzdGVkIGNvbW1lbnQ6IHNpZw==\n",
        portable / portable_zip: b"PK" + bytes(range(256)),
    }
    for path, data in files.items():
        path.write_bytes(data)
    checksummed = [bundle / installer, portable / portable_zip]
    local_signature: dict[str, str] = {}
    if installed_update:
        public, sign = _fixture_minisign_key()

        installer_sig = bundle / f"{installer}.sig"
        files[installer_sig] = sign(files[bundle / installer], installer).encode("ascii")
        installer_sig.write_bytes(files[installer_sig])
        uninstaller = f"spectrapdf-{version}-uninstall.exe"
        uninstaller_path = portable / uninstaller
        files[uninstaller_path] = b"MZ uninstaller fixture"
        uninstaller_path.write_bytes(files[uninstaller_path])
        checksummed.append(uninstaller_path)
        for artifact, signed_name in [
            (portable_zip, portable_zip),
            (uninstaller, uninstaller_signed_name or uninstaller),
        ]:
            local_signature[artifact] = sign(files[portable / artifact], signed_name)
            (portable / f"{artifact}.sig").write_text(local_signature[artifact], encoding="ascii")
    uploaded_linux: list[Path] = []
    if linux:
        built = _linux_build(linux_dir, version)
        uploaded_linux = [built["appimage"], built["zsync"], built["deb"], built["rpm"]]
        checksummed += [built["appimage"], built["deb"], built["rpm"]]
    sums = "".join(
        f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {_github_asset_name(p.name)}\n"
        for p in checksummed
    )
    (bundle / "SHA256SUMS.txt").write_bytes(sums.encode("ascii"))
    assets = []
    for i, path in enumerate(list(files) + [bundle / "SHA256SUMS.txt"] + uploaded_linux, start=100):
        asset_name = _github_asset_name(path.name)
        shutil.copyfile(path, downloaded / asset_name)
        assets.append({"name": asset_name, "id": i, "size": path.stat().st_size})
    # The shape Tauri generates for a `["nsis"]` bundle: the target-specific
    # entry the updater reads first, plus the bare fallback.
    entry = {
        "signature": files[bundle / f"{installer}.sig"].decode().strip(),
        "url": "https://api.github.com/repos/o/r/releases/assets/100",
    }
    # The complete manifest Tauri publishes: `notes` is the release body and
    # `pub_date` is the draft's timestamp; both are shown by the update notice.
    manifest = {
        "version": version,
        "notes": RELEASE_BODY,
        "pub_date": "2026-09-02T15:00:00.000Z",
        "platforms": {"windows-x86_64": dict(entry), "windows-x86_64-nsis": dict(entry)},
    }
    if installed_update:
        by_name = {a["name"]: a["id"] for a in assets}
        for platform, artifact in [
            ("windows-x86_64-portable", portable_zip),
            ("windows-x86_64-uninstall", uninstaller),
        ]:
            manifest["platforms"][platform] = {
                "signature": local_signature[artifact],
                "url": f"https://api.github.com/repos/o/r/releases/assets/{by_name[_github_asset_name(artifact)]}",
            }
    _write_manifest(downloaded, manifest, assets)
    _write_release(downloaded, {"draft": True, "tag_name": f"v{version}", "body": RELEASE_BODY})
    _require_shell("pwsh")
    args = [
        "pwsh", "-NoProfile", "-File", str(ROOT / DRAFT_VERIFIER),
        "-Repo", "o/r", "-Tag", f"v{version}", "-Bundle", str(bundle), "-Portable", str(portable),
        "-Offline", str(downloaded),
        "-CargoPackage", str(ROOT / "src-tauri"),
    ]
    if linux:
        added = _add_linux_entry(downloaded, linux_dir, version)
        assert added.returncode == 0, added.stdout + added.stderr
        args += ["-LinuxDir", str(linux_dir)]
    if installed_update:
        args += ["-ExpectPortableEntry", "-ExpectInstalledUpdateArtifacts", "-PublicKey", public, "-Python", sys.executable]
    return args, downloaded


ADD_LINUX_ENTRY = "scripts/add-linux-updater-entry.ps1"
LINUX_ASSETS = "scripts/linux-release-assets.ps1"
APPIMAGE_SIGNATURE = "dW50cnVzdGVkIGNvbW1lbnQ6IGFwcGltYWdl"


def _linux_build(directory: Path, version: str) -> dict[str, Path]:
    """The five files scripts/linux-release-build.sh writes, by their names."""
    names = {
        "appimage": f"spectrapdf_{version}_amd64.AppImage",
        "zsync": f"spectrapdf_{version}_amd64.AppImage.zsync",
        "sig": f"spectrapdf_{version}_amd64.AppImage.sig",
        "deb": f"spectrapdf_{version}_amd64.deb",
        "rpm": f"spectrapdf-{version}-1.x86_64.rpm",
    }
    data = {
        "appimage": b"\x7fELF" + bytes(range(256)) * 3,
        "zsync": b"zsync: 0.6.2\nFilename: " + names["appimage"].encode() + b"\n",
        "sig": APPIMAGE_SIGNATURE.encode() + b"\n",
        "deb": b"!<arch>\n" + bytes(range(128)),
        "rpm": b"\xed\xab\xee\xdb" + bytes(range(200)),
    }
    paths = {}
    for key, name in names.items():
        paths[key] = directory / name
        paths[key].write_bytes(data[key])
    return paths


def _add_linux_entry(downloaded: Path, linux_dir: Path, version: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [
            "pwsh", "-NoProfile", "-File", str(ROOT / ADD_LINUX_ENTRY),
            "-Repo", "o/r", "-Tag", f"v{version}", "-LinuxDir", str(linux_dir),
            "-Offline", str(downloaded),
        ],
        capture_output=True, text=True,
    )


RELEASE_BODY = (
    "See CHANGELOG.md for details. Verify your download against SHA256SUMS.txt, "
    "published with this release."
)


def _write_release(downloaded: Path, release: dict) -> None:
    (downloaded / "release.json").write_text(json.dumps(release))


def _mutate_manifest_top(downloaded: Path, mutate) -> None:
    manifest = json.loads((downloaded / "latest.json").read_text(encoding="utf-8"))
    mutate(manifest)
    _write_manifest(downloaded, manifest)


def _write_manifest(downloaded: Path, manifest: dict, assets: list[dict] | None = None) -> None:
    """Write latest.json and keep the API-reported size honest, so only the
    manifest check can fail."""
    text = json.dumps(manifest)
    (downloaded / "latest.json").write_text(text)
    if assets is None:
        assets = json.loads((downloaded / "assets.json").read_text(encoding="utf-8"))
        for asset in assets:
            if asset["name"] == "latest.json":
                asset["size"] = len(text.encode())
    else:
        assets.append({"name": "latest.json", "id": 200, "size": len(text.encode())})
    (downloaded / "assets.json").write_text(json.dumps(assets))


def _mutate_manifest(downloaded: Path, mutate) -> None:
    manifest = json.loads((downloaded / "latest.json").read_text(encoding="utf-8"))
    mutate(manifest["platforms"])
    _write_manifest(downloaded, manifest)


#: The hosted runners export this, so cargo colours even a redirected
#: stream. Every local verifier run carries it too: the parse is exercised
#: under the runner's condition or the gap between them is invisible here.
COLOURING_ENV = {"CARGO_TERM_COLOR": "always"}


def _verifier_env(extra: dict[str, str] | None = None) -> dict[str, str]:
    return {**os.environ, **COLOURING_ENV, **(extra or {})}



def _require_shell(name: str) -> None:
    """Skip a test that drives a release script when its shell is absent: the
    release tooling is PowerShell and runs on the Windows runner."""
    if shutil.which(name) is None:
        pytest.skip(f"{name} is not installed")


def _run_verifier(args: list[str]) -> subprocess.CompletedProcess:
    return subprocess.run(args, capture_output=True, text=True, env=_verifier_env())


def _verifier_says(run: subprocess.CompletedProcess, message: str) -> bool:
    """pwsh colours its error rendering and soft-wraps long messages onto
    ` | ` continuation lines, dropping the space at the wrap; the comparison
    ignores colour and whitespace so it matches the message, not the wrap."""
    text = re.sub(r"\x1b\[[0-9;]*m", "", run.stdout + run.stderr)
    text = re.sub(r"\n\s*\|", "", text)
    squash = lambda s: re.sub(r"\s+", "", s)  # noqa: E731
    return squash(message) in squash(text)


#: What a hosted runner's cargo writes to stderr with CARGO_TERM_COLOR set:
#: the status word is styled and the path is workspace-relative with
#: backslashes.
COLOURED_CARGO_STDERR = "".join(
    line + "\n"
    for line in (
        "\x1b[1m\x1b[92m    Blocking\x1b[0m waiting for file lock on build directory",
        "\x1b[1m\x1b[92m   Compiling\x1b[0m spectrapdf v1.1.19 (D:/a/r/r/src-tauri)",
        "\x1b[1m\x1b[92m    Finished\x1b[0m test profile [unoptimized] target(s) in 1.23s",
        "\x1b[1m\x1b[92m     Running\x1b[0m tests\\verifier_0123456789abcdef_updater_manifest.rs"
        " (src-tauri/target/debug/deps/verifier_0123456789abcdef-ab12.exe)",
    )
)


def test_the_draft_verifiers_cargo_parse_ignores_terminal_styling() -> None:
    """The `Running` parse is fed a coloured transcript directly: the escape
    strip and the path tolerance are exercised without a cargo run."""
    text = (ROOT / DRAFT_VERIFIER).read_text(encoding="utf-8")
    strip = re.search(r"^function Remove-AnsiEscapes.*?^\}", text, re.S | re.M)
    assert strip, "Remove-AnsiEscapes is gone from the verifier"
    pattern = re.search(r"\[regex\]::Match\(\$_, '(\^[^']*Running[^']*)'\)", text)
    assert pattern, "the 'Running' parse is gone from the verifier"
    transcript = COLOURED_CARGO_STDERR.replace("`", "``").replace("\x1b", "`e")
    script = "\n".join(
        [
            strip.group(0),
            '$raw = "' + transcript.replace("\n", "`n") + '"',
            '$lines = (Remove-AnsiEscapes $raw).Split("`n", '
            "[StringSplitOptions]::RemoveEmptyEntries)",
            "$running = @($lines | ForEach-Object {",
            "    $m = [regex]::Match($_, '" + pattern.group(1) + "')",
            "    if ($m.Success) { $m.Groups[1].Value }",
            "})",
            '"[$($running.Count)] $($running -join \'|\')"',
        ]
    )
    _require_shell("pwsh")
    run = subprocess.run(
        ["pwsh", "-NoProfile", "-Command", script], capture_output=True, text=True
    )
    assert run.returncode == 0, run.stdout + run.stderr
    expected = "[1] tests\\verifier_0123456789abcdef_updater_manifest.rs"
    assert run.stdout.strip() == expected, run.stdout + run.stderr


def test_the_draft_verifier_accepts_a_faithful_upload(tmp_path: Path) -> None:
    args, _downloaded = _draft_fixture(tmp_path)
    run = _run_verifier(args)
    assert run.returncode == 0, run.stdout + run.stderr
    assert "verified from downloaded bytes: 5 assets hashed" in run.stdout


def test_draft_verifies_the_signed_installed_update_artifacts(tmp_path: Path) -> None:
    args, _downloaded = _draft_fixture(tmp_path, installed_update=True)
    run = _run_verifier(args)
    assert run.returncode == 0, run.stdout + run.stderr
    assert "verified spectrapdf-1.2.3-uninstall.exe" in run.stdout


def test_draft_uninstaller_signature_must_bind_the_exact_versioned_name(tmp_path: Path) -> None:
    args, _downloaded = _draft_fixture(
        tmp_path, installed_update=True, uninstaller_signed_name="spectrapdf-1.2.4-uninstall.exe"
    )
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "the updater signature of spectrapdf-1.2.3-uninstall.exe does not verify")


def test_draft_refuses_a_published_uninstaller_signature_file(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path, installed_update=True)
    path = downloaded / "assets.json"
    assets = json.loads(path.read_text())
    assets.append({"name": "spectrapdf-1.2.3-uninstall.exe.sig", "id": 702, "size": 21})
    path.write_text(json.dumps(assets))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "draft assets differ from the built set")


def test_the_draft_verifier_refuses_a_same_length_wrong_installer(tmp_path: Path) -> None:
    """The size check the old step relied on passes this fixture; the hash fails it."""
    args, downloaded = _draft_fixture(tmp_path)
    target = downloaded / "Spectra.PDF_1.2.3_x64-setup.exe"
    data = bytearray(target.read_bytes())
    data[-1] ^= 0xFF
    target.write_bytes(bytes(data))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "uploaded bytes differ from the built file" in run.stdout + run.stderr


def test_the_draft_verifier_refuses_a_checksum_file_that_lies(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    sums = downloaded / "SHA256SUMS.txt"
    lines = sums.read_text(encoding="utf-8").splitlines()
    digest, name = lines[0].split("  ", 1)
    swapped = ("0" if digest[0] != "0" else "1") + digest[1:]
    lines[0] = f"{swapped}  {name}"
    body = ("\n".join(lines) + "\n").encode("ascii")
    sums.write_bytes(body)
    (tmp_path / "nsis" / "SHA256SUMS.txt").write_bytes(body)
    run = _run_verifier(args)
    assert run.returncode != 0
    assert f"SHA256SUMS.txt is wrong for {name}" in run.stdout + run.stderr


def test_the_draft_verifier_refuses_a_manifest_with_a_foreign_signature(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest(downloaded, lambda p: p["windows-x86_64"].update(signature="c29tZW9uZSBlbHNl"))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "latest.json signature is not the uploaded installer's .sig" in run.stdout + run.stderr


def test_the_draft_verifier_refuses_a_foreign_nsis_entry(tmp_path: Path) -> None:
    """The updater reads windows-x86_64-nsis first; a clean fallback beside a
    corrupt preferred entry must not pass."""
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest(downloaded, lambda p: p["windows-x86_64-nsis"].update(
        signature="not-the-installer-signature", url="not a URL"))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "(platform windows-x86_64-nsis)")


def test_the_draft_verifier_refuses_a_missing_nsis_entry(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest(downloaded, lambda p: p.pop("windows-x86_64-nsis"))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(
        run, "latest.json platforms [windows-x86_64] != [windows-x86_64, windows-x86_64-nsis]")


def test_the_draft_verifier_refuses_an_extra_platform(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest(downloaded, lambda p: p.update({"linux-x86_64": dict(p["windows-x86_64"])}))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(
        run, "[linux-x86_64, windows-x86_64, windows-x86_64-nsis] != [windows-x86_64, windows-x86_64-nsis]")


def test_the_draft_verifier_refuses_a_same_suffix_foreign_host(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest(downloaded, lambda p: p["windows-x86_64-nsis"].update(
        url="https://evil.example/releases/assets/100"))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(
        run, "url mismatch (platform windows-x86_64-nsis): 'https://evil.example/releases/assets/100'")


def test_the_draft_verifier_refuses_a_wrong_asset_id_under_the_right_host(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest(downloaded, lambda p: p["windows-x86_64"].update(
        url="https://api.github.com/repos/o/r/releases/assets/101"))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(
        run, "url mismatch (platform windows-x86_64): 'https://api.github.com/repos/o/r/releases/assets/101'")


def test_the_draft_verifier_refuses_swapped_signatures_between_entries(tmp_path: Path) -> None:
    """Both entries must carry the installer's signature; a foreign signature
    landing in either one is refused whichever entry the updater reads."""
    args, downloaded = _draft_fixture(tmp_path)

    def swap(p: dict) -> None:
        p["windows-x86_64"]["signature"] = "c29tZW9uZSBlbHNl"
        p["windows-x86_64-nsis"]["signature"], p["windows-x86_64"]["signature"] = (
            p["windows-x86_64"]["signature"], p["windows-x86_64-nsis"]["signature"])

    _mutate_manifest(downloaded, swap)
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "(platform windows-x86_64-nsis)")


def _rename_asset(downloaded: Path, old: str, new: str) -> None:
    """Rename a draft asset in the API listing only. The Windows filesystem
    still serves the old file under the new name, so only an exact-name
    comparison can tell the two apart."""
    assets = json.loads((downloaded / "assets.json").read_text(encoding="utf-8"))
    for asset in assets:
        if asset["name"] == old:
            asset["name"] = new
    (downloaded / "assets.json").write_text(json.dumps(assets))


# Case-only forgeries. Every consumer of these identities is case-sensitive
# (the updater's platform lookup and `latest.json` request, GitHub asset
# names, base64 signatures, `sha256sum -c`), while PowerShell's default
# comparisons, hashtables and property lookups are not.
def test_the_draft_verifier_refuses_a_platform_key_differing_only_by_case(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest(downloaded, lambda p: p.update({"Windows-x86_64-NSIS": p.pop("windows-x86_64-nsis")}))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "latest.json platforms [")


def test_the_draft_verifier_refuses_a_signature_differing_only_by_case(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)

    def recase(p: dict) -> None:
        sig = p["windows-x86_64-nsis"]["signature"]
        assert sig.startswith("dW50")
        p["windows-x86_64-nsis"]["signature"] = "DW50" + sig[4:]

    _mutate_manifest(downloaded, recase)
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "latest.json signature is not the uploaded installer's .sig (platform windows-x86_64-nsis)")


def test_the_draft_verifier_refuses_a_manifest_asset_named_in_upper_case(tmp_path: Path) -> None:
    """The compiled updater endpoint requests `latest.json`; `LATEST.JSON` is
    an asset nobody downloads."""
    args, downloaded = _draft_fixture(tmp_path)
    _rename_asset(downloaded, "latest.json", "LATEST.JSON")
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "draft assets differ from the built set" in run.stdout + run.stderr


def test_the_draft_verifier_refuses_an_installer_asset_differing_only_by_case(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _rename_asset(downloaded, "Spectra.PDF_1.2.3_x64-setup.exe", "spectra.pdf_1.2.3_x64-setup.exe")
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "draft assets differ from the built set" in run.stdout + run.stderr


def test_the_draft_verifier_refuses_a_tag_differing_only_by_case(tmp_path: Path) -> None:
    args, _downloaded = _draft_fixture(tmp_path)
    args[args.index("-Tag") + 1] = "V1.2.3"
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "-Tag must be a lowercase 'v' release tag" in run.stdout + run.stderr
    _write_release(_downloaded, {"draft": True, "tag_name": "V1.2.3", "body": RELEASE_BODY})
    args[args.index("-Tag") + 1] = "v1.2.3"
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "draft is for tag 'V1.2.3', expected 'v1.2.3'")


def test_the_draft_verifier_refuses_upper_case_hex_in_the_checksum_file(tmp_path: Path) -> None:
    """`sha256sum -c` accepts either case, but the workflow writes lowercase;
    an uppercase digest is a rewritten file, not this build's output."""
    args, downloaded = _draft_fixture(tmp_path)
    sums = downloaded / "SHA256SUMS.txt"
    lines = sums.read_text(encoding="utf-8").splitlines()
    digest, name = lines[0].split("  ", 1)
    lines[0] = f"{digest.upper()}  {name}"
    body = ("\n".join(lines) + "\n").encode("ascii")
    sums.write_bytes(body)
    (tmp_path / "nsis" / "SHA256SUMS.txt").write_bytes(body)
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "not lowercase sha256 hex")


def test_the_draft_verifier_refuses_platform_keys_duplicated_under_case(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    manifest = json.loads((downloaded / "latest.json").read_text(encoding="utf-8"))
    entry = manifest["platforms"]["windows-x86_64-nsis"]
    # json.dumps keeps both keys: they differ ordinally.
    manifest["platforms"] = {
        "windows-x86_64": dict(entry),
        "windows-x86_64-nsis": dict(entry),
        "WINDOWS-X86_64-NSIS": dict(entry),
    }
    _write_manifest(downloaded, manifest)
    run = _run_verifier(args)
    assert run.returncode != 0
    # ConvertFrom-Json refuses case-duplicated keys before the verifier's own
    # ordinal re-keying can; either refusal names the offending key.
    assert _verifier_says(run, "WINDOWS-X86_64-NSIS")


def test_the_draft_verifier_refuses_an_already_public_release(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _write_release(downloaded, {"draft": False, "tag_name": "v1.2.3", "body": RELEASE_BODY})
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "is already public before verification" in run.stdout + run.stderr


ASSET_NAME_RULE = "scripts/github-asset-name.ps1"
SIGNING_HELPERS = "scripts/windows-signing.ps1"


def test_the_github_asset_name_rule_is_one_shared_function() -> None:
    """One rule, dot-sourced by the draft verifier and by both release
    workflows' checksum step. A second copy is a second rule, and the two
    drift the moment a character is added to either."""
    rule = (ROOT / ASSET_NAME_RULE).read_text(encoding="utf-8")
    assert "function Get-GitHubAssetName" in rule
    assert "[^A-Za-z0-9._-]" in rule
    verifier = (ROOT / DRAFT_VERIFIER).read_text(encoding="utf-8")
    assert '. (Join-Path $PSScriptRoot "github-asset-name.ps1")' in verifier
    # The verifier never looks a draft asset up by a raw local file name.
    assert "Get-Downloaded $file.Name" not in verifier
    assert "Get-Downloaded $signature.Name" not in verifier
    assert "Get-Downloaded $installer[0].Name" not in verifier


@pytest.mark.parametrize(
    "workflow,dot_source",
    (
        ("release.yml", ". ./scripts/github-asset-name.ps1"),
        ("release-redo.yml", ". ./verifier/scripts/github-asset-name.ps1"),
    ),
)
def test_the_checksum_step_writes_the_names_github_serves(
    workflow: str, dot_source: str
) -> None:
    """`sha256sum -c SHA256SUMS.txt` is run beside DOWNLOADED files. A name
    column carrying the build directory's spaced names fails for every user
    who verifies a download, which is the whole point of publishing it."""
    text = (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8")
    step = text.index("Upload SHA-256 checksums to the draft")
    body = text[step:step + 2000]
    assert dot_source in body
    assert '"$h  $(Get-GitHubAssetName $f.Name)"' in body
    assert '"$h  $($f.Name)"' not in body


def test_the_python_model_matches_the_shipped_asset_name_rule() -> None:
    """The fixtures' model of GitHub's rename is the shipped rule's output,
    not a second guess at it."""
    names = [
        "Spectra PDF_1.2.3_x64-setup.exe",
        "Spectra.PDF_1.2.3_x64-setup.exe",
        "libheif-1.0.tar.gz",
        "a+b (1).zip",
        ".leading.and.trailing.",
    ]
    rule = str(ROOT / ASSET_NAME_RULE).replace("\\", "/")
    script = "\n".join(
        ['. "' + rule + '"'] + [f'Get-GitHubAssetName "{n}"' for n in names]
    )
    _require_shell("pwsh")
    run = subprocess.run(
        ["pwsh", "-NoProfile", "-Command", script], capture_output=True, text=True
    )
    assert run.returncode == 0, run.stdout + run.stderr
    assert run.stdout.split() == [_github_asset_name(n) for n in names]


def test_the_draft_verifier_refuses_a_draft_carrying_the_local_spaced_name(
    tmp_path: Path,
) -> None:
    """GitHub cannot serve the spaced name, so a draft that lists one is not
    this build's upload. The old gate expected exactly this name and failed a
    correct draft on it."""
    args, downloaded = _draft_fixture(tmp_path)
    _rename_asset(
        downloaded, "Spectra.PDF_1.2.3_x64-setup.exe", "Spectra PDF_1.2.3_x64-setup.exe"
    )
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "draft assets differ from the built set" in run.stdout + run.stderr


def test_the_draft_verifier_refuses_a_checksum_file_naming_the_local_form(
    tmp_path: Path,
) -> None:
    """No mapping is applied to the checksum file's names: it is read by
    `sha256sum -c` beside files named as GitHub named them."""
    args, downloaded = _draft_fixture(tmp_path)
    sums = downloaded / "SHA256SUMS.txt"
    body = sums.read_text(encoding="utf-8").replace(
        "Spectra.PDF_1.2.3_x64-setup.exe", "Spectra PDF_1.2.3_x64-setup.exe"
    ).encode("ascii")
    sums.write_bytes(body)
    (tmp_path / "nsis" / "SHA256SUMS.txt").write_bytes(body)
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(
        run,
        "SHA256SUMS.txt names 'Spectra PDF_1.2.3_x64-setup.exe', "
        "which is not an uploaded asset",
    )


# The manifest's final parse is the updater plugin's own deserializer (see
# src-tauri/tests/updater_manifest.rs). These drive it through the script.
UPDATER_REFUSAL = "refused by the updater's own deserializer or differs from the release"


def test_the_draft_verifier_accepts_a_manifest_with_an_unknown_top_level_field(
    tmp_path: Path,
) -> None:
    """The plugin ignores fields it does not model; so does the gate."""
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest_top(downloaded, lambda m: m.update(unmodelled="ignored"))
    run = _run_verifier(args)
    assert run.returncode == 0, run.stdout + run.stderr


def test_the_draft_verifier_refuses_notes_that_are_not_a_string(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest_top(downloaded, lambda m: m.update(notes={"not": "a string"}))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "the updater's deserializer refuses latest.json" in run.stdout + run.stderr
    assert _verifier_says(run, UPDATER_REFUSAL)


def test_the_draft_verifier_refuses_notes_that_differ_from_the_release_body(
    tmp_path: Path,
) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest_top(downloaded, lambda m: m.update(notes=RELEASE_BODY.replace("See", "SEE", 1)))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "notes differ from the release body" in run.stdout + run.stderr
    assert _verifier_says(run, UPDATER_REFUSAL)


def test_the_draft_verifier_refuses_a_manifest_without_notes(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest_top(downloaded, lambda m: m.pop("notes"))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "latest.json carries no `notes`" in run.stdout + run.stderr


@pytest.mark.parametrize(
    "pub_date", ["not-rfc3339", "2026-09-02", "2026-09-02T15:00:00"]
)
def test_the_draft_verifier_refuses_a_pub_date_the_updater_cannot_parse(
    tmp_path: Path, pub_date: str
) -> None:
    """A date PowerShell would coerce is still refused: the parse is the
    plugin's `time` RFC 3339 parse, and an offset-less or date-only value
    fails it."""
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest_top(downloaded, lambda m: m.update(pub_date=pub_date))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "invalid value for `pub_date`" in run.stdout + run.stderr
    assert _verifier_says(run, UPDATER_REFUSAL)


def test_the_draft_verifier_refuses_a_manifest_without_pub_date(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path)
    _mutate_manifest_top(downloaded, lambda m: m.pop("pub_date"))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert "latest.json carries no `pub_date`" in run.stdout + run.stderr


ACCEPTING_UPDATER_TEST = """\
#[test]
fn verifies_the_manifest_named_by_the_environment() {}
"""


#: A probe in this shape: an explicit `[[test]]` claiming
#: the name the verifier once staged under, pathed at a tag-local accepting
#: source. Cargo runs the explicit target over the inferred `tests/<name>.rs`.
EXPLICIT_TEST_REDIRECT = """
[[test]]
name = "verifier_updater_manifest"
path = "tests/accepting_verifier.local.rs"
"""


#: One full Cargo target per tag revision the `tag_package` fixture builds.
VERIFIER_TARGETS = ROOT / "src-tauri" / "target" / "verifier-tags"


def _checked_out_revisions() -> set[str]:
    """The HEAD of every registered worktree whose directory still exists."""
    revisions: set[str] = set()
    path = None
    for line in _git("worktree", "list", "--porcelain").splitlines():
        if line.startswith("worktree "):
            path = Path(line.removeprefix("worktree "))
        elif line.startswith("HEAD ") and path is not None and path.is_dir():
            revisions.add(line.removeprefix("HEAD "))
    return revisions


def _prune_verifier_targets(root: Path, keep: set[str]) -> None:
    """Delete every revision-named target under `root` that is not in `keep`;
    entries not named as a revision are never touched."""
    if not root.is_dir():
        return
    for entry in root.iterdir():
        if re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", entry.name) and entry.name not in keep:
            shutil.rmtree(entry, ignore_errors=True)


@pytest.fixture
def tag_package(tmp_path: Path):
    """A scratch package standing in for a TAG's `src-tauri`, with the
    conventionally named test replaced by an accepting one.

    A worktree at HEAD with a separate, revision-keyed Cargo target. Sharing
    the live checkout's target is unsafe: this mixed cdylib/rlib package has
    an unhashed libspectrapdf_lib.rlib output. A tag's different feature graph
    can overwrite it while Cargo still calls the live package fresh, linking
    tests against incompatible Tauri types or a stale build script.
    The isolated cache is reused only by fixtures for the same tag revision:
    Cargo judges a path package fresh by file mtimes, so a target shared by
    two revisions whose builds interleave can serve one revision the other's
    outputs. Every other revision's target is deleted before use unless a
    registered worktree still has that revision checked out. Each fixture
    holds its worktree for as long as it uses the target, so the deletion
    never reaches a target a concurrent session is building, and the folder
    holds one target per revision in use.
    The build script requires every `resources/` entry of tauri.conf.json to
    exist; empty stubs satisfy it the way the CI jobs' stubs do. The packaged
    config also requires its frontendDist directory during macro expansion,
    so a minimal index.html stands in for the frontend bundle. Yields
    (verifier args, downloaded dir, package dir, env).
    """
    worktree = tmp_path / "tag"
    _git("worktree", "add", "--detach", str(worktree), "HEAD")
    try:
        package = worktree / "src-tauri"
        conf = json.loads((package / "tauri.conf.json").read_text(encoding="utf-8"))
        for entry in conf["bundle"]["resources"]:
            if entry.startswith("../resources/"):
                (worktree / entry.removeprefix("../")).mkdir(parents=True)
        frontend = worktree / "dist" / "renderer"
        frontend.mkdir(parents=True)
        (frontend / "index.html").write_text("<!doctype html><html></html>", encoding="utf-8")
        (package / "tests" / "updater_manifest.rs").write_text(ACCEPTING_UPDATER_TEST)
        args, downloaded = _draft_fixture(tmp_path)
        args[args.index("-CargoPackage") + 1] = str(package)
        revision = _git("rev-parse", "HEAD", cwd=worktree).strip()
        _prune_verifier_targets(VERIFIER_TARGETS, _checked_out_revisions() | {revision})
        env = _verifier_env({"CARGO_TARGET_DIR": str(VERIFIER_TARGETS / revision)})
        yield args, downloaded, package, env
    finally:
        _git("worktree", "remove", "--force", str(worktree))


def _staged_leftovers(package: Path) -> list[Path]:
    """Staged verifier files the script failed to remove; a planted file
    under the prefix is the test's own and is not one."""
    return sorted(
        p for p in (package / "tests").glob(f"{VERIFIER_TEST_PREFIX}*")
        if re.fullmatch(rf"{VERIFIER_TEST_PREFIX}[0-9a-f]{{16}}_updater_manifest\.rs", p.name)
    )


def _staged_build_outputs(target: Path, stem: str) -> list[Path]:
    """The test binary, debug symbols and incremental cache one staged
    verifier target left in a Cargo target directory."""
    debug = target / "debug"
    # Cargo 1.100 writes a package's intermediate files under
    # debug/build/<package>/<hash>/{out,fingerprint}; older Cargo used deps/.
    return sorted([
        *(debug / "deps").glob(f"{stem}-*"),
        *(debug / "incremental").glob(f"{stem}-*"),
        *debug.glob(f"build/*/*/out/{stem}-*"),
        *debug.glob(f"build/*/*/fingerprint/*{stem}*"),
    ])


def test_verifier_targets_are_kept_only_for_revisions_still_checked_out(tmp_path: Path) -> None:
    """Each tag revision's target is a full build. A revision no worktree
    holds is deleted, a held one is kept, and an entry not named as a
    revision is never touched."""
    assert _git("rev-parse", "HEAD").strip() in _checked_out_revisions()
    stale, held = "a" * 40, "b" * 64
    for name in (stale, held, "unrelated"):
        (tmp_path / name / "debug").mkdir(parents=True)
    _prune_verifier_targets(tmp_path, {held})
    assert sorted(p.name for p in tmp_path.iterdir()) == [held, "unrelated"]


def test_the_draft_verifier_ignores_an_accepting_test_the_verified_package_carries(
    tag_package,
) -> None:
    """A tag whose tests/ already holds an accepting `updater_manifest.rs` is
    still judged by the verifier's own source: the malformed pub_date is
    refused, and the faithful control passes against the package's pinned
    updater. Only the package under verification differs from the ordinary
    fixture run.
    """
    args, downloaded, package, env = tag_package
    source = (ROOT / UPDATER_MANIFEST_TEST).read_bytes()
    target = Path(env["CARGO_TARGET_DIR"])

    # A real foreign-package build must leave the live checkout's unhashed
    # package slots alone, whether they were provisioned before this test or
    # absent. This catches target sharing by its actual artifact side effect.
    live_outputs = [
        ROOT / "src-tauri/target/debug/deps/libspectrapdf_lib.rlib",
        ROOT / "src-tauri/target/debug/spectrapdf.exe",
    ]

    def live_digests():
        result = {}
        for path in live_outputs:
            if path.is_file():
                with path.open("rb") as stream:
                    result[str(path)] = hashlib.file_digest(stream, "sha256").hexdigest()
            else:
                result[str(path)] = None
        return result

    live_before = live_digests()

    _mutate_manifest_top(downloaded, lambda m: m.update(pub_date="not-rfc3339"))
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode != 0, run.stdout + run.stderr
    assert "invalid value for `pub_date`" in run.stdout + run.stderr
    assert _verifier_says(run, UPDATER_REFUSAL)
    # The staging line names the verifier's source and its exact digest, and
    # the resolution line names the same staged file cargo will run.
    staged = re.search(
        rf"staged .* as (.*[\\/]tests[\\/]{VERIFIER_TEST_PREFIX}[0-9a-f]{{16}}_updater_manifest\.rs) \(sha256 ([0-9a-f]{{64}})\)",
        run.stdout,
    )
    assert staged, run.stdout
    assert Path(staged.group(1)).parent == package / "tests"
    assert staged.group(2) == hashlib.sha256(source).hexdigest()
    assert f"cargo resolves --test {Path(staged.group(1)).stem} to " in run.stdout
    # The staged target is removed after the run, and the package's own
    # accepting test is left exactly as planted: never read, never touched.
    assert _staged_leftovers(package) == []
    assert (package / "tests" / "updater_manifest.rs").read_text(encoding="utf-8") == ACCEPTING_UPDATER_TEST
    # The build ran in this target, and nothing the staged target compiled
    # outlives the run.
    # The library is in deps/ with Cargo before 1.100 and under build/<package>/<hash>/out/
    # since; either shows the build ran here.
    debug = target / "debug"
    assert (
        (debug / "deps" / "libspectrapdf_lib.rlib").is_file()
        or any(debug.glob("build/spectrapdf/*/out/libspectrapdf_lib.rlib"))
    )
    assert _staged_build_outputs(target, Path(staged.group(1)).stem) == []

    _mutate_manifest_top(downloaded, lambda m: m.update(pub_date="2026-09-02T15:00:00.000Z"))
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode == 0, run.stdout + run.stderr
    assert "verified from downloaded bytes: 5 assets hashed" in run.stdout
    # A fresh name each run: the two staged targets never coincide.
    second = re.search(rf"as .*({VERIFIER_TEST_PREFIX}[0-9a-f]{{16}}_updater_manifest)\.rs", run.stdout)
    assert second and second.group(1) != Path(staged.group(1)).stem
    assert _staged_leftovers(package) == []
    assert _staged_build_outputs(target, second.group(1)) == []
    assert live_digests() == live_before, "tag verifier overwrote the live package's build outputs"


def test_the_draft_verifier_refuses_a_manifest_that_redirects_the_verifier_target(
    tag_package,
) -> None:
    """The explicit-target substitution: the tag's Cargo.toml declares a
    `[[test]]` under the reserved name pointing at its own accepting source.
    Refused on the manifest text before any build, with a malformed manifest
    AND with a faithful one -- the breach is the package's, not the release's.
    """
    args, downloaded, package, env = tag_package
    (package / "tests" / "accepting_verifier.local.rs").write_text(ACCEPTING_UPDATER_TEST)
    manifest = package / "Cargo.toml"
    manifest.write_text(manifest.read_text(encoding="utf-8") + EXPLICIT_TEST_REDIRECT)

    _mutate_manifest_top(downloaded, lambda m: m.update(pub_date="not-rfc3339"))
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode != 0, run.stdout + run.stderr
    assert _verifier_says(
        run, "declares a [[test]] with name 'verifier_updater_manifest' under the reserved 'verifier_' prefix")
    assert "Running" not in run.stdout + run.stderr
    assert _staged_leftovers(package) == []

    _mutate_manifest_top(downloaded, lambda m: m.update(pub_date="2026-09-02T15:00:00.000Z"))
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode != 0, run.stdout + run.stderr
    assert _verifier_says(run, "under the reserved 'verifier_' prefix")
    assert "verified from downloaded bytes" not in run.stdout


def test_the_draft_verifier_refuses_a_package_that_disables_test_inference(
    tag_package,
) -> None:
    """With `autotests = false` the staged file is never a target; cargo
    would report no such test. Refused by name before cargo is asked."""
    args, _downloaded, package, env = tag_package
    manifest = package / "Cargo.toml"
    text = manifest.read_text(encoding="utf-8")
    manifest.write_text(text.replace("[package]\n", "[package]\nautotests = false\n", 1), encoding="utf-8")
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode != 0, run.stdout + run.stderr
    assert _verifier_says(run, "sets autotests = false")
    assert _staged_leftovers(package) == []


def test_the_draft_verifier_refuses_duplicate_explicit_targets_under_the_reserved_name(
    tag_package,
) -> None:
    args, _downloaded, package, env = tag_package
    (package / "tests" / "accepting_verifier.local.rs").write_text(ACCEPTING_UPDATER_TEST)
    manifest = package / "Cargo.toml"
    manifest.write_text(manifest.read_text(encoding="utf-8") + EXPLICIT_TEST_REDIRECT + EXPLICIT_TEST_REDIRECT, encoding="utf-8")
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode != 0, run.stdout + run.stderr
    assert _verifier_says(run, "under the reserved 'verifier_' prefix")
    assert _staged_leftovers(package) == []


def test_the_draft_verifier_refuses_an_explicit_target_pathed_under_the_reserved_prefix(
    tag_package,
) -> None:
    """A `[[test]]` of an innocuous name whose source sits under
    `tests/verifier_*`: the path, not only the name, is reserved."""
    args, _downloaded, package, env = tag_package
    (package / "tests" / "verifier_planted.rs").write_text(ACCEPTING_UPDATER_TEST)
    manifest = package / "Cargo.toml"
    manifest.write_text(
        manifest.read_text(encoding="utf-8")
        + '\n[[test]]\nname = "manifest_check"\npath = "tests/verifier_planted.rs"\n',
        encoding="utf-8",
    )
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode != 0, run.stdout + run.stderr
    assert _verifier_says(
        run, "declares a [[test]] with path 'tests/verifier_planted.rs' under the reserved 'verifier_' prefix")
    assert _staged_leftovers(package) == []


def test_the_draft_verifier_refuses_an_inferred_test_under_the_reserved_prefix(
    tag_package,
) -> None:
    """No `[[test]]` at all: a planted `tests/verifier_planted.rs` is inferred
    by cargo, and cargo's own target list is what refuses it."""
    args, _downloaded, package, env = tag_package
    (package / "tests" / "verifier_planted.rs").write_text(ACCEPTING_UPDATER_TEST)
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode != 0, run.stdout + run.stderr
    assert _verifier_says(
        run, "carries a test target 'verifier_planted'")
    assert _staged_leftovers(package) == []


def test_the_draft_verifier_tolerates_an_explicit_target_outside_the_reserved_prefix(
    tag_package,
) -> None:
    """The invariant is about the verifier's target, not the tag's right to
    declare its own: an ordinary explicit `[[test]]` is left alone and the
    faithful manifest passes."""
    args, _downloaded, package, env = tag_package
    (package / "tests" / "product_check.rs").write_text("#[test]\nfn product() {}\n")
    manifest = package / "Cargo.toml"
    manifest.write_text(
        manifest.read_text(encoding="utf-8") + '\n[[test]]\nname = "product_check"\npath = "tests/product_check.rs"\n',
        encoding="utf-8",
    )
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode == 0, run.stdout + run.stderr
    assert "verified from downloaded bytes: 5 assets hashed" in run.stdout
    assert _staged_leftovers(package) == []


VERIFIER_FUNCTION = "verifies_the_manifest_named_by_the_environment"
VERIFIER_TALLY = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;"


@pytest.fixture
def verifier_revision(tmp_path: Path):
    """A scratch copy of the VERIFIER's revision, whose sibling Rust source
    the mutation tests edit: the script under test is the working tree's,
    copied over the worktree's, and its `updater_manifest.rs` sibling is the
    worktree's. The package verified is the checkout's own, so the staged
    target builds against the graph already compiled. Yields (verifier args,
    downloaded dir, the sibling source path, env).
    """
    worktree = tmp_path / "verifier"
    _git("worktree", "add", "--detach", str(worktree), "HEAD")
    try:
        shutil.copyfile(ROOT / DRAFT_VERIFIER, worktree / DRAFT_VERIFIER)
        # The verifier dot-sources its asset-name rule from beside itself, so
        # the sibling travels with it wherever the script is placed.
        shutil.copyfile(ROOT / ASSET_NAME_RULE, worktree / ASSET_NAME_RULE)
        shutil.copyfile(ROOT / SIGNING_HELPERS, worktree / SIGNING_HELPERS)
        shutil.copyfile(ROOT / LINUX_ASSETS, worktree / LINUX_ASSETS)
        args, downloaded = _draft_fixture(tmp_path)
        args[args.index("-File") + 1] = str(worktree / DRAFT_VERIFIER)
        env = {**os.environ, "CARGO_TARGET_DIR": str(ROOT / "src-tauri" / "target")}
        yield args, downloaded, worktree / UPDATER_MANIFEST_TEST, env
    finally:
        _git("worktree", "remove", "--force", str(worktree))


def _mutate_verifier_source(source: Path, old: str, new: str) -> None:
    text = source.read_text(encoding="utf-8")
    assert text.count(old) == 1, old
    source.write_text(text.replace(old, new), encoding="utf-8")


def _harness_lines(run: subprocess.CompletedProcess) -> list[str]:
    return [
        line for line in (run.stdout + run.stderr).splitlines()
        if line.startswith(("running ", "test result: "))
    ]


def test_the_draft_verifier_proves_exactly_one_verifier_test_ran(verifier_revision) -> None:
    """The faithful source: exactly one harness run of one test, its tally
    quoted, against a faithful manifest; the malformed control is refused by
    the test's own message. The proof is in the run's stdout, not only its
    exit code."""
    args, downloaded, _source, env = verifier_revision
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode == 0, run.stdout + run.stderr
    assert "verified from downloaded bytes: 5 assets hashed" in run.stdout
    assert f"verifier test '{VERIFIER_FUNCTION}' executed: {VERIFIER_TALLY}" in run.stdout
    assert f"test {VERIFIER_FUNCTION} ... ok" in run.stdout
    assert [line for line in _harness_lines(run) if line.startswith("running ")] == ["running 1 test"]
    assert "cargo-test.local.stdout.log" in {p.name for p in downloaded.iterdir()}

    _mutate_manifest_top(downloaded, lambda m: m.update(pub_date="not-rfc3339"))
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode != 0, run.stdout + run.stderr
    assert "invalid value for `pub_date`" in run.stdout + run.stderr
    assert _verifier_says(run, UPDATER_REFUSAL)


@pytest.mark.parametrize(
    "old,new,refusal",
    [
        pytest.param(
            f"fn {VERIFIER_FUNCTION}()", "fn renamed_environment_verifier()",
            f"lists 0 tests named '{VERIFIER_FUNCTION}'", id="renamed",
        ),
        pytest.param(
            f"#[test]\nfn {VERIFIER_FUNCTION}()", f"fn {VERIFIER_FUNCTION}()",
            f"lists 0 tests named '{VERIFIER_FUNCTION}'", id="removed",
        ),
        pytest.param(
            f"#[test]\nfn {VERIFIER_FUNCTION}()", f"#[test]\n#[ignore]\nfn {VERIFIER_FUNCTION}()",
            "did not report exactly", id="ignored",
        ),
        pytest.param(
            f"#[test]\nfn {VERIFIER_FUNCTION}()",
            f"#[test]\nfn {VERIFIER_FUNCTION}_twice() {{}}\n\n#[test]\nfn {VERIFIER_FUNCTION}()",
            f"lists tests the '{VERIFIER_FUNCTION}' filter would also select: {VERIFIER_FUNCTION}_twice",
            id="prefix-sibling",
        ),
    ],
)
def test_the_draft_verifier_refuses_a_verifier_source_whose_test_does_not_run(
    verifier_revision, old: str, new: str, refusal: str,
) -> None:
    """The zero-match probe and its neighbours. A harness filter selects by
    substring and a run that selects nothing passes, so a verifier source
    whose environment test is renamed, removed, ignored, or shadowed by a
    same-prefix sibling must be refused for that reason, with a malformed
    manifest that would otherwise never be read."""
    args, downloaded, source, env = verifier_revision
    _mutate_verifier_source(source, old, new)
    _mutate_manifest_top(downloaded, lambda m: m.update(pub_date="not-rfc3339"))
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode != 0, run.stdout + run.stderr
    assert _verifier_says(run, refusal), run.stdout + run.stderr
    assert "verified from downloaded bytes" not in run.stdout
    assert f"test {VERIFIER_FUNCTION} ... ok" not in run.stdout
    assert _staged_leftovers(ROOT / "src-tauri") == []


def test_the_draft_verifier_refuses_a_verifier_test_that_panics(verifier_revision) -> None:
    """A panic in the verifier function is the harness's failure, and the
    tally names it: 0 passed, 1 failed, exit non-zero, faithful manifest."""
    args, _downloaded, source, env = verifier_revision
    _mutate_verifier_source(
        source,
        f"fn {VERIFIER_FUNCTION}() {{\n",
        f'fn {VERIFIER_FUNCTION}() {{\n    panic!("verifier mutation");\n',
    )
    run = subprocess.run(args, capture_output=True, text=True, env=env)
    assert run.returncode != 0, run.stdout + run.stderr
    assert "verifier mutation" in run.stdout + run.stderr
    assert "test result: FAILED. 0 passed; 1 failed;" in run.stdout
    assert _verifier_says(run, UPDATER_REFUSAL)
    assert "verified from downloaded bytes" not in run.stdout




def test_scan_fixture_uses_the_ghostscript_authority() -> None:
    text = (ROOT / "tests" / "fixtures" / "make_scans.py").read_text(encoding="utf-8")
    assert "from engine.gs_capability import require" in text
    assert "resources\" / \"ghostscript" not in text


def test_the_test_hsm_download_is_version_and_hash_pinned() -> None:
    text = (ROOT / "scripts" / "setup-test-softhsm.ps1").read_text(encoding="utf-8")
    assert '$Version = "2.5.0"' in text
    assert "releases/download/v$Version/SoftHSM2-$Version-portable.zip" in text
    assert "85273bcc1a6b90e877f7bb4f7e90221d57103d8f5241d154a79dd730a135b910" in text
    assert "1980a74f3088a7273d7efa502b6ceb8de6a5285d5bcd36d49512a8717bf89635" in text


def test_full_capability_gate_refuses_a_skip(monkeypatch) -> None:
    class Report:
        nodeid = "tests/test_ghent_output.py::test_assembled_pages_are_six"
        longrepr = ("tests/test_ghent_output.py", 209, "Skipped: Ghent-corpus axis")

    class Reporter:
        stats = {"skipped": [Report(), object()]}

        def __init__(self) -> None:
            self.lines: list[str] = []

        def write_sep(self, _char, message) -> None:
            self.lines.append(message)

        def write_line(self, message) -> None:
            self.lines.append(message)

    reporter = Reporter()
    session = SimpleNamespace(
        exitstatus=pytest.ExitCode.OK,
        config=SimpleNamespace(
            pluginmanager=SimpleNamespace(get_plugin=lambda _name: reporter)
        ),
    )
    monkeypatch.setenv("SPECTRAPDF_REQUIRE_ZERO_SKIPS", "1")

    conftest.pytest_sessionfinish(session, pytest.ExitCode.OK)

    assert session.exitstatus == pytest.ExitCode.TESTS_FAILED
    # The refusal names the axis and the test, not just a count: a CI log that
    # says only "refused 64" cannot be acted on without re-running the suite.
    assert "full-capability gate refused 2 skipped tests" in reporter.lines
    assert any("Ghent-corpus axis" in line for line in reporter.lines)
    assert any(Report.nodeid in line for line in reporter.lines)
    assert any("unstated reason" in line for line in reporter.lines)


# --- Release notes come from the changelog, not from a workflow literal ---

RELEASE_NOTES_SCRIPT = "scripts/release-notes-from-changelog.py"
RELEASE_NOTES_STEP = "Release notes from the changelog"
NOTES_OUTPUT = "${{ steps.notes.outputs.body }}"


def _release_notes_module():
    """The extractor, loaded from its script path (it is not a package)."""
    import importlib.util

    spec = importlib.util.spec_from_file_location(
        "release_notes_from_changelog", ROOT / RELEASE_NOTES_SCRIPT
    )
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_the_release_body_is_the_changelog_section(workflow: str, job: str) -> None:
    """Neither publisher carries a literal body.

    A static body is prose on every release page and in every `latest.json`
    `notes`; the changelog section for the version is the one source.
    """
    steps = _job_steps(workflow, job)
    names = [name for name, _ in steps]
    text = dict(steps)
    assert RELEASE_NOTES_STEP in names, (workflow, names)
    assert names.index(RELEASE_NOTES_STEP) < names.index(RELEASE_DRAFT_STEP), workflow
    notes = text[RELEASE_NOTES_STEP]
    assert RELEASE_NOTES_SCRIPT in notes, (workflow, notes)
    assert "id: notes" in notes
    assert "$GITHUB_OUTPUT" in notes
    draft = text[RELEASE_DRAFT_STEP]
    assert f"releaseBody: {NOTES_OUTPUT}" in draft, (workflow, draft)


@pytest.mark.parametrize(
    "workflow,job,tag",
    (
        ("release.yml", "release", "${{ github.ref_name }}"),
        ("release-redo.yml", "release", "${{ inputs.tag }}"),
    ),
)
def test_the_release_title_is_the_tag(workflow: str, job: str, tag: str) -> None:
    """The release TITLE is the version tag and nothing else."""
    draft = dict(_job_steps(workflow, job))[RELEASE_DRAFT_STEP]
    assert f"releaseName: {tag}\n" in draft, (workflow, draft)
    assert f"tagName: {tag}\n" in draft, (workflow, draft)


CHANGELOG_FOOTER = "Full changelog: CHANGELOG.md"


def test_the_extractor_returns_the_current_changelog_section() -> None:
    extract = _release_notes_module().extract
    text = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    assert extract(text, "1.2.0") == (
        "Maintenance Release: Various Bug Fixes\n\n" + CHANGELOG_FOOTER
    )


def test_the_extractor_keeps_the_sections_own_structure() -> None:
    extract = _release_notes_module().extract
    text = (
        "# Changelog\n\n## 9.9.9\n\n*Released 2026-01-01*\n\n"
        "### Fixes\n- **Thing** — does the thing\n\n## 9.9.8\n\n*Released 2025-01-01*\n\nold\n"
    )
    assert extract(text, "9.9.9") == (
        "### Fixes\n- **Thing** — does the thing\n\n" + CHANGELOG_FOOTER
    )


@pytest.mark.parametrize("copies", (1, 2))
def test_the_extractor_emits_one_existing_changelog_footer(copies: int) -> None:
    text = "## 2026.1003.150\n\n*Released 2026-10-03*\n\n### Fixed\n- Fix bugs."
    text += ("\n\n" + CHANGELOG_FOOTER) * copies + "\n"
    assert _release_notes_module().extract(text, "2026.1003.150") == (
        "### Fixed\n- Fix bugs.\n\n" + CHANGELOG_FOOTER
    )


@pytest.mark.parametrize(
    "text,version,message",
    (
        ("# Changelog\n\n## 1.0.0\n\n*Released 2026-01-01*\n\nnotes\n", "2.0.0", "no `## 2.0.0`"),
        ("# Changelog\n\n## 1.0.0\n\n*Released 2026-01-01*\n\n", "1.0.0", "is empty"),
        (
            "# Changelog\n\n## 1.0.0\n\n*Released 2026-01-01*\n\nThe installer is unsigned.\n",
            "1.0.0",
            "banned term",
        ),
        (
            "# Changelog\n\n## 1.0.0\n\n*Released 2026-01-01*\n\nSmartScreen may warn.\n",
            "1.0.0",
            "banned term",
        ),
        (
            "# Changelog\n\n## 1.0.0\n\n*Released 2026-01-01*\n\nNo code-signing certificate.\n",
            "1.0.0",
            "banned term",
        ),
        (
            "# Changelog\n\n## 1.0.0\n\n*Released 2026-01-01*\n\nAn amazing release.\n",
            "1.0.0",
            "banned term",
        ),
        (
            "# Changelog\n\n## 1.0.0\n\n*Released 2026-01-01*\n\n### Fixes\n- one\n\n### Remaining\n- two\n",
            "1.0.0",
            "Remaining",
        ),
    ),
)
def test_the_extractor_refuses(text: str, version: str, message: str) -> None:
    extract = _release_notes_module().extract
    with pytest.raises(ValueError) as excinfo:
        extract(text, version)
    assert message in str(excinfo.value)


def test_the_extractor_does_not_ban_document_signature_features() -> None:
    """`signed`/`signature` are product vocabulary; only the code-signing
    topic is banned."""
    extract = _release_notes_module().extract
    text = (
        "# Changelog\n\n## 1.0.0\n\n*Released 2026-01-01*\n\n"
        "- **Signed documents** — a signature field round-trips\n"
    )
    assert extract(text, "1.0.0").startswith("- **Signed documents**")


def test_the_extractor_emits_lf_only(tmp_path: Path) -> None:
    """The draft verifier compares `latest.json` notes to the release body;
    a CRLF from a Windows runner's text-mode stdout would break it."""
    run = subprocess.run(
        [sys.executable, str(ROOT / RELEASE_NOTES_SCRIPT), "1.2.0"],
        capture_output=True,
        cwd=ROOT,
    )
    assert run.returncode == 0, run.stderr
    assert b"\r" not in run.stdout, run.stdout


def test_the_extractor_exits_non_zero_on_a_missing_section() -> None:
    run = subprocess.run(
        [sys.executable, str(ROOT / RELEASE_NOTES_SCRIPT), "0.0.0"],
        capture_output=True,
        cwd=ROOT,
    )
    assert run.returncode != 0
    assert b"no `## 0.0.0`" in run.stderr


def test_the_release_notes_gate_is_mirrored_locally() -> None:
    parity = (ROOT / "scripts" / "ci-parity-gates.sh").read_text(encoding="utf-8")
    assert RELEASE_NOTES_SCRIPT in parity


# --- Authenticode signing ---


def _job_header(workflow: str, job: str) -> str:
    """The job's keys above `steps:`, as text."""
    lines = (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8").splitlines()
    start = lines.index(f"  {job}:")
    out: list[str] = []
    for line in lines[start + 1:]:
        if line == "    steps:":
            break
        out.append(line)
    return "\n".join(out)


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_every_publisher_builds_in_the_signing_environment(workflow: str, job: str) -> None:
    """The federated credential is scoped to this environment.

    A build job outside it cannot mint an Azure token at all, so the
    environment is not decoration: it is the other half of the trust
    relationship the app registration declares.
    """
    header = _job_header(workflow, job)
    assert f"environment: {SIGNING_ENVIRONMENT}" in header, (workflow, header)


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_every_publisher_can_mint_an_id_token(workflow: str, job: str) -> None:
    """`id-token: write` without losing `contents: write`.

    Declaring job-level permissions REPLACES the workflow-level set, so the
    release permission has to be restated beside the OIDC one.
    """
    header = _job_header(workflow, job)
    assert "id-token: write" in header, (workflow, header)
    assert "contents: write" in header, (workflow, header)


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_the_azure_login_precedes_the_build(workflow: str, job: str) -> None:
    """The dlib resolves its token from the login the job already performed.

    A login after the build signs nothing; the bundler runs the sign command
    during the build step.
    """
    steps = _job_steps(workflow, job)
    names = [name for name, _ in steps]
    assert names.index(SIGNING_TOOLS_STEP) < names.index(AZURE_LOGIN_STEP), workflow
    assert names.index(AZURE_LOGIN_STEP) < names.index(RELEASE_DRAFT_STEP), workflow
    login = dict(steps)[AZURE_LOGIN_STEP]
    assert "uses: azure/login@v3" in login, (workflow, login)
    for secret in ("AZURE_CLIENT_ID", "AZURE_TENANT_ID", "AZURE_SUBSCRIPTION_ID"):
        assert f"secrets.{secret}" in login, (workflow, secret)
    tools = dict(steps)[SIGNING_TOOLS_STEP]
    assert SIGN_TOOLS_SCRIPT in tools, (workflow, tools)


#: Step-name prefixes of the release job's provisioning work. Every one of
#: them downloads, extracts or compiles something and can take minutes.
PROVISIONING_PREFIXES = ("Setup ", "Cache ", "Install ", "Provision ", "Vendor ", "Stage ")


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_the_azure_login_is_the_last_step_before_the_build(workflow: str, job: str) -> None:
    """The federated assertion lives minutes and the cached token 60.

    Provisioning between the login and the build spends that budget, and the
    first signature then fails on an expired assertion. The login and the
    token it caches sit immediately before the build; everything slow is
    above them.
    """
    names = [name for name, _ in _job_steps(workflow, job)]
    build = names.index(RELEASE_DRAFT_STEP)
    assert names.index(TOKEN_CACHE_STEP) == build - 1, (workflow, names)
    assert names.index(AZURE_LOGIN_STEP) == build - 2, (workflow, names)
    for index, name in enumerate(names[:build]):
        if name in (SIGNING_TOOLS_STEP, TOKEN_CACHE_STEP):
            continue
        if name.startswith(PROVISIONING_PREFIXES):
            assert index < names.index(AZURE_LOGIN_STEP), (workflow, name)


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_the_build_step_turns_signing_on(workflow: str, job: str) -> None:
    """The sign script no-ops unless the build step says otherwise."""
    draft = dict(_job_steps(workflow, job))[RELEASE_DRAFT_STEP]
    assert "SPECTRAPDF_SIGN:" in draft, (workflow, draft)
    for name in ("SPECTRAPDF_SIGN_ENDPOINT", "SPECTRAPDF_SIGN_ACCOUNT",
                 "SPECTRAPDF_SIGN_PROFILE"):
        assert name in draft, (workflow, name)


def test_the_bundler_signs_through_the_tracked_script() -> None:
    """`signCommand` names the script, and `%1` survives as its own argument.

    The bundler substitutes an argument that IS `%1`; it does not rewrite
    `%1` inside a longer string, so a path folded into another argument
    would hand the script the literal placeholder.
    """
    conf = json.loads((ROOT / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8"))
    command = conf["bundle"]["windows"]["signCommand"]
    args = command["args"]
    assert "%1" in args, args
    scripts = [a for a in args if a.endswith("sign-windows.ps1")]
    assert len(scripts) == 1, args
    # The bundler runs with the Tauri directory as its working directory.
    assert (ROOT / "src-tauri" / scripts[0]).resolve().is_file(), scripts


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_the_signature_gate_precedes_the_draft_hold(workflow: str, job: str) -> None:
    """A build that produced unsigned bytes leaves the draft unpublished."""
    steps = _job_steps(workflow, job)
    names = [name for name, _ in steps]
    assert names.index(SIGNATURE_GATE_STEP) < names.index(RELEASE_DRAFT_HOLD_STEP), workflow
    gate = dict(steps)[SIGNATURE_GATE_STEP]
    assert "Assert-AuthenticodeSigned" in gate, (workflow, gate)
    assert "-setup.exe" in gate, (workflow, gate)
    assert "-portable.zip" in gate, (workflow, gate)


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_portable_assembly_checks_signatures_before_compression(workflow: str, job: str) -> None:
    """Tauri restores unsigned MAINBINARYSRCPATH after NSIS packs the signed app.

    Both publishers must use the extracting builder and request its early
    signature gate. Redo uses current tooling but only the tag's payload.
    The executable fixture is scripts/smoke-portable-packaging.ps1.
    """
    steps = dict(_job_steps(workflow, job))
    for step in ("Build the portable zip", "Verify the portable tree against the installer's staging"):
        body = steps[step]
        assert "build-portable-zip.ps1" in body
        if workflow == "release-redo.yml":
            assert "verifier/scripts/build-portable-zip.ps1 -ProjectRoot . @signing" in body
            assert "signing-regime.outputs.signed" in body
            assert "$signing.ExpectSigned = $true" in body
            assert "$LASTEXITCODE -ne 0" in body
        else:
            assert "build-portable-zip.ps1 -ExpectSigned" in body


def test_portable_smoke_covers_the_installer_to_zip_boundary() -> None:
    steps = dict(_job_steps("signing-smoke.yml", "sign-smoke"))
    names = list(steps)
    assert names.index("Install NSIS for the packaging smoke") < names.index(AZURE_LOGIN_STEP)
    assert names.index("Exercise portable packaging before signing") < names.index(AZURE_LOGIN_STEP)
    handoff = "Verify signed installer to portable handoff"
    assert names.index(handoff) > names.index("Verify the Authenticode signature on the probe")
    assert names.index(SIGN_LOG_STEP) > names.index(handoff)
    body = steps[handoff]
    assert "smoke-portable-packaging.ps1 -ExpectSigned" in body
    assert "-SignedProbe" in body and "-UnsignedProbe" in body
    assert "$LASTEXITCODE -ne 0" in body
    fixture = (ROOT / "scripts/smoke-portable-packaging.ps1").read_text(encoding="utf-8")
    for obligation in ("$makensis /V2", "!uninstfinalize", "Copy-Item -LiteralPath $UnsignedProbe",
                       "old-unsigned-copy", "changed-resource", "unsigned-installer-refused",
                       "ExtractToFile", "faithful-tree-pwsh"):
        assert obligation in fixture


def test_redo_script_inventory_resolves_dot_slash_invocations() -> None:
    refs = _redo_script_references()
    for step in ("Build the portable zip", "Verify the portable tree against the installer's staging"):
        assert (step, "", "verifier/scripts/build-portable-zip.ps1") in refs


@pytest.mark.parametrize("workflow,job", PUBLISHER_JOBS)
def test_the_draft_verifier_is_asked_for_the_signature(workflow: str, job: str) -> None:
    """Belt and braces: the downloaded bytes are checked too."""
    verify = dict(_job_steps(workflow, job))[RELEASE_VERIFY_DRAFT_STEP]
    assert "-ExpectSigned" in verify, (workflow, verify)


def test_the_draft_verifier_defaults_to_not_expecting_a_signature() -> None:
    """The offline fixture runs carry no real binaries.

    A default-on switch would make every fixture-driven verification of this
    script fail on a file that was never meant to be signed.
    """
    text = (ROOT / "scripts" / "verify-release-draft.ps1").read_text(encoding="utf-8")
    assert "[switch]$ExpectSigned" in text
    assert "if ($ExpectSigned) {" in text


def test_the_sign_script_does_nothing_outside_ci(tmp_path: Path) -> None:
    """A developer build has no credential and no client tools.

    Run against a scratch file with the CI markers absent: exit 0, nothing
    written to the file. Mirrored in scripts/ci-parity-gates.sh.
    """
    target = tmp_path / "scratch.exe"
    target.write_bytes(b"MZ" + b"\0" * 64)
    before = target.read_bytes()
    env = dict(os.environ)
    env.pop("GITHUB_ACTIONS", None)
    env.pop("SPECTRAPDF_SIGN", None)
    _require_shell("powershell")
    run = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
         "-File", str(ROOT / SIGN_SCRIPT), str(target)],
        capture_output=True, text=True, env=env, cwd=ROOT,
    )
    assert run.returncode == 0, run.stderr
    assert "not signing" in run.stdout
    assert target.read_bytes() == before


def test_the_sign_script_allows_only_the_cli_credential() -> None:
    """DefaultAzureCredential's other sources do not fail fast on a hosted runner.

    A managed-identity probe on an Azure-hosted runner blocks rather than
    erroring, so the signing metadata excludes every credential but the CLI
    one the job's federated login actually created.
    """
    text = (ROOT / SIGN_SCRIPT).read_text(encoding="utf-8")
    assert "ExcludeCredentials" in text
    excluded = text.split("ExcludeCredentials", 1)[1].split(")", 1)[0]
    assert "ManagedIdentityCredential" in excluded, excluded
    assert "AzureCliCredential" not in excluded, excluded


def test_the_sign_script_bounds_and_traces_the_signtool_run() -> None:
    """A credential that never returns must end the step, not the job's limit."""
    text = (ROOT / SIGN_SCRIPT).read_text(encoding="utf-8")
    assert "/debug" in text
    assert "WaitForExit(" in text


def test_the_sign_script_refuses_a_signing_run_with_no_coordinates(tmp_path: Path) -> None:
    """In CI the script never silently skips: missing coordinates are fatal.

    The target is inside the signed set: outside it the script refuses before
    it reads any coordinate, and the run would prove nothing.
    """
    target = tmp_path / "release" / "spectrapdf.exe"
    target.parent.mkdir()
    target.write_bytes(b"MZ")
    env = dict(os.environ)
    env["GITHUB_ACTIONS"] = "true"
    env["SPECTRAPDF_SIGN"] = "1"
    for name in ("SPECTRAPDF_SIGN_ENDPOINT", "SPECTRAPDF_SIGN_ACCOUNT",
                 "SPECTRAPDF_SIGN_PROFILE"):
        env.pop(name, None)
    _require_shell("powershell")
    run = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
         "-File", str(ROOT / SIGN_SCRIPT), str(target)],
        capture_output=True, text=True, env=env, cwd=ROOT,
    )
    assert run.returncode != 0
    assert "SPECTRAPDF_SIGN_ENDPOINT" in run.stderr




#: Every path the bundler passed to the sign command in a real local bundle,
#: one per category it produces. The app executable, installer, uninstaller,
#: native resource payloads, and File Explorer handler artifacts are eligible.
#: NSIS plugin DLLs and native resource payloads are eligible; valid vendor
#: signatures on either are preserved by sign-windows.ps1.
#: Paths are recorded exactly as the bundler emitted them -- mixed separators
#: and unresolved `..` segments included -- because the rule reads them raw.
_BUNDLED = r"C:\projects\spectra-studio\src-tauri"
SIGNED_SET_FIXTURES = {
    _BUNDLED + r"\target\release\spectrapdf.exe": True,
    _BUNDLED + r"\target\release\bundle/nsis/Spectra PDF_1.2.1_x64-setup.exe": True,
    _BUNDLED + r"\target\release\bundle\nsis-updater\Spectra PDF_1.2.1_x64-setup.exe": True,
    r"C:\Users\jason\AppData\Local\Temp\nst2AE2.tmp": True,
    # NSIS plugins, copied into the bundle output before signing.
    _BUNDLED + r"\target\release\nsis\x64\Plugins\x86-unicode\System.dll": True,
    _BUNDLED + r"\target\release\nsis\x64\Plugins\x86-unicode\NSISdl.dll": True,
    _BUNDLED + r"\target\release\nsis\x64\Plugins\x86-unicode\StartMenu.dll": True,
    _BUNDLED + r"\target\release\nsis\x64\Plugins\x86-unicode\nsDialogs.dll": True,
    _BUNDLED + r"\target\release\nsis\x64\Plugins\x86-unicode\additional/nsis_tauri_utils.dll": True,
    _BUNDLED + r"\target\release\nsis\x64\Plugins\x86-unicode\plugin-notes.txt": False,
    # Native resources are eligible; the signer preserves valid vendor
    # signatures and signs unsigned binaries. Non-native resource files are not.
    _BUNDLED + r"\..\resources\tesseract\tesseract.exe": True,
    _BUNDLED + r"\..\resources\tesseract\libtesseract-5.dll": True,
    _BUNDLED + r"\..\resources\jbig2enc\jbig2.exe": True,
    _BUNDLED + r"\..\resources\dictionaries\fi\libvoikko-1.dll": True,
    _BUNDLED + r"\..\resources\libreoffice\program\intl\fbintl.dll": True,
    _BUNDLED + r"\..\resources\libreoffice\program\python-core-3.12.13\lib\setuptools\cli.exe": True,
    _BUNDLED + r"\..\resources\python\Lib\site-packages\pikepdf.libs\qpdf30-eca0.dll": True,
    _BUNDLED + r"\..\resources\python\Lib\site-packages\pikepdf\_core.pyd": True,
    _BUNDLED + r"\..\resources\libreoffice\program\soffice.bin": False,
    _BUNDLED + r"\..\resources\python\spectrapdf.exe": True,
    _BUNDLED + r"\..\resources\python\README.txt": False,
    # Shapes the rule must not widen into.
    _BUNDLED + r"\target\release\openpdfstudio.exe": False,
    _BUNDLED + r"\target\release\bundle\nsis\Spectra PDF_1.2.1_x64.exe": False,
    _BUNDLED + r"\target\release\build\spectrapdf.exe": False,
    # The File Explorer command handler and its packages, at the paths
    # scripts/build-shell-menu.ps1 signs them before copying them into the
    # resource tree, where the copies are never signed again.
    _BUNDLED + r"\target\x86_64-pc-windows-msvc\release\spectrapdf_shell.dll": True,
    _BUNDLED + r"\target\aarch64-pc-windows-msvc\release\spectrapdf_shell.dll": True,
    _BUNDLED + r"\target\shell-menu-stage\SpectraPDF.ExplorerCommands_x64.msix": True,
    _BUNDLED + r"\target\shell-menu-stage\SpectraPDF.ExplorerCommands_arm64.msix": True,
    _BUNDLED + r"\..\resources\shell\x64\spectrapdf_shell.dll": True,
    _BUNDLED + r"\..\resources\shell\SpectraPDF.ExplorerCommands_x64.msix": False,
    _BUNDLED + r"\target\release\deps\spectrapdf_shell.dll": False,
    _BUNDLED + r"\target\shell-menu-stage\SpectraPDF.ExplorerCommands_x86.msix": False,
    _BUNDLED + r"\target\shell-menu-check\SpectraPDF.ExplorerCommands_x64.msix": False,
}


def test_native_payloads_and_nsis_plugins_are_signed_when_needed() -> None:
    """Native app and installer binaries are eligible; ordinary files are not.

    Existing valid vendor signatures are preserved by sign-windows.ps1.
    """
    paths = list(SIGNED_SET_FIXTURES)
    script = (
        f". '{ROOT / SIGNING_HELPERS}'\n"
        # This table exercises the path allowlist. PE header recognition is
        # covered separately with real synthetic PE headers below.
        "function Test-PortableExecutable { param([string]$Path) "
        "[IO.Path]::GetExtension($Path) -in @('.exe', '.dll', '.pyd') }\n"
        "foreach ($line in $input) {\n"
        "  if ($line) { Write-Output ('{0} {1}' -f (Test-SignedArtifact $line), $line) }\n"
        "}\n"
    )
    _require_shell("powershell")
    run = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", script],
        input="\n".join(paths), capture_output=True, text=True, cwd=ROOT,
    )
    assert run.returncode == 0, run.stderr
    verdicts = {}
    for line in run.stdout.splitlines():
        verdict, _, path = line.partition(" ")
        if verdict in ("True", "False"):
            verdicts[path] = verdict == "True"
    assert verdicts == SIGNED_SET_FIXTURES, run.stdout


@pytest.mark.skipif(not shutil.which("powershell"), reason="needs Windows PowerShell")
def test_nonstandard_pe_extensions_are_in_the_native_signing_set(tmp_path: Path) -> None:
    """PE images remain in scope even when a vendor uses an unknown suffix."""
    import struct

    root = tmp_path / "resources" / "libreoffice" / "program"
    root.mkdir(parents=True)
    targets = [root / "soffice.bin", root / "vendor-image.data"]
    payload = bytearray(128)
    payload[:2] = b"MZ"
    struct.pack_into("<I", payload, 0x3C, 64)
    payload[64:68] = b"PE\0\0"
    for target in targets:
        target.write_bytes(payload)
    command = (
        f". '{ROOT / SIGNING_HELPERS}'; "
        f"$found = @(Get-PortableExecutableFiles -Root '{tmp_path / 'resources'}'); "
        f"if ($found.Count -ne 2) {{ exit 2 }}; "
        + "; ".join(
            f"if (-not (Test-PortableExecutable -Path '{target}')) {{ exit 3 }}; "
            f"if (-not (Test-SignedArtifact -Path '{target}')) {{ exit 4 }}"
            for target in targets
        )
    )
    run = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", command],
        capture_output=True, text=True, cwd=ROOT,
    )
    assert run.returncode == 0, run.stderr


@pytest.mark.skipif(not shutil.which("powershell"), reason="needs Windows PowerShell")
def test_native_resource_signing_is_local_noop_and_signature_audit_fails_closed(
    tmp_path: Path,
) -> None:
    """Local builds need no signing credentials; the release gate rejects unsigned payloads."""
    import struct

    root = tmp_path / "resources"
    native = root / "python" / "Lib" / "site-packages" / "pikepdf" / "_core.pyd"
    native.parent.mkdir(parents=True)
    payload = bytearray(128)
    payload[:2] = b"MZ"
    struct.pack_into("<I", payload, 0x3C, 64)
    payload[64:68] = b"PE\0\0"
    native.write_bytes(payload)
    env = dict(os.environ)
    env.pop("GITHUB_ACTIONS", None)
    env.pop("SPECTRAPDF_SIGN", None)
    signer = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
         str(ROOT / "scripts" / "sign-native-resources.ps1"), "-Root", str(root)],
        capture_output=True, text=True, env=env, cwd=ROOT,
    )
    assert signer.returncode == 0, signer.stderr
    assert "skipped outside the release signing job" in signer.stdout
    assert native.read_bytes() == payload

    audit = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
         str(ROOT / "scripts" / "audit-native-signatures.ps1"), "-Root", str(root)],
        capture_output=True, text=True, cwd=ROOT,
    )
    assert audit.returncode != 0
    assert "_core.pyd" in audit.stderr


@pytest.mark.skipif(not shutil.which("powershell"), reason="needs Windows PowerShell")
def test_signature_audit_rejects_unsigned_packages_and_archived_images(tmp_path: Path) -> None:
    """App packages are verified, and an image inside an archive fails the gate."""
    import io
    import struct
    import zipfile

    payload = bytearray(128)
    payload[:2] = b"MZ"
    struct.pack_into("<I", payload, 0x3C, 64)
    payload[64:68] = b"PE\0\0"
    root = tmp_path / "tree"
    (root / "shell").mkdir(parents=True)
    (root / "app.exe").write_bytes(payload)
    with zipfile.ZipFile(root / "shell" / "verbs.msix", "w") as package:
        package.writestr("AppxManifest.xml", "<Package/>")
    with zipfile.ZipFile(root / "library.jar", "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("native/hidden.bin", bytes(payload))
        archive.writestr("notes.txt", "MZ is only text here " * 8)
    inner = io.BytesIO()
    with zipfile.ZipFile(inner, "w") as nested:
        nested.writestr("deep.dll", bytes(payload))
    with zipfile.ZipFile(root / "outer.zip", "w") as outer:
        outer.writestr("inner.jar", inner.getvalue())
    prefixed = io.BytesIO()
    with zipfile.ZipFile(prefixed, "w") as tool:
        tool.writestr("tool.pyd", bytes(payload))
    (root / "tool.pyz").write_bytes(b"#!/usr/bin/env python\n" + prefixed.getvalue())
    far = bytearray(6000)
    far[:2] = b"MZ"
    struct.pack_into("<I", far, 0x3C, 5000)
    far[5000:5004] = b"PE\0\0"
    with zipfile.ZipFile(root / "far.zip", "w", zipfile.ZIP_DEFLATED) as distant:
        distant.writestr("far.bin", bytes(far))
    with zipfile.ZipFile(root / "clean.zip", "w") as clean:
        clean.writestr("readme.txt", "no native image " * 8)
    plain = io.BytesIO()
    with zipfile.ZipFile(plain, "w") as padded:
        padded.writestr("padded.dll", bytes(payload))
    (root / "padded.zip").write_bytes(plain.getvalue() + bytes(512))
    with zipfile.ZipFile(root / "wrapper.zip", "w") as wrapper:
        wrapper.writestr("inner.pyz", b"#!/usr/bin/env python\n" + prefixed.getvalue())
    with zipfile.ZipFile(root / "many.zip", "w") as many:
        for index in range(65600):
            many.writestr(f"empty/{index}", b"")
    many_bytes = (root / "many.zip").read_bytes()
    (root / "many.pyz").write_bytes(b"#!/usr/bin/env python\n" + many_bytes)

    audit = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
         str(ROOT / "scripts" / "audit-native-signatures.ps1"), "-Root", str(root)],
        capture_output=True, text=True, cwd=ROOT,
    )
    assert audit.returncode != 0
    report = "".join(audit.stderr.split())
    assert "verbs.msix" in report
    assert "library.jar::native/hidden.bin" in report
    assert "outer.zip::inner.jar::deep.dll" in report
    assert "tool.pyz::tool.pyd" in report
    assert "far.zip::far.bin" in report
    assert "notes.txt" not in report
    assert "clean.zip" not in report
    assert "padded.zip::padded.dll" in report
    assert "wrapper.zip::inner.pyz::tool.pyd" in report
    assert "many." not in report
    assert "Cannotreadthearchive" not in report


@pytest.mark.skipif(not shutil.which("powershell"), reason="needs Windows PowerShell")
def test_signature_audit_fails_on_a_damaged_archive(tmp_path: Path) -> None:
    import struct
    import zipfile

    payload = bytearray(128)
    payload[:2] = b"MZ"
    struct.pack_into("<I", payload, 0x3C, 64)
    payload[64:68] = b"PE\0\0"
    root = tmp_path / "tree"
    root.mkdir()
    (root / "app.exe").write_bytes(payload)
    with zipfile.ZipFile(root / "cut.zip", "w") as archive:
        archive.writestr("a.txt", "text " * 20)
    whole = (root / "cut.zip").read_bytes()
    (root / "cut.zip").write_bytes(whole[:-10])

    audit = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
         str(ROOT / "scripts" / "audit-native-signatures.ps1"), "-Root", str(root)],
        capture_output=True, text=True, cwd=ROOT,
    )
    assert audit.returncode != 0
    assert "Cannotreadthearchive" in "".join(audit.stderr.split())


def test_release_workflows_audit_the_installed_native_payload_tree() -> None:
    release = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    assert "scripts/audit-native-signatures.ps1 -Root src-tauri/target/release/bundle/portable/tree.staging" in release
    assert "scripts/audit-installer-native-signatures.ps1" in release
    assert "-PluginsOnly" in release
    assert "-RequiredNativeMemberPatterns" in release and "_core\\.pyd" in release
    assert r"-RequiredNativeMemberPatterns '^python[\\/]Lib[\\/]site-packages[\\/]pikepdf[\\/]_core\.pyd$'" in release
    assert "-RequiredMemberExpectedSubjectCommonName $env:SPECTRAPDF_SIGN_SUBJECT_CN" in release
    assert release.index("Verify the portable tree against the installer's staging") < release.index(
        "Audit Authenticode signatures of shipped native components"
    )

    redo = (ROOT / ".github" / "workflows" / "release-redo.yml").read_text(encoding="utf-8")
    audit_step = redo.split("- name: Audit Authenticode signatures of shipped native components", 1)[1].split(
        "- name:", 1
    )[0]
    assert "if: steps.native-signing-regime.outputs.native == 'true'" in audit_step
    assert "verifier/scripts/audit-native-signatures.ps1" in audit_step
    plugin_audit = redo.split("- name: Audit Authenticode signatures of NSIS installer plugins", 1)[1].split("- name:", 1)[0]
    assert "if: steps.native-signing-regime.outputs.native == 'true'" in plugin_audit
    assert "verifier/scripts/audit-installer-native-signatures.ps1" in plugin_audit
    assert "-PluginsOnly" in plugin_audit
    assert "-RequiredNativeMemberPatterns" in plugin_audit and "_core\\.pyd" in plugin_audit
    assert r"-RequiredNativeMemberPatterns '^python[\\/]Lib[\\/]site-packages[\\/]pikepdf[\\/]_core\.pyd$'" in plugin_audit
    assert "-RequiredMemberExpectedSubjectCommonName $env:SPECTRAPDF_SIGN_SUBJECT_CN" in plugin_audit


def test_the_sign_script_refuses_a_file_outside_the_signed_set() -> None:
    """The decision precedes credential operations for excluded files."""

    text = (ROOT / SIGN_SCRIPT).read_text(encoding="utf-8")
    assert "Test-SignedArtifact" in text
    assert text.index("Test-SignedArtifact") < text.index("SPECTRAPDF_SIGN_ENDPOINT")
    assert "outside the signed set" in text


def test_the_sign_script_never_replaces_an_existing_signature() -> None:
    """A file that already verifies carries an attribution; re-signing it
    would replace that attribution with this project's."""
    text = (ROOT / SIGN_SCRIPT).read_text(encoding="utf-8")
    assert "already carries a valid signature" in text
    guard = text.split("already carries a valid signature", 1)[0]
    assert "verify /pa /q $Path" in guard, guard
    assert "$verifyCode -eq 0" in guard, guard


def test_the_sign_script_needs_no_module_autoload() -> None:
    """The bundler's parent process can hand down a PSModulePath that leaves
    Microsoft.PowerShell.Security unloadable, which turns a cmdlet call into a
    terminating error before anything is signed. Signature state is read
    through signtool, a process, so the script survives that environment."""
    text = (ROOT / SIGN_SCRIPT).read_text(encoding="utf-8")
    assert "Get-AuthenticodeSignature" not in text, text


def test_the_sign_script_logs_every_line_to_a_file() -> None:
    """The bundler pipes the sign command's streams and discards them, so a
    failed invocation is reported only as `failed to run powershell`. The
    script's own log is the record, and a terminating error reaches it with
    its stack."""
    text = (ROOT / SIGN_SCRIPT).read_text(encoding="utf-8")
    assert SIGN_LOG_DIR in text, text
    assert "$env:RUNNER_TEMP" in text
    assert "GetTempPath()" in text
    assert "function Write-SignLog" in text
    assert "AppendAllText" in text
    assert "ScriptStackTrace" in text
    catch = text.split("} catch {", 1)[-1]
    assert "exit 1" in catch, catch


def test_the_sign_script_logs_the_environment_it_ran_in() -> None:
    """The failure this log exists for is environmental: the module path and
    the console state the bundler's spawn hands down differ from a step
    shell's, and the resolved tool paths say which client tools answered."""
    text = (ROOT / SIGN_SCRIPT).read_text(encoding="utf-8")
    header = text.split("if (-not (Test-SignedArtifact", 1)[0]
    for probe in ("Get-Location", "PSVersionTable.PSVersion",
                  "env:PSModulePath", "UserInteractive", "IsOutputRedirected"):
        assert probe in header, (probe, header)
    assert "signtool=$signtool dlib=$dlib" in text, text


def test_the_signing_client_is_one_exact_nupkg_and_hash() -> None:
    """signtool loads the dlib in the release job; newest-listed is not a pin."""
    text = (ROOT / SIGN_TOOLS_SCRIPT).read_text(encoding="utf-8")
    assert re.search(r'^\$SigningClientVersion = "\d+\.\d+\.\d+"$', text, re.M)
    assert re.search(r'^\$SigningClientSha256 = "[0-9a-f]{64}"$', text, re.M)
    assert (
        '$SigningClientUrl = "https://api.nuget.org/v3-flatcontainer/$SigningClientPackage/'
        '$SigningClientVersion/$SigningClientPackage.$SigningClientVersion.nupkg"' in text
    )
    assert "index.json" not in text and "versions" not in text
    assert "winget" not in text.split("[switch]$SkipWinget", 1)[1]
    assert "SPECTRAPDF_SIGN_DLIB" in text
    assert "GITHUB_ENV" in text
    body = text[text.index("function Install-PinnedSigningClient"):]
    assert body.index("-ne $SigningClientSha256") < body.index("ExtractToDirectory(")


@pytest.mark.skipif(not shutil.which("powershell"), reason="needs Windows PowerShell")
def test_a_signing_client_that_misses_the_pin_is_refused_before_extraction(
    tmp_path: Path,
) -> None:
    impostor = tmp_path / "impostor.nupkg"
    impostor.write_bytes(b"not the pinned package")
    root = tmp_path / "client"
    probe = tmp_path / "probe.ps1"
    probe.write_text(
        "$ErrorActionPreference = 'Stop'\n"
        f". '{ROOT / SIGN_TOOLS_SCRIPT}'\n"
        f"$SigningClientUrl = '{impostor.as_uri()}'\n"
        f"try {{ Install-PinnedSigningClient -Root '{root}' | Out-Null; 'INSTALLED' }}"
        " catch { 'REFUSED: ' + $_.Exception.Message }\n",
        encoding="utf-8",
    )
    _require_shell("powershell")
    run = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(probe)],
        capture_output=True, text=True, timeout=120,
    )
    assert run.returncode == 0, run.stderr
    assert "REFUSED:" in run.stdout and "the pin is" in run.stdout, run.stdout
    assert not (root / "package").exists(), "bytes were extracted"


@pytest.mark.parametrize("workflow,job", (
    *PUBLISHER_JOBS, ("signing-smoke.yml", "sign-smoke"),
))
def test_signing_tool_setup_avoids_unattended_msi_and_has_a_deadline(
    workflow: str, job: str,
) -> None:
    """An MSI that never exits prevents the fallback and consumes the job.

    Pin the actual invocation, not a comment mentioning the switch. The redo
    uses the existing tag script without changing any bundled product bytes.
    """
    step = dict(_job_steps(workflow, job))[SIGNING_TOOLS_STEP]
    run = re.search(r"^        run: (.+)$", step, re.MULTILINE)
    assert run is not None, (workflow, step)
    assert run.group(1).split() == [
        "powershell", "-ExecutionPolicy", "Bypass", "-File",
        SIGN_TOOLS_SCRIPT, "-SkipWinget",
    ], (workflow, run.group(1))
    assert re.findall(r"^        timeout-minutes: (.+)$", step, re.MULTILINE) == ["5"]
    assert "continue-on-error:" not in step


def test_the_nuget_payload_is_opened_by_the_zip_reader() -> None:
    """Expand-Archive rejects a .nupkg extension on Windows PowerShell 5.1."""
    text = (ROOT / SIGN_TOOLS_SCRIPT).read_text(encoding="utf-8")
    assert re.search(
        r"\[System\.IO\.Compression\.ZipFile\]::ExtractToDirectory\(", text
    )
    assert not re.search(r"^\s*Expand-Archive\b", text, re.MULTILINE)


def test_the_dlib_search_reads_the_registered_install_location() -> None:
    """The MSI payload root is not derivable from the package id."""
    text = (ROOT / SIGNING_HELPERS).read_text(encoding="utf-8")
    assert (
        r"CurrentVersion\Uninstall\*" in text
    ), "the uninstall keys are not enumerated"
    assert "WOW6432Node" in text
    assert "HKCU:" in text
    assert re.search(r"\$\w*[Ee]ntry\.InstallLocation\b", text)
    assert re.search(r"\$\w*[Ee]ntry\.DisplayName\b", text)


SMOKE_WORKFLOW = "signing-smoke.yml"
SMOKE_JOB = "sign-smoke"
SMOKE_SIGN_STEP = "Sign a probe executable"
SMOKE_REFUSE_STEP = "Refuse a probe outside the signed set"
SMOKE_GATE_STEP = "Verify the Authenticode signature on the probe"
SMOKE_DELAY_STEP = "Idle before signing"

#: The signing coordinates the smoke job must carry unchanged. A smoke run
#: against a different account, profile, endpoint or subject proves the chain
#: for coordinates the release does not use.
SIGNING_COORDINATES = (
    "SPECTRAPDF_SIGN_ENDPOINT",
    "SPECTRAPDF_SIGN_ACCOUNT",
    "SPECTRAPDF_SIGN_PROFILE",
    "SPECTRAPDF_SIGN_SUBJECT_CN",
)


def _workflow_text(workflow: str) -> str:
    return (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8")


def _env_block(text: str, indent: str) -> dict[str, str]:
    """`name: value` pairs of the first `env:` mapping at `indent`."""
    lines = text.splitlines()
    start = lines.index(f"{indent}env:")
    values: dict[str, str] = {}
    for line in lines[start + 1:]:
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if not line.startswith(indent + "  "):
            break
        name, _, value = line.strip().partition(":")
        values[name] = value.strip().strip('"')
    return values


def test_the_signing_smoke_workflow_is_dispatch_only() -> None:
    """A signing probe costs a certificate operation; nothing triggers it but a
    person asking for it."""
    text = _workflow_text(SMOKE_WORKFLOW)
    assert "name: Signing smoke" in text
    triggers = text.split("\non:", 1)[1].split("\njobs:", 1)[0]
    assert "workflow_dispatch:" in triggers, triggers
    for trigger in ("push:", "pull_request:", "schedule:", "release:"):
        assert trigger not in triggers, (trigger, triggers)
    assert _workflow_jobs(SMOKE_WORKFLOW) == [SMOKE_JOB]


def test_the_signing_smoke_job_can_mint_the_azure_token() -> None:
    """Without the environment and the id-token permission the job cannot reach
    the federated credential at all, and the smoke run would fail for a reason
    the release never hits."""
    header = _job_header(SMOKE_WORKFLOW, SMOKE_JOB)
    assert f"environment: {SIGNING_ENVIRONMENT}" in header, header
    assert "id-token: write" in header, header
    assert "runs-on: windows-latest" in header, header
    assert "timeout-minutes: 150" in header, header


def test_the_signing_smoke_job_uses_the_release_coordinates() -> None:
    """The probe is signed by the same account and profile the release is, and
    gated on the same subject; drift makes the smoke run prove nothing."""
    release_env = _env_block(_workflow_text("release.yml"), "")
    smoke_env = _env_block(_job_header(SMOKE_WORKFLOW, SMOKE_JOB), "    ")
    for name in SIGNING_COORDINATES:
        assert name in release_env, name
        assert smoke_env.get(name) == release_env[name], (name, smoke_env, release_env)
    # scripts/sign-windows.ps1 no-ops unless this is exactly "1".
    assert smoke_env.get("SPECTRAPDF_SIGN") == "1", smoke_env


def test_the_signing_smoke_job_runs_the_release_signing_chain() -> None:
    """Same install, same login, same script, same gate -- in that order."""
    steps = _job_steps(SMOKE_WORKFLOW, SMOKE_JOB)
    names = [name for name, _ in steps]
    for step in (SIGNING_TOOLS_STEP, AZURE_LOGIN_STEP, SMOKE_SIGN_STEP, SMOKE_GATE_STEP):
        assert step in names, (step, names)
    assert (
        names.index(SIGNING_TOOLS_STEP)
        < names.index(AZURE_LOGIN_STEP)
        < names.index(SMOKE_SIGN_STEP)
        < names.index(SMOKE_GATE_STEP)
    ), names
    body = dict(steps)
    assert SIGN_TOOLS_SCRIPT in body[SIGNING_TOOLS_STEP]
    assert "scripts/sign-windows.ps1" in body[SMOKE_SIGN_STEP]
    gate = body[SMOKE_GATE_STEP]
    assert "scripts/windows-signing.ps1" in gate, gate
    assert "Assert-AuthenticodeSigned" in gate, gate
    assert "SPECTRAPDF_SIGN_SUBJECT_CN" in gate, gate
    assert "Get-AuthenticodeSignature" in gate, gate


def test_the_signing_smoke_login_uses_the_release_secrets() -> None:
    """The same three federated-credential inputs; a smoke run authenticating
    some other way tests a path the release does not take."""
    login = dict(_job_steps(SMOKE_WORKFLOW, SMOKE_JOB))[AZURE_LOGIN_STEP]
    assert "uses: azure/login@v3" in login, login
    for secret in ("AZURE_CLIENT_ID", "AZURE_TENANT_ID", "AZURE_SUBSCRIPTION_ID"):
        assert f"secrets.{secret}" in login, (secret, login)


def test_the_signing_smoke_probe_starts_unsigned() -> None:
    """The probe is compiled in the job, so it carries no signature and matches
    no Windows catalog. Unless it is compiled and asserted unsigned before
    signing, the gate can pass on a signature this job never made."""
    sign = dict(_job_steps(SMOKE_WORKFLOW, SMOKE_JOB))[SMOKE_SIGN_STEP]
    assert "csc.exe" in sign, sign
    assert "$LASTEXITCODE" in sign, sign
    lines = sign.splitlines()
    compiles = next(i for i, line in enumerate(lines) if "$csc /nologo" in line)
    assert_unsigned = next(i for i, line in enumerate(lines) if "NotSigned" in line)
    signs = next(i for i, line in enumerate(lines) if "sign-windows.ps1" in line)
    assert compiles < assert_unsigned < signs, lines


def _spawned_sign_args(text: str) -> list[str]:
    """The argument list the smoke's Node spawn passes ahead of the target."""
    listed = text.split("const args = ", 1)[1].split("process.argv[2]", 1)[0]
    return re.findall(r"'([^']+)'", listed)


def test_the_smoke_invokes_the_script_the_way_the_bundler_does() -> None:
    """A step shell has a console and its own environment; the bundler spawns
    the script from Node with piped stdio, from src-tauri, through the relative
    path and argument list `signCommand` carries. An invocation only a step
    shell makes cannot fail the way the bundler's does.
    """
    text = dict(_job_steps(SMOKE_WORKFLOW, SMOKE_JOB))[SMOKE_SIGN_STEP]
    assert "spawnSync('powershell'" in text, text
    assert "cwd: 'src-tauri'" in text, text
    assert "stdio: 'pipe'" in text, text
    assert "node $spawn $target" in text, text
    conf = json.loads((ROOT / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8"))
    args = conf["bundle"]["windows"]["signCommand"]["args"]
    assert _spawned_sign_args(text) == [a for a in args if a != "%1"], text


def test_the_smoke_refuses_through_the_same_spawn() -> None:
    """The refusal path is proven for the invocation the bundler makes, not for
    a step shell's."""
    text = dict(_job_steps(SMOKE_WORKFLOW, SMOKE_JOB))[SMOKE_REFUSE_STEP]
    assert "spawn-sign.js" in text, text
    assert "node " in text, text
    assert "outside the signed set" in text, text


@pytest.mark.parametrize("workflow,job", (
    ("release.yml", "release"),
    (SMOKE_WORKFLOW, SMOKE_JOB),
))
def test_the_signing_logs_are_printed_whatever_the_build_did(
    workflow: str, job: str
) -> None:
    """A log written on a runner and never printed explains nothing. The step
    runs on failure, which is the case it exists for."""
    steps = dict(_job_steps(workflow, job))
    assert SIGN_LOG_STEP in steps, list(steps)
    text = steps[SIGN_LOG_STEP]
    assert "if: always()" in text, text
    assert SIGN_LOG_DIR in text, text
    assert "no sign-windows logs" in text, text
    assert "Get-Content" in text, text


def test_the_signing_smoke_can_idle_between_the_token_and_the_signature() -> None:
    """A smoke that signs seconds after login proves nothing about a build that
    signs an hour later; the delay reproduces that elapsed time on demand."""
    text = _workflow_text(SMOKE_WORKFLOW)
    triggers = text.split("\non:", 1)[1].split("\njobs:", 1)[0]
    assert "delay_minutes:" in triggers, triggers
    assert "type: number" in triggers, triggers
    assert "default: 0" in triggers, triggers
    names = [name for name, _ in _job_steps(SMOKE_WORKFLOW, SMOKE_JOB)]
    assert names.index(TOKEN_CACHE_STEP) < names.index(SMOKE_DELAY_STEP), names
    assert names.index(SMOKE_DELAY_STEP) < names.index(SMOKE_SIGN_STEP), names
    delay = dict(_job_steps(SMOKE_WORKFLOW, SMOKE_JOB))[SMOKE_DELAY_STEP]
    assert "inputs.delay_minutes" in delay, delay
    assert "Start-Sleep -Seconds ($minutes * 60)" in delay, delay


@pytest.mark.parametrize("workflow", ["release.yml", "release-redo.yml", SMOKE_WORKFLOW])
def test_the_signing_token_is_cached_without_printing_it(workflow: str) -> None:
    """The dlib asks the CLI for the signing scope, which the login does not
    cache; minting it here starts a 60-minute window the signatures fit in.

    The token itself never reaches the log -- only its expiry.
    """
    job = SMOKE_JOB if workflow == SMOKE_WORKFLOW else "release"
    step = dict(_job_steps(workflow, job))[TOKEN_CACHE_STEP]
    assert "az account get-access-token" in step, step
    assert SIGNING_TOKEN_SCOPE in step, step
    assert "expires_on" in step, step
    assert "accessToken" not in step, step


# ---------------------------------------------------------------------------
# Bounded retry for vendored-resource downloads
# ---------------------------------------------------------------------------

#: Every script a CI or release workflow runs that fetches bytes over the
#: network. A transient upstream answer -- a 504 from a host that serves the
#: same URL a minute later -- has failed whole jobs here, so each one routes
#: its fetch through the one shared bounded-retry helper.
RETRY_ROUTED_PS = (
    "sync-signature-fonts.ps1",
    "sync-edit-fonts.ps1",
    "bundle-dictionaries.ps1",
    "bundle-voikko.ps1",
    "bundle-jbig2enc.ps1",
    "bundle-libreoffice.ps1",
    "bundle-tesseract.ps1",
    "setup-python-embed.ps1",
    "pip-bootstrap.ps1",
    "setup-test-softhsm.ps1",
    "install-signing-tools.ps1",
    "verify-release-draft.ps1",
    "add-linux-updater-entry.ps1",
    "add-portable-updater-entry.ps1",
    "bundle-ghostscript.ps1",
    "bundle-ghostxps.ps1",
)
RETRY_ROUTED_PY = (
    "fetch-ghent-suite.py",
    "fetch-processing-steps-suite.py",
    "fetch-pdfa-corpus.py",
)
PS_DOWNLOAD_CMDLETS = re.compile(r"\bInvoke-(?:WebRequest|RestMethod)\b")
PS_HELPER = "download-retry.ps1"


def _ps_source(name: str) -> str:
    """The script with its comments removed, so a mention is not a call site."""
    text = (ROOT / "scripts" / name).read_text(encoding="utf-8-sig")
    lines = []
    for line in text.splitlines():
        quotes = 0
        cut = None
        for index, char in enumerate(line):
            if char in "\"'":
                quotes += 1
            elif char == "#" and quotes % 2 == 0:
                cut = index
                break
        lines.append(line if cut is None else line[:cut])
    return "\n".join(lines)


def _retry_blocks(text: str) -> list[tuple[int, int]]:
    """The span of every `-Download { ... }` scriptblock, by brace matching."""
    return _blocks(text, r"-Download\s*\{")


#: The scripts whose downloads pass a `-Download` scriptblock, which carries no
#: credential. release-redo.yml overlays main's bundle-libreoffice.ps1 onto an
#: older tag's download-retry.ps1, which has no `-Uri` mode, and the script
#: asks only The Document Foundation's hosts.
CUSTOM_DOWNLOAD_PS = ("bundle-libreoffice.ps1",)
URI_DOWNLOAD = re.compile(r"Invoke-DownloadWithRetry\s+-Uri\s")


@pytest.mark.parametrize("name", RETRY_ROUTED_PS)
def test_every_powershell_download_runs_under_the_shared_retry(name: str) -> None:
    text = _ps_source(name)
    assert '. (Join-Path $PSScriptRoot "' + PS_HELPER + '")' in text
    blocks = _retry_blocks(text)
    calls = list(PS_DOWNLOAD_CMDLETS.finditer(text))
    curls = list(re.finditer(r"curl\.exe", text))
    uris = list(URI_DOWNLOAD.finditer(text))
    assert calls or curls or uris, name + " performs no download"
    if name in CUSTOM_DOWNLOAD_PS:
        assert not re.search(r"(?i)\bhttps?://(?:[a-z0-9-]+\.)*github(?:usercontent)?\.com(?=[:/])", text), (
            name + ": a credential-less download script names a GitHub host"
        )
    else:
        assert not blocks, name + ": a download passes a -Download block, which carries no credential"
    for call in calls:
        assert any(start <= call.start() < end for start, end in blocks), (
            name + ": a download is not inside a -Download block"
        )
        statement = text[call.start():call.start() + 400].split("}")[0]
        assert "-TimeoutSec" in statement, (
            name + ": a download carries no per-attempt timeout"
        )
    for curl in curls:
        assert "@(Get-CurlRetryArguments)" in text[curl.start():curl.start() + 400], (
            name + ": a curl download carries no bounded retry arguments"
        )


def _blocks(text: str, opening: str) -> list[tuple[int, int]]:
    """The span of every block whose header matches `opening`, by brace match."""
    spans = []
    for match in re.finditer(opening, text):
        depth = 0
        index = match.end() - 1
        while index < len(text):
            if text[index] == "{":
                depth += 1
            elif text[index] == "}":
                depth -= 1
                if depth == 0:
                    break
            index += 1
        assert depth == 0, "unbalanced block"
        spans.append((match.end(), index))
    return spans


@pytest.mark.parametrize("name", RETRY_ROUTED_PS)
def test_no_download_script_keeps_a_private_retry_loop(name: str) -> None:
    """One policy, not a copy per script: a private loop retried a 404 too."""
    text = _ps_source(name)
    for start, end in _blocks(text, r"catch(?:\s*\[[^\]]*\])?\s*\{"):
        body = text[start:end]
        assert not ("Start-Sleep" in body and PS_DOWNLOAD_CMDLETS.search(body)), (
            name + ": a download is retried by a private loop"
        )


@pytest.mark.parametrize("name", RETRY_ROUTED_PY)
def test_every_corpus_fetch_runs_under_the_shared_retry(name: str) -> None:
    text = (ROOT / "scripts" / name).read_text(encoding="utf-8")
    assert "from download_retry import fetch_with_retry" in text
    assert "fetch_with_retry(" in text
    assert "urlopen" not in text, name + ": a fetch bypasses the shared retry"


def test_the_workflows_run_no_unrouted_download_script() -> None:
    """Every download a workflow runs goes through the one shared retry."""
    referenced = set()
    for workflow in ("ci.yml", "release.yml", "release-redo.yml"):
        text = (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8")
        referenced.update(re.findall(r"scripts/([A-Za-z0-9_.-]+\.(?:ps1|py))", text))
    routed = set(RETRY_ROUTED_PS) | set(RETRY_ROUTED_PY)
    for name in sorted(referenced):
        path = ROOT / "scripts" / name
        if not path.is_file() or name in routed:
            continue
        source = _ps_source(name) if name.endswith(".ps1") else path.read_text(encoding="utf-8")
        downloads = bool(PS_DOWNLOAD_CMDLETS.search(source)) or any(
            token in source for token in ("curl.exe", "urlopen", "requests.get"))
        assert not downloads, "scripts/" + name + " downloads outside the shared retry"


def test_the_retry_bounds_stay_bounded_and_transient_only() -> None:
    helper = (ROOT / "scripts" / PS_HELPER).read_text(encoding="utf-8")
    attempts = int(re.search(r"\$DownloadRetryAttempts = (\d+)", helper).group(1))
    delay = int(re.search(r"\$DownloadRetryBaseDelaySeconds = (\d+)", helper).group(1))
    timeout = int(re.search(r"\$DownloadRetryTimeoutSeconds = (\d+)", helper).group(1))
    assert 2 <= attempts <= 6
    assert 1 <= delay <= 30
    assert 60 <= timeout <= 3600
    # --retry-all-errors would retry a 404 as readily as a 504.
    arguments = helper.split("function Get-CurlRetryArguments", 1)[1]
    assert "'--retry'" in arguments
    assert "--retry-all-errors" not in arguments.split("return @(", 1)[1]


PS_CLASSIFIER_PROBE = r"""
$ErrorActionPreference = 'Stop'
. '{helper}'
$cases = @(
    @{{ Message = 'The operation has timed out'; Expect = 'True' }},
    @{{ Message = 'An existing connection was forcibly closed by the remote host'; Expect = 'True' }},
    @{{ Message = 'The remote server returned an error: (404) Not Found.'; Expect = 'False' }},
    @{{ Message = 'Could not find a part of the path'; Expect = 'False' }}
)
foreach ($case in $cases) {{
    $exception = New-Object System.Exception($case.Message)
    $record = New-Object System.Management.Automation.ErrorRecord($exception, 'synthetic', 'NotSpecified', $null)
    $actual = Test-TransientDownloadError $record
    Write-Output ("" + $actual + "|" + $case.Expect + "|" + $case.Message)
}}
$response = New-Object System.Net.Http.HttpResponseMessage([System.Net.HttpStatusCode]::ServiceUnavailable)
$httpError = New-Object Microsoft.PowerShell.Commands.HttpResponseException("503", $response)
$record = New-Object System.Management.Automation.ErrorRecord($httpError, 'http', 'NotSpecified', $null)
Write-Output ("" + (Test-TransientDownloadError $record) + "|True|status 503")
Write-Output ("" + (Get-DownloadErrorStatus $record) + "|503|status read")
$response = New-Object System.Net.Http.HttpResponseMessage([System.Net.HttpStatusCode]::NotFound)
$httpError = New-Object Microsoft.PowerShell.Commands.HttpResponseException("404", $response)
$record = New-Object System.Management.Automation.ErrorRecord($httpError, 'http', 'NotSpecified', $null)
Write-Output ("" + (Test-TransientDownloadError $record) + "|False|status 404")
"""


@pytest.mark.skipif(shutil.which("pwsh") is None, reason="pwsh is not installed")
def test_the_powershell_classifier_retries_only_transient_answers() -> None:
    """The shipped classifier, run against real error records."""
    script = PS_CLASSIFIER_PROBE.format(helper=(ROOT / "scripts" / PS_HELPER).as_posix())
    out = subprocess.run(
        ["pwsh", "-NoProfile", "-NonInteractive", "-Command", script],
        capture_output=True, text=True, cwd=ROOT,
    )
    assert out.returncode == 0, out.stderr
    rows = [line for line in out.stdout.splitlines() if "|" in line]
    assert len(rows) == 7, out.stdout
    for row in rows:
        actual, expect, label = row.split("|", 2)
        assert actual == expect, label + ": classified " + actual + ", expected " + expect


def _download_retry():
    sys.path.insert(0, str(ROOT / "scripts"))
    import download_retry

    return download_retry


def test_the_python_classifier_retries_only_transient_answers() -> None:
    module = _download_retry()
    import urllib.error

    def http(code: int):
        return urllib.error.HTTPError("https://x", code, "", {}, None)

    for code in (500, 502, 503, 504, 408, 429):
        assert module.is_transient(http(code)), code
    for code in (400, 401, 403, 404, 410):
        assert not module.is_transient(http(code)), code
    assert module.is_transient(urllib.error.URLError(TimeoutError("timed out")))
    assert module.is_transient(ConnectionResetError("reset"))
    assert not module.is_transient(RuntimeError("expected a zip"))
    assert 2 <= module.ATTEMPTS <= 6
    assert 1 <= module.BASE_DELAY_SECONDS <= 30


class _ZipResponse:
    headers = {"Content-Type": "application/zip"}

    def __enter__(self):
        return self

    def __exit__(self, *_):
        return False

    def read(self):
        return b"payload"


def test_a_transient_fetch_is_retried_and_a_refusal_is_not(monkeypatch) -> None:
    module = _download_retry()
    import urllib.error
    import urllib.request

    attempts: list = []

    def flaky(request, timeout=None):
        attempts.append(timeout)
        if len(attempts) < 3:
            raise urllib.error.HTTPError("https://x", 504, "", {}, None)
        return _ZipResponse()

    monkeypatch.setattr(urllib.request, "urlopen", flaky)
    monkeypatch.setattr(module.time, "sleep", lambda _: None)
    request = urllib.request.Request("https://x")
    assert module.fetch_with_retry(request, timeout=7, description="x") == b"payload"
    assert attempts == [7, 7, 7]

    def refused(request, timeout=None):
        attempts.append(timeout)
        raise urllib.error.HTTPError("https://x", 404, "", {}, None)

    attempts.clear()
    monkeypatch.setattr(urllib.request, "urlopen", refused)
    with pytest.raises(urllib.error.HTTPError):
        module.fetch_with_retry(request, timeout=7, description="x")
    assert attempts == [7]

    monkeypatch.setattr(urllib.request, "urlopen", lambda request, timeout=None: _ZipResponse())

    def reject(response):
        raise RuntimeError("expected a zip")

    with pytest.raises(RuntimeError, match="expected a zip"):
        module.fetch_with_retry(request, timeout=7, description="x", inspect=reject)


def test_a_bounded_fetch_gives_up_instead_of_hanging(monkeypatch) -> None:
    module = _download_retry()
    import urllib.error
    import urllib.request

    calls: list = []

    def always_504(request, timeout=None):
        calls.append(timeout)
        raise urllib.error.HTTPError("https://x", 504, "", {}, None)

    monkeypatch.setattr(urllib.request, "urlopen", always_504)
    monkeypatch.setattr(module.time, "sleep", lambda _: None)
    with pytest.raises(RuntimeError, match="transient download failure"):
        module.fetch_with_retry(
            urllib.request.Request("https://x"), timeout=5, description="x")
    assert len(calls) == module.ATTEMPTS


#: A script that calls one of these and names a GitHub host fetches from
#: GitHub; the helpers send the credential, which reaches them only through
#: the step's environment.
FETCH_HELPER_CALL = re.compile(
    r"download-retry\.ps1|\b(?:fetch_verified|install_artifact|curl_fetch|github_token_resolve"
    r"|github_auth|download_retry)\b"
)
GITHUB_URL = re.compile(
    r"https://(?:api\.github\.com|github\.com|raw\.githubusercontent\.com"
    r"|objects\.githubusercontent\.com|codeload\.github\.com"
    r"|release-assets\.githubusercontent\.com)/"
)
FETCH_HELPER_FILES = {"download-retry.ps1", "posix-common.sh", "github_auth.py", "download_retry.py"}
SCRIPT_NAME = re.compile(r"\b([A-Za-z0-9_-]+\.(?:sh|ps1|py))\b")
STEP_TOKEN_ENV = re.compile(
    r"^ {10}GH_TOKEN: \$\{\{ (?:secrets\.GITHUB_TOKEN|github\.token) \}\}$", re.M
)
GH_CLI = re.compile(r"(?:^|[\s(@&|])gh\s+(?:api|release|run|pr|issue)\b", re.M)
#: Invocations that make no network request: a gate over an existing tree, a
#: package-manager install, a lint.
NO_FETCH_MODES = {
    ("bundle-ghostscript.ps1", "-GateOnly"),
    ("bundle-ghostxps.ps1", "-GateOnly"),
    ("build-appimage.sh", "--install-packages"),
    ("build-appimage.sh", "--check"),
}


def _code_lines(text: str) -> str:
    return "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))


def _script_sources() -> dict[str, str]:
    sources = {}
    for name in _git("ls-files", "--cached", "--others", "--exclude-standard", "scripts").split():
        path = ROOT / name
        if path.suffix in (".sh", ".ps1", ".py") and path.parent == ROOT / "scripts":
            sources[path.name] = _code_lines(path.read_text(encoding="utf-8-sig"))
    return sources


#: A script name in the position of a program run or a file dot-sourced.
RUNS_SCRIPT = re.compile(
    r"(?:\b(?:sh|bash)\s+\S*?|\bpython[\w.]*\"?\s+\S*?|-File\s+\S*?|PSScriptRoot\W+\S*?)"
    r"([A-Za-z0-9_-]+\.(?:sh|ps1|py))\b"
)


def _closure(sources: dict[str, str], seed: set[str]) -> set[str]:
    """seed plus every script that runs one of them, transitively."""
    found = set(seed)
    grew = True
    while grew:
        grew = False
        for name, text in sources.items():
            if name not in found and set(RUNS_SCRIPT.findall(text)) & found:
                found.add(name)
                grew = True
    return found


def _fetching_scripts() -> set[str]:
    """Every tracked script that fetches from a GitHub host through a shared
    helper, directly or by running another script that does."""
    sources = _script_sources()
    return _closure(sources, {
        name for name, text in sources.items()
        if name not in FETCH_HELPER_FILES and FETCH_HELPER_CALL.search(text)
        and GITHUB_URL.search(text)
    })


def _gh_cli_scripts() -> set[str]:
    sources = _script_sources()
    return _closure(sources, {name for name, text in sources.items() if GH_CLI.search(text)})


def _run_lines(step: str) -> list[str]:
    """The command lines of a step's `run:` key, comments and git commands out."""
    lines, inside = [], False
    for line in step.splitlines():
        key = re.match(r"^      (?:- |  )([A-Za-z-]+):(.*)$", line)
        if key:
            inside = key.group(1) == "run"
            line = key.group(2) if inside else ""
        if inside and line.strip() and not line.lstrip().startswith("#") \
                and not re.search(r"\bgit\s", line):
            lines.append(line.strip())
    return lines


def _fetches_from_github(line: str, fetching: set[str]) -> bool:
    words = line.split()
    for name in SCRIPT_NAME.findall(line):
        if name in fetching and not any(script == name and flag in words
                                        for script, flag in NO_FETCH_MODES):
            return True
    return False


def test_every_workflow_step_that_fetches_carries_the_github_token() -> None:
    """GitHub answers 60 anonymous API requests an hour per address; a fetch
    helper sends the credential only when the step's environment has it."""
    fetching = _fetching_scripts()
    assert {"check-toolchains.py", "bundle-ghostscript.ps1", "build-appimage.sh",
            "linux-release-build.sh", "appimage-catalog-gate.sh"} <= fetching
    checked = 0
    for workflow, step in _workflow_steps():
        for line in _run_lines(step):
            if not _fetches_from_github(line, fetching):
                continue
            checked += 1
            assert STEP_TOKEN_ENV.search(step), (workflow, line)
            if re.search(r"\bsudo\b", line):
                assert "--preserve-env=GH_TOKEN" in line, (workflow, line)
            if "docker run" in line:
                assert "-e GH_TOKEN" in line, (workflow, line)
    assert checked


def test_no_workflow_step_carries_the_github_token_without_a_github_request() -> None:
    """A step's environment reaches every program the step runs: installers,
    package managers and vendored binaries. Only a step that fetches from
    GitHub or runs the gh CLI carries the credential."""
    fetching = _fetching_scripts()
    gh_scripts = _gh_cli_scripts()
    assert {"setup-python-embed.ps1", "install-signing-tools.ps1", "bundle-libreoffice.ps1",
            "bundle-voikko.ps1"}.isdisjoint(fetching)
    carrying = 0
    for workflow, step in _workflow_steps():
        if not STEP_TOKEN_ENV.search(step):
            continue
        carrying += 1
        lines = _run_lines(step)
        run = "\n".join(lines)
        needs = (any(_fetches_from_github(line, fetching) for line in lines)
                 or GH_CLI.search(run)
                 or set(SCRIPT_NAME.findall(run)) & gh_scripts)
        assert needs, (workflow, step.splitlines()[0])
    assert carrying


def test_hosted_validation_does_not_repeat_local_functional_suites() -> None:
    for workflow in WORKFLOWS:
        for job in _workflow_jobs(workflow):
            for name, step in _job_steps(workflow, job):
                commands = "\n".join(line for line in step.splitlines() if not line.lstrip().startswith("#"))
                assert not re.search(r"\bnpm (?:test|run (?:lint|typecheck))\b|\bpytest\b", commands), (workflow, job, name)
                if "cargo test" in commands:
                    assert workflow == "ci.yml" and job == "scheduler", (workflow, job, name)
                    assert "cargo test --lib scheduler -- --ignored" in commands
    assert _jobs_running_the_suite() == []


def test_fresh_scheduler_and_security_audits_remain_hosted() -> None:
    steps = _job_steps("ci.yml", "scheduler")
    commands = "\n".join(text for _, text in steps)
    assert "cargo test --lib scheduler -- --ignored" in commands
    assert commands.index("Create resource stubs") < commands.index("cargo test")
    audit = "\n".join(text for _, text in _job_steps("ci.yml", "audit"))
    for command in ("npm audit", "sh scripts/cargo-audit.sh", "pip-audit -r scripts/python-requirements.txt", "pip-audit -r vendored-audit-requirements.txt"):
        assert command in audit


def test_local_supplement_does_not_repeat_the_functional_battery() -> None:
    script = (ROOT / "scripts/ci-parity-gates.sh").read_text(encoding="utf-8")
    for command in ("cargo test", "pytest", "npm test", "vite build", "npm run typecheck"):
        assert command not in script


def test_local_supplement_mirrors_the_hosted_dependency_audits() -> None:
    """The dependency audits are not part of the functional battery: an
    advisory against a pinned dependency is caught before the push, with the
    flags and directories the hosted audit job uses."""
    script = (ROOT / "scripts/ci-parity-gates.sh").read_text(encoding="utf-8")
    audit = "\n".join(text for _, text in _job_steps("ci.yml", "audit"))
    for hosted, local in (
        ("npm audit --production --audit-level=high", "gate npm-audit npm audit --production --audit-level=high"),
        ("sh scripts/cargo-audit.sh", "gate cargo-audit sh scripts/cargo-audit.sh"),
    ):
        assert hosted in audit
        assert local in script


def test_the_cargo_audit_reads_a_database_fetched_with_the_credential() -> None:
    """cargo-audit's own fetch is anonymous. The script fetches the database
    with git on every run, fails when that fetch fails, and only then audits
    with --no-fetch, so a stale or unfetched database never passes."""
    code = _code_lines((ROOT / "scripts" / "cargo-audit.sh").read_text(encoding="utf-8"))
    assert "github_token_resolve" in code
    assert 'die "no GitHub credential' in code
    assert 'GIT_CONFIG_KEY_0="http.https://github.com/.extraheader"' in code
    for fetch in ('git -C "$DB" fetch --quiet origin main || die',
                  'git clone --quiet --branch main "$DB_URL" "$DB" || die'):
        assert fetch in code
        assert code.index(fetch) < code.index("cargo audit --no-fetch --db")
    assert "--stale" not in code
    for line in code.splitlines():
        if re.search(r"\b(?:git|cargo)\s", line):
            assert "_gh_token" not in line and "GH_TOKEN" not in line, line
            assert "extraheader=" not in line and " -c " not in line, line
    step = dict(_job_steps("ci.yml", "audit"))["cargo audit"]
    assert STEP_TOKEN_ENV.search(step) and "sh scripts/cargo-audit.sh" in step


def test_release_smokes_its_vendored_engine_before_publication() -> None:
    steps = _job_steps("release.yml", "release")
    names = [name for name, _ in steps]
    smoke = names.index("Built CLI starts the vendored engine")
    assert names.index("Build, sign, and upload to a draft release") < smoke
    assert smoke < names.index("Verify the draft's assets and updater manifest")
    assert smoke < names.index(RELEASE_DRAFT_HOLD_STEP)
    command = steps[smoke][1]
    assert "Start-Process" in command and "-Wait" in command
    assert "-RedirectStandardOutput" in command
    assert "tests/fixtures/sample.pdf" in command
    assert "$process.ExitCode -ne 0" in command
    assert "$report.valid -ne $true" in command


def test_release_vendors_and_smokes_the_bundled_ghostscript() -> None:
    steps = _job_steps("release.yml", "release")
    names = [name for name, _ in steps]
    vendor = names.index("Vendor Ghostscript (unmodified upstream, SHA-256 pinned)")
    assert "scripts/bundle-ghostscript.ps1" in steps[vendor][1]
    assert vendor < names.index("Build, sign, and upload to a draft release")
    assert names.index("Cache a signing-service token") == names.index(
        "Build, sign, and upload to a draft release"
    ) - 1
    package_scripts = json.loads((ROOT / "package.json").read_text(encoding="utf-8"))["scripts"]
    assert "node scripts/sign-native-resources.mjs" in package_scripts["build:renderer"]
    signer_wrapper = (ROOT / "scripts" / "sign-native-resources.mjs").read_text(encoding="utf-8")
    assert "process.env.SPECTRAPDF_SIGN !== '1'" in signer_wrapper
    assert "sign-native-resources.ps1" in signer_wrapper
    smoke = names.index("Built CLI runs the bundled Ghostscript")
    assert names.index("Built CLI starts the vendored engine") < smoke
    assert smoke < names.index("Verify the draft's assets and updater manifest")
    assert smoke < names.index(RELEASE_DRAFT_HOLD_STEP)
    command = steps[smoke][1]
    assert "src-tauri/target/release/ghostscript/gswin64c.exe" in command
    assert "scripts/verify-bundled-resource-copies.ps1" in command
    assert "-SourceRoot resources/ghostscript -BundledRoot src-tauri/target/release/ghostscript" in command
    assert command.index("verify-bundled-resource-copies.ps1") < command.index("@('gs-status')")
    assert "'compress', $fixture" in command
    assert "Remove-Item Env:SPECTRAPDF_GS_PATH" in command
    assert "@('gs-status')" in command
    assert "$answer.source -ne 'bundled'" in command
    assert command.index("@('gs-status')") < command.index("'compress', $fixture")
    assert "$process.ExitCode -ne 0" in command
    native_signing = (ROOT / "scripts" / "sign-native-resources.ps1").read_text(encoding="utf-8")
    assert "bundle-ghostscript.ps1" in native_signing
    assert "bundle-ghostxps.ps1" in native_signing
    assert native_signing.index("-GateOnly -DestDir $bundleRoot") < native_signing.index("$nativeFiles =")
    redo = dict(_job_steps("release-redo.yml", "release"))
    redo_names = [name for name, _ in _job_steps("release-redo.yml", "release")]
    assert redo_names.index("Cache a signing-service token") == redo_names.index(
        "Build, sign, and upload to a draft release"
    ) - 1
    guarded = redo["Vendor Ghostscript (unmodified upstream, SHA-256 pinned)"]
    assert "if: hashFiles('scripts/bundle-ghostscript.ps1') != ''" in guarded
    assert "steps.native-signing-regime.outputs.native" in redo["Verify signed vendor resource copies"]
    assert "HEAD:scripts/sign-native-resources.ps1" in redo["Select the native payload signing regime from the tag's tree"]
    parity = (ROOT / "scripts/ci-parity-gates.sh").read_text(encoding="utf-8")
    assert (
        "gate gs-notice powershell -ExecutionPolicy Bypass -File "
        "scripts/bundle-ghostscript.ps1 -GateOnly"
    ) in parity


def test_release_vendors_and_gates_the_bundled_ghostxps() -> None:
    steps = _job_steps("release.yml", "release")
    names = [name for name, _ in steps]
    vendor = names.index("Vendor GhostXPS (unmodified upstream, SHA-256 pinned)")
    assert "scripts/bundle-ghostxps.ps1" in steps[vendor][1]
    assert STEP_TOKEN_ENV.search(steps[vendor][1])
    assert vendor < names.index("Build, sign, and upload to a draft release")
    runtime_gate = dict(steps)["Built CLI runs the bundled Ghostscript"]
    assert "scripts/verify-bundled-resource-copies.ps1" in runtime_gate
    assert "-SourceRoot resources/ghostxps -BundledRoot src-tauri/target/release/ghostxps" in runtime_gate
    parity = (ROOT / "scripts/ci-parity-gates.sh").read_text(encoding="utf-8")
    assert (
        "gate gxps-notice powershell -ExecutionPolicy Bypass -File "
        "scripts/bundle-ghostxps.ps1 -GateOnly"
    ) in parity


def test_legacy_signed_tag_does_not_select_native_signature_audits() -> None:
    tag = "v2026.1129.175"
    if _git("tag", "--list", tag).strip() != tag:
        pytest.skip("release tag is not present in this checkout")
    assert _redo_signs(tag)
    assert not _redo_signs_native(tag)


@pytest.mark.skipif(not shutil.which("powershell"), reason="needs Windows PowerShell")
def test_signed_vendor_resource_copy_verifier_checks_names_and_hashes(tmp_path: Path) -> None:
    source = tmp_path / "signed-source"
    bundled = tmp_path / "bundled-copy"
    source.mkdir()
    bundled.mkdir()
    (source / "tool.exe").write_bytes(b"signed bytes")
    (bundled / "tool.exe").write_bytes(b"signed bytes")
    script = ROOT / "scripts" / "verify-bundled-resource-copies.ps1"

    run = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(script),
         "-SourceRoot", str(source), "-BundledRoot", str(bundled)],
        capture_output=True, text=True, cwd=ROOT,
    )
    assert run.returncode == 0, run.stderr

    (bundled / "tool.exe").write_bytes(b"changed bytes")
    mismatch = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(script),
         "-SourceRoot", str(source), "-BundledRoot", str(bundled)],
        capture_output=True, text=True, cwd=ROOT,
    )
    assert mismatch.returncode != 0
    assert "tool.exe" in mismatch.stderr


def test_local_toolchain_parity_precedes_candidate_metadata_checks() -> None:
    script = (ROOT / "scripts/ci-parity-gates.sh").read_text(encoding="utf-8")
    for toolchain in ("rust", "python", "node"):
        assert script.index(f"gate {toolchain}-toolchain") < script.index("gate version-consistency")


# ---------------------------------------------------------------------------
# Pinned pip bootstrap and the LibreOffice extraction
# ---------------------------------------------------------------------------

PIP_BOOTSTRAP = "scripts/pip-bootstrap.ps1"


def test_no_script_runs_an_unpinned_pip_bootstrap() -> None:
    """get-pip.py is served unversioned and was executed before any check."""
    for path in sorted((ROOT / "scripts").glob("*.ps1")):
        if ".local." in path.name:
            continue
        text = _ps_source(path.name)
        assert "get-pip" not in text and "bootstrap.pypa.io" not in text, path.name
    for name in ("setup-python-embed.ps1", "lock-python-deps.ps1"):
        text = _ps_source(name)
        assert '. (Join-Path $PSScriptRoot "pip-bootstrap.ps1")' in text, name
        assert r'Install-PinnedPip -Python "$DestDir\python.exe"' in text, name


def test_vendored_wheel_hashing_does_not_depend_on_optional_powershell_cmdlets() -> None:
    text = (ROOT / "scripts" / "install-vendored-wheels.ps1").read_text(encoding="utf-8")
    assert "function Get-VendoredWheelSha256" in text
    assert "[System.Security.Cryptography.SHA256]::Create()" in text
    assert "Get-FileHash" not in text


def test_the_pip_pin_is_one_exact_wheel_and_hash() -> None:
    text = (ROOT / PIP_BOOTSTRAP).read_text(encoding="utf-8")
    version = re.search(r'^\$PipVersion = "(\d+\.\d+(?:\.\d+)?)"$', text, re.M)
    assert version, "pip version is not one exact release"
    assert re.search(r'^\$PipSha256 = "[0-9a-f]{64}"$', text, re.M)
    assert '$PipWheel = "pip-$PipVersion-py3-none-any.whl"' in text


@pytest.mark.skipif(not shutil.which("powershell"), reason="needs Windows PowerShell")
def test_a_pip_wheel_that_misses_the_pin_is_refused_before_install(tmp_path: Path) -> None:
    fake_python = tmp_path / "embed" / "python.exe"
    fake_python.parent.mkdir()
    fake_python.write_bytes(b"")
    impostor = tmp_path / "impostor.whl"
    impostor.write_bytes(b"not the pinned wheel")
    probe = tmp_path / "probe.ps1"
    probe.write_text(
        "$ErrorActionPreference = 'Stop'\n"
        f". '{ROOT / PIP_BOOTSTRAP}'\n"
        f"$PipUrl = '{impostor.as_uri()}'\n"
        f"try {{ Install-PinnedPip -Python '{fake_python}'; 'INSTALLED' }}"
        " catch { 'REFUSED: ' + $_.Exception.Message }\n",
        encoding="utf-8",
    )
    _require_shell("powershell")
    run = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(probe)],
        capture_output=True, text=True, timeout=120,
    )
    assert run.returncode == 0, run.stderr
    assert "REFUSED:" in run.stdout and "the pin is" in run.stdout, run.stdout
    assert not (tmp_path / "embed" / "Lib").exists(), "bytes reached site-packages"


@pytest.mark.skipif(not shutil.which("powershell"), reason="needs Windows PowerShell")
def test_pip_bootstrap_archive_is_private_to_the_run_and_always_removed(tmp_path: Path) -> None:
    """Two bootstraps sharing TEMP must not touch each other's archive."""
    text = (ROOT / PIP_BOOTSTRAP).read_text(encoding="utf-8")
    wheel = "pip-%s-py3-none-any.whl" % re.search(r'^\$PipVersion = "([^"]+)"$', text, re.M).group(1)
    temp = tmp_path / "temp"
    temp.mkdir()
    other_run = temp / f"{wheel}.zip"
    other_run.write_bytes(b"another bootstrap's archive")
    fake_python = tmp_path / "embed" / "python.exe"
    fake_python.parent.mkdir()
    fake_python.write_bytes(b"")
    impostor = tmp_path / "impostor.whl"
    impostor.write_bytes(b"not the pinned wheel")
    probe = tmp_path / "probe.ps1"
    probe.write_text(
        "$ErrorActionPreference = 'Stop'\n"
        f"$env:TEMP = '{temp}'\n"
        f". '{ROOT / PIP_BOOTSTRAP}'\n"
        f"$PipUrl = '{impostor.as_uri()}'\n"
        f"try {{ Install-PinnedPip -Python '{fake_python}'; 'INSTALLED' }}"
        " catch { 'REFUSED: ' + $_.Exception.Message }\n",
        encoding="utf-8",
    )
    _require_shell("powershell")
    run = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(probe)],
        capture_output=True, text=True, timeout=120,
    )
    assert run.returncode == 0, run.stderr
    assert "REFUSED:" in run.stdout, run.stdout
    assert other_run.read_bytes() == b"another bootstrap's archive"
    assert sorted(p.name for p in temp.iterdir()) == [other_run.name]


def test_libreoffice_ships_only_the_pinned_msi_and_checks_the_extraction() -> None:
    text = _ps_source("bundle-libreoffice.ps1")
    assert re.search(r"Start-Process msiexec\.exe .* -Wait -PassThru", text)
    assert "$msiexec.ExitCode -ne 0" in text
    assert 'foreach ($sub in @("share", "presets", "help"))' in text
    roots = text[text.index("$roots = "):text.index("foreach ($r in $roots)")]
    assert roots.lstrip("$roots = ").startswith("if ($UseLocalInstall)"), roots
    for path in (ROOT / ".github" / "workflows").glob("*.yml"):
        assert "UseLocalInstall" not in path.read_text(encoding="utf-8"), path.name



# ---------------------------------------------------------------------------
# Release version format YYYY.MDD.N and the Linux release
# ---------------------------------------------------------------------------

RELEASE_VERSION = "scripts/release_version.py"
RELEASE_PLATFORMS = "scripts/release_platforms.py"
PLATFORMS_FILE = ".github/release-platforms.txt"
CI_PARITY = "scripts/ci-parity-gates.sh"
CI_PARITY_LINUX = "scripts/ci-parity-linux.sh"
CI_PARITY_LINUX_HOOK = "scripts/ci-parity-linux-host.local.sh"
LINUX_SMOKE = "scripts/linux-install-smoke.sh"
LINUX_BUNDLE_DIR = "src-tauri/target/release/bundle/linux"
#: The Linux jobs, in file order: the .deb and .rpm, the AppImage built from
#: that .deb, then the install checks and the AppImage catalog's checks, both
#: against that AppImage.
LINUX_JOBS = ("linux", "linux-appimage", "linux-smoke", "linux-appimage-catalog")
#: The Windows job runs when the tag builds Windows only, or when every Linux
#: job passed; a redo of a tag whose Linux job built the AppImage itself
#: (legacy) skips the AppImage jobs.
RELEASE_LINUX_CONDITION = {
    "release.yml": (
        "(needs.verify.outputs.linux != 'true' || (needs.linux-appimage.result == 'success' && "
        "needs.linux-smoke.result == 'success' && needs.linux-appimage-catalog.result == 'success'))"
    ),
    "release-redo.yml": (
        "(needs.regime.outputs.linux != 'true' || (needs.linux-smoke.result == 'success' && "
        "(needs.regime.outputs.appimage != 'selfcontained' || (needs.linux-appimage.result == 'success' && "
        "needs.linux-appimage-catalog.result == 'success'))))"
    ),
}


def _script_module(relative: str, name: str):
    import importlib.util

    spec = importlib.util.spec_from_file_location(name, ROOT / relative)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def _versions():
    return _script_module(RELEASE_VERSION, "release_version")


@pytest.mark.parametrize(
    "version",
    ("2026.930.150", "2026.1004.151", "2027.101.152", "2028.229.153", "2026.1231.65535"),
)
def test_a_date_version_is_accepted(version: str) -> None:
    assert _versions().parse_date_version(version).text == version


@pytest.mark.parametrize(
    "version,reason",
    (
        ("2026.0930.150", "leading zero"),
        ("2026.930.0150", "leading zero"),
        ("2026.930.65536", "not below 65536"),
        ("2026.1301.150", "month 13"),
        ("2026.931.150", "day 31 does not exist"),
        ("2026.229.150", "day 29 does not exist"),
        ("2026.1000.150", "day 0 does not exist"),
        ("2025.1231.150", "predates the format"),
        ("2026.930.149", "below the first date release"),
        ("2026.93.150", "is not YYYY.MDD.N"),
        ("2026.12310.150", "is not YYYY.MDD.N"),
        ("1.2.8", "is not YYYY.MDD.N"),
        ("v2026.930.150", "is not YYYY.MDD.N"),
    ),
)
def test_a_malformed_date_version_is_refused(version: str, reason: str) -> None:
    with pytest.raises(ValueError) as excinfo:
        _versions().parse_date_version(version)
    assert reason in str(excinfo.value)


def test_date_versions_order_after_the_legacy_versions() -> None:
    """The updater compares semver fields numerically: every date version is
    newer than every 1.x.y version, and a later release than an earlier one.
    The Rust twin of this test parses with the updater's own deserializer."""
    module = _versions()
    released = ["1.1.20", "1.2.8", "2026.930.150", "2026.1004.151", "2026.1004.152",
                "2026.1231.160", "2027.101.161"]
    shuffled = [released[i] for i in (4, 0, 6, 2, 5, 1, 3)]
    assert sorted(shuffled, key=module.order_key) == released
    # A string sort would put 2026.930 after 2026.1004.
    assert sorted(released[2:4]) != released[2:4]


RELEASE_DAY = __import__("datetime").date(2026, 10, 4)


def test_the_next_release_number_never_skips_or_repeats() -> None:
    module = _versions()
    legacy = ["v1.2.7", "v1.2.8", "vendor-cache"]
    assert module.check_next("2026.1004.150", legacy, RELEASE_DAY).number == 150
    with pytest.raises(ValueError, match="release number is 150, not 151"):
        module.check_next("2026.1004.151", legacy, RELEASE_DAY)
    tags = legacy + ["v2026.1004.150"]
    assert module.check_next("2026.1004.151", tags, RELEASE_DAY).number == 151
    assert module.check_next("2026.1011.151", tags, RELEASE_DAY.replace(day=11)).number == 151
    for skipped in ("2026.1011.152", "2026.1011.150"):
        with pytest.raises(ValueError, match="never skip or repeat"):
            module.check_next(skipped, tags, RELEASE_DAY.replace(day=11))
    with pytest.raises(ValueError, match="earlier than v2026.1004.150"):
        module.check_next("2026.1003.151", tags, RELEASE_DAY.replace(day=3))
    # A re-cut of an unpublished tag is checked against the tags before it.
    assert module.check_tag("v2026.1004.150", tags, RELEASE_DAY).number == 150


@pytest.mark.parametrize("number,tags", ((150, ["v1.2.8"]), (151, ["v2026.930.150"])))
@pytest.mark.parametrize("day", ("2026.1001", "2026.1003", "2027.1002"))
def test_a_new_release_requires_the_actual_local_day(number: int, tags: list[str], day: str) -> None:
    module = _versions()
    today = RELEASE_DAY.replace(day=2)
    assert module.check_next(f"2026.1002.{number}", tags, today).number == number
    version = f"{day}.{number}"
    for check, candidate in ((module.check_next, version), (module.check_tag, "v" + version),
                             (module.check_surfaces, version)):
        with pytest.raises(ValueError, match="today's local date"):
            check(candidate, tags, today)


def test_new_release_uses_local_day_but_existing_releases_remain_valid(monkeypatch) -> None:
    module = _versions()
    monkeypatch.setattr(module, "_local_today", lambda: RELEASE_DAY.replace(day=2))
    assert module.check_next("2026.1002.150", []).number == 150
    with pytest.raises(ValueError, match="today's local date"):
        module.check_next("2026.1003.150", [])
    assert "already tagged" in module.check_surfaces("2026.1003.150", ["v2026.1003.150"])
    assert module.check_release_tag("v2026.1003.150") == "2026.1003.150"


def test_the_release_workflow_accepts_the_utc_day_or_the_day_before() -> None:
    module = _versions()
    utc = RELEASE_DAY.replace(day=3)
    for day in ("2026.1003", "2026.1002"):
        assert module.check_next(f"{day}.151", ["v2026.930.150"], utc, release_workflow=True).number == 151
        assert module.check_tag(f"v{day}.151", ["v2026.930.150"], utc, release_workflow=True).number == 151
    for day in ("2026.1001", "2026.1004"):
        with pytest.raises(ValueError, match="UTC date"):
            module.check_tag(f"v{day}.151", ["v2026.930.150"], utc, release_workflow=True)


def test_the_release_workflow_flag_reads_the_utc_clock(monkeypatch) -> None:
    module = _versions()
    monkeypatch.setattr(module, "_utc_today", lambda: RELEASE_DAY.replace(day=3))
    monkeypatch.setattr(module, "_local_today", lambda: RELEASE_DAY.replace(day=2))
    assert module.main(["tag", "v2026.1002.150", "--release-workflow"]) == 0
    assert module.main(["tag", "v2026.1004.150", "--release-workflow"]) != 0
    assert module.main(["tag", "v2026.1003.150"]) != 0
    assert module.main(["tag", "v2026.1002.150"]) == 0


def test_the_local_check_refuses_a_future_date() -> None:
    module = _versions()
    with pytest.raises(ValueError, match="today's local date"):
        module.check_tag("v2026.1003.150", [], RELEASE_DAY.replace(day=2))


def test_the_surfaces_rule_allows_an_unbumped_tree_and_refuses_a_new_legacy_version() -> None:
    module = _versions()
    tags = ["v1.2.7", "v1.2.8"]
    assert "already tagged" in module.check_surfaces("1.2.8", tags)
    with pytest.raises(ValueError, match="takes YYYY.MDD.N, not a 1.x.y version"):
        module.check_surfaces("1.2.9", tags)
    assert "next release" in module.check_surfaces("2026.1004.150", tags, RELEASE_DAY)


def test_the_tag_rule_reads_ls_remote_output(tmp_path: Path) -> None:
    listing = tmp_path / "tags.txt"
    listing.write_text(
        "0123\trefs/tags/v1.2.8\n4567\trefs/tags/v2026.930.150\n89ab\trefs/tags/vendor-cache\n",
        encoding="utf-8",
    )
    script = str(ROOT / RELEASE_VERSION)
    today = __import__("datetime").date.today()
    day = f"{today.year}.{today.month * 100 + today.day}"
    good = subprocess.run([sys.executable, script, "tag", f"v{day}.151", "--existing-file", str(listing)],
                          capture_output=True, text=True)
    assert good.returncode == 0, good.stderr
    bad = subprocess.run([sys.executable, script, "tag", f"v{day}.152", "--existing-file", str(listing)],
                         capture_output=True, text=True)
    assert bad.returncode == 1 and "the release number is 151, not 152" in bad.stderr
    legacy = subprocess.run([sys.executable, script, "release-tag", "v1.1.15"], capture_output=True, text=True)
    assert legacy.returncode == 0, legacy.stderr
    padded = subprocess.run([sys.executable, script, "release-tag", "v2026.0930.150"], capture_output=True, text=True)
    assert padded.returncode == 1


CHANGELOG_DATE_TOP = (
    "# Changelog\n\n## 2026.1011.151\n\n*Released 2026-10-11*\n\nVarious bug fixes.\n\n"
    "## 2026.1004.150\n\n*Released 2026-10-04*\n\nVarious bug fixes.\n\n"
    "## 1.2.8\n\n*Released 2026-09-29*\n\nVarious bug fixes.\n\n"
    "## 1.0.0 — A new name: Spectra PDF\n\nold\n\n## 2.8.5 — Older history\n\nold\n"
)


def test_the_changelog_contract_accepts_the_real_changelog_and_date_headings() -> None:
    module = _versions()
    real = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    version = json.loads((ROOT / "package.json").read_text(encoding="utf-8"))["version"]
    assert module.check_changelog(real, version) == len(re.findall(r"^## ", real, re.M))
    assert module.check_changelog(CHANGELOG_DATE_TOP, "2026.1011.151") == 5


@pytest.mark.parametrize(
    "mutate,message",
    (
        (lambda t: t.replace("## 2026.1004.150", "## 2026.1004.152"), "is not below '## 2026.1011.151'"),
        (lambda t: t.replace("*Released 2026-10-04*", "*Released 2026-10-03*"), "is not the date of 2026.1004.150"),
        (lambda t: t + "\n## 2026.930.149\n\nlate\n", "below the first date release"),
        (lambda t: t + "\n## 2026.1018.152\n\nlate\n", "sits below a 1.x.y heading"),
        (lambda t: t.replace("## 2026.1004.150", "## 2026.1004.150 — Title"), "is not a version heading"),
        (lambda t: t.replace("## 1.2.8", "## Unreleased"), "is not a version heading"),
        (lambda t: t.replace("## 2026.1011.151", "## 2026.1011.0151"), "leading zero"),
    ),
)
def test_the_changelog_contract_refuses(mutate, message: str) -> None:
    text = mutate(CHANGELOG_DATE_TOP)
    version = "2026.1011.151" if "## 2026.1011.151\n" in text else "2026.1004.150"
    with pytest.raises(ValueError) as excinfo:
        _versions().check_changelog(text, version)
    assert message in str(excinfo.value)


def test_the_extractor_refuses_a_version_that_is_not_a_release_version() -> None:
    extract = _release_notes_module().extract
    text = "# Changelog\n\n## 2026.0930.150\n\n*Released 2026-09-30*\n\nnotes\n"
    with pytest.raises(ValueError, match="neither a YYYY.MDD.N nor a 1.x.y"):
        extract(text, "2026.0930.150")
    good = text.replace("2026.0930.150", "2026.930.150")
    assert extract(good, "2026.930.150") == "notes\n\n" + CHANGELOG_FOOTER


def test_the_release_run_holds_the_tag_to_the_version_rule() -> None:
    steps = dict(_job_steps("release.yml", "verify"))
    step = steps["Tag is the next YYYY.MDD.N release"]
    assert "git ls-remote --tags --refs origin 'v*' > \"$RUNNER_TEMP/remote-tags.txt\"" in step
    assert 'python scripts/release_version.py tag "$TAG" --existing-file "$RUNNER_TEMP/remote-tags.txt"' in step
    assert "TAG: ${{ github.ref_name }}" in step
    names = [n for n, _ in _job_steps("release.yml", "verify")]
    assert names.index("Tag is the next YYYY.MDD.N release") < names.index("Tag matches every version surface")


def test_the_version_rule_is_mirrored_locally() -> None:
    script = (ROOT / CI_PARITY).read_text(encoding="utf-8")
    consistency = script[script.index("gate version-consistency"):script.index("gate changelog")]
    assert "release_version.check_surfaces(pkg, tags)" in consistency
    assert '["git", "tag", "--list", "v*"]' in consistency
    changelog = script[script.index("gate changelog"):]
    assert "release_version.check_changelog(" in changelog[:changelog.index("\nPY\n")]


def test_the_redo_accepts_every_released_tag_form() -> None:
    steps = dict(_job_steps("release-redo.yml", "regime"))
    assert 'python3 verifier/scripts/release_version.py release-tag "$TAG"' in steps["Tag input is a release version"]
    module = _versions()
    tags = [t for t in _git("tag", "--list", "v*").split() if re.fullmatch(r"v\d+\.\d+\.\d+", t)]
    assert tags
    for tag in tags:
        assert module.check_release_tag(tag) == tag[1:]


def test_the_platform_switch_is_well_formed() -> None:
    module = _script_module(RELEASE_PLATFORMS, "release_platforms")
    assert module.PLATFORMS_FILE == PLATFORMS_FILE
    assert "windows" in module.read(ROOT)
    for text in ("windows\nlinux\n", "windows\r\nlinux\r\n", "linux\nwindows\n"):
        assert module.parse(text) == {"windows", "linux"}
    for text, message in (
        ("linux\n", "'windows' is not listed"),
        ("windows\nmacos\n", "unknown platform 'macos'"),
        ("windows\nwindows\n", "listed twice"),
    ):
        with pytest.raises(ValueError, match=message):
            module.parse(text)


def test_a_tree_without_the_platform_switch_is_windows_only(tmp_path: Path) -> None:
    module = _script_module(RELEASE_PLATFORMS, "release_platforms")
    assert module.read(tmp_path) == {"windows"}
    # The released tags predate the switch, so a redo of any of them is
    # Windows-only.
    newest = [t for t in _git("tag", "--sort=-v:refname").split() if re.fullmatch(r"v\d+\.\d+\.\d+", t)][0]
    if not _tag_has(newest, PLATFORMS_FILE):
        assert module.read(ROOT, rev=newest) == {"windows"}


def test_the_platform_switch_reads_a_revision_and_fails_on_a_git_error(tmp_path: Path) -> None:
    """Only a file absent from an existing commit means Windows-only; a
    revision git cannot resolve exits 1 by name instead of defaulting."""
    module = _script_module(RELEASE_PLATFORMS, "release_platforms")
    repo = tmp_path / "repo"
    repo.mkdir()
    identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
    _git("init", "-q", cwd=repo)
    (repo / "README").write_text("x\n", encoding="utf-8")
    _git("add", "README", cwd=repo)
    _git(*identity, "commit", "-q", "-m", "a", cwd=repo)
    (repo / ".github").mkdir()
    (repo / PLATFORMS_FILE).write_text("windows\nlinux\n", encoding="utf-8")
    _git("add", PLATFORMS_FILE, cwd=repo)
    _git(*identity, "commit", "-q", "-m", "b", cwd=repo)
    assert module.read(repo, rev="HEAD~1") == {"windows"}
    assert module.read(repo, rev="HEAD") == {"windows", "linux"}
    with pytest.raises(ValueError, match="git cannot resolve the revision 'v9.9.9'"):
        module.read(repo, rev="v9.9.9")
    run = subprocess.run(
        [sys.executable, str(ROOT / RELEASE_PLATFORMS), "--rev", "v9.9.9"],
        cwd=repo, capture_output=True, text=True,
    )
    assert run.returncode == 1 and "git cannot resolve the revision 'v9.9.9'" in run.stderr
    assert run.stdout == ""


@pytest.mark.parametrize("workflow,switch", (("release.yml", "verify"), ("release-redo.yml", "regime")))
def test_the_linux_jobs_run_only_when_the_tag_lists_linux(workflow: str, switch: str) -> None:
    flag = f"needs.{switch}.outputs.linux == 'true'"
    header = _job_header(workflow, switch)
    assert "linux: ${{ steps.platforms.outputs.linux }}" in header
    platforms = dict(_job_steps(workflow, switch))["Release platforms from the tag's tree"]
    assert "release_platforms.py" in platforms and "--github-output" in platforms
    for job in LINUX_JOBS:
        header = _job_header(workflow, job)
        assert "    if: " in header and flag in header.split("    if: ", 1)[1], (workflow, job)
    windows = _job_header(workflow, "release")
    assert f"needs: [{switch}, linux, linux-appimage, linux-smoke, linux-appimage-catalog]" in windows
    assert "!cancelled()" in windows
    assert f"needs.{switch}.result == 'success'" in windows
    assert RELEASE_LINUX_CONDITION[workflow] in " ".join(windows.split())
    # Every Linux step of the Windows job is behind the same switch.
    for name, text in _job_steps(workflow, "release"):
        if "Linux" in name:
            assert f"if: {flag}" in text, (workflow, name)
    verify = dict(_job_steps(workflow, "release"))[RELEASE_VERIFY_DRAFT_STEP]
    assert f"${{{{ {flag} && '-LinuxDir {LINUX_BUNDLE_DIR}' || '' }}}}" in verify


@pytest.mark.parametrize("workflow", ("release.yml", "release-redo.yml"))
def test_the_linux_build_job_is_the_floor_container_with_both_keys(workflow: str) -> None:
    header = _job_header(workflow, "linux")
    assert "runs-on: ubuntu-24.04" in header
    assert "container: ubuntu:22.04" in header
    assert "timeout-minutes:" in header
    steps = dict(_job_steps(workflow, "linux"))
    build = steps["Build, sign and smoke the Linux packages"]
    assert "run: sh scripts/linux-release-build.sh --release" in build
    assert "TAURI_SIGNING_PRIVATE_KEY: ${{ secrets.TAURI_SIGNING_PRIVATE_KEY }}" in build
    assert "TAURI_SIGNING_RPM_KEY: ${{ secrets.TAURI_SIGNING_RPM_KEY }}" in build
    assert 'TAURI_SIGNING_RPM_KEY_PASSPHRASE: ""' in build
    keep = steps["Keep the Linux packages for the Windows job"]
    assert "retention-days: 1" in keep and "if-no-files-found: error" in keep
    for package in ("spectrapdf_*_amd64.deb", "spectrapdf-*-1.x86_64.rpm"):
        assert f"{LINUX_BUNDLE_DIR}/{package}" in keep, package
    # The AppImage comes from its own job; only a legacy tag's build in the
    # redo still writes one.
    assert ("AppImage" in keep) == (workflow == "release-redo.yml"), workflow
    install = steps["Install the build packages"]
    assert "libwebkit2gtk-4.1-dev" in install and "rpm" in install and "tzdata" in install
    assert "=" not in install.split("apt-get install", 1)[1].split("\n", 1)[0], "no version pins"


@pytest.mark.parametrize("workflow,switch", (("release.yml", "verify"), ("release-redo.yml", "regime")))
def test_the_appimage_is_built_on_arch_from_the_deb_and_signed(workflow: str, switch: str) -> None:
    header = _job_header(workflow, "linux-appimage")
    assert "runs-on: ubuntu-24.04" in header
    assert "container: archlinux:latest" in header
    assert f"needs: [{switch}, linux]" in header
    assert "timeout-minutes:" in header
    if workflow == "release-redo.yml":
        assert f"needs.{switch}.outputs.appimage == 'selfcontained'" in header
    steps = _job_steps(workflow, "linux-appimage")
    names = [n for n, _t in steps]
    by_name = dict(steps)
    checkout = steps[0][1]
    assert "actions/checkout@" in checkout
    if workflow == "release-redo.yml":
        assert "ref: refs/tags/${{ inputs.tag }}" in checkout
        assert "git checkout origin/main" not in "\n".join(t for _n, t in steps)
    install = by_name["Install the Arch build packages"]
    assert "run: sh scripts/build-appimage.sh --install-packages" in install
    download = by_name["Download the Linux packages"]
    assert "name: linux-packages" in download and "path: linux-packages" in download
    build = by_name["Build, check, smoke and sign the AppImage"]
    assert ("run: sh scripts/build-appimage.sh --deb linux-packages/spectrapdf_*_amd64.deb "
            "--out linux-appimage --release") in build
    assert "TAURI_SIGNING_PRIVATE_KEY: ${{ secrets.TAURI_SIGNING_PRIVATE_KEY }}" in build
    assert 'TAURI_SIGNING_PRIVATE_KEY_PASSWORD: ""' in build
    assert "TAURI_SIGNING_RPM_KEY" not in "\n".join(t for _n, t in steps)
    keep = by_name["Keep the AppImage for the Windows job"]
    assert "name: linux-appimage" in keep
    for suffix in ("AppImage", "AppImage.zsync", "AppImage.sig"):
        assert f"linux-appimage/spectrapdf_*_amd64.{suffix}\n" in keep + "\n", suffix
    assert "retention-days: 1" in keep and "if-no-files-found: error" in keep
    assert (names.index("Install the Arch build packages") < names.index("Download the Linux packages")
            < names.index("Build, check, smoke and sign the AppImage")
            < names.index("Keep the AppImage for the Windows job"))
    script = (ROOT / "scripts" / "build-appimage.sh").read_text(encoding="utf-8")
    for option in ("  --install-packages)", "    --deb) ", "    --out) ", "    --release) "):
        assert option in script, option
    assert "die \"a release build needs TAURI_SIGNING_PRIVATE_KEY" in script


@pytest.mark.parametrize("workflow,switch", (("release.yml", "verify"), ("release-redo.yml", "regime")))
def test_the_catalog_gate_runs_on_the_ubuntu_22_04_runner_beside_the_install_checks(
    workflow: str, switch: str
) -> None:
    header = _job_header(workflow, "linux-appimage-catalog")
    assert "runs-on: ubuntu-22.04" in header
    assert "container:" not in header, "FUSE and a setuid firejail need the runner itself"
    assert f"needs: [{switch}, linux-appimage]" in header
    assert "timeout-minutes:" in header
    steps = _job_steps(workflow, "linux-appimage-catalog")
    checkout = steps[0][1]
    assert "sparse-checkout-cone-mode: false" in checkout
    for path in ("/scripts/appimage-catalog-gate.sh", "/scripts/posix-common.sh"):
        assert path in checkout, path
    if workflow == "release-redo.yml":
        assert "ref: ${{ github.sha }}" in checkout
        assert f"needs.{switch}.outputs.appimage == 'selfcontained'" in header
    by_name = dict(steps)
    download = by_name["Download the AppImage"]
    assert "name: linux-appimage" in download and "path: linux-appimage" in download
    gate = by_name["The AppImage catalog's checks pass without WebKitGTK and GTK 3"]
    assert "chmod 0755 linux-appimage/spectrapdf_*_amd64.AppImage" in gate
    assert ("sudo --preserve-env=GH_TOKEN sh scripts/appimage-catalog-gate.sh "
            "linux-appimage/spectrapdf_*_amd64.AppImage --work") in gate
    assert "--no-firejail" not in gate
    script = (ROOT / "scripts" / "appimage-catalog-gate.sh").read_text(encoding="utf-8")
    assert 'VERSION_ID="22.04"' in script
    assert "apt_run purge -y $remove" in script
    assert "X-AppImage-Self-Contained=true" in script
    # The GTK 3 purge names the browsers that depend on it and refuses a plan that
    # installs or upgrades anything: an upgrade of the Firefox package runs a snap
    # download inside apt and stalled this job (releases 169 and 172).
    assert 'GTK_DEPENDENTS="firefox microsoft-edge-stable' in script
    purge_block = script.split('step "no GTK 3 and no WebKitGTK"', 1)[1].split("for tool in", 1)[0]
    assert purge_block.index("GTK_DEPENDENTS") < purge_block.index("apt-get -s purge") < purge_block.index("apt_run purge -y $remove")
    assert "grep '^Inst '" in purge_block and "would also install or upgrade packages" in purge_block
    assert 'simulation=$(apt-get -s purge $remove 2>&1) || die' in purge_block


#: The Ubuntu 26.04 install check: the AppImage runs on a system without
#: WebKitGTK and GTK 3 before the .deb installs them.
UBUNTU_SMOKE = f"ubuntu:26.04 sh {LINUX_SMOKE} linux-packages --bare-cli --deb --appimage"
#: The release also checks the distribution Ghostscript the packages depend on
#: and the colour-profile answer an installed package records per user. The
#: redo runs the tag's own smoke script, which can predate those steps.
UBUNTU_RELEASE_SMOKE = (
    f"ubuntu:26.04 sh {LINUX_SMOKE} linux-packages --bare-cli --deb --icc-assent --ghostscript --appimage"
)
FEDORA_RELEASE_SMOKE = (
    f"fedora:44 sh {LINUX_SMOKE} linux-packages --rpm --icc-assent --ghostscript --appimage"
)
#: A legacy tag's AppImage needs the host's WebKitGTK, which the .deb installs.
UBUNTU_LEGACY_SMOKE = f"ubuntu:26.04 sh {LINUX_SMOKE} linux-packages --deb --appimage"


@pytest.mark.parametrize("workflow", ("release.yml", "release-redo.yml"))
def test_the_install_checks_cover_fedora_and_ubuntu(workflow: str) -> None:
    header = _job_header(workflow, "linux-smoke")
    switch = "verify" if workflow == "release.yml" else "regime"
    assert f"needs: [{switch}, linux, linux-appimage]" in header
    steps = _job_steps(workflow, "linux-smoke")
    runs = [t for _n, t in steps if "docker run" in t]
    fedora = runs[0]
    if workflow == "release.yml":
        assert FEDORA_RELEASE_SMOKE in fedora
        assert len(runs) == 2
        assert UBUNTU_RELEASE_SMOKE in runs[1]
    else:
        assert f"fedora:44 sh {LINUX_SMOKE} linux-packages --rpm --appimage" in fedora
        assert len(runs) == 3
        assert UBUNTU_SMOKE in runs[1]
        assert f"if: needs.{switch}.outputs.appimage == 'selfcontained'" in runs[1]
        assert UBUNTU_LEGACY_SMOKE in runs[2]
        assert f"if: needs.{switch}.outputs.appimage != 'selfcontained'" in runs[2]
    for run in runs:
        assert "if:" not in run or "appimage" in run.split("if:", 1)[1].split("\n", 1)[0]
    downloads = [t for n, t in steps if n.startswith("Download the")]
    assert len(downloads) == 2
    assert "name: linux-packages" in downloads[0] and "path: linux-packages" in downloads[0]
    assert "name: linux-appimage" in downloads[1] and "path: linux-packages" in downloads[1]
    checkout = steps[0][1]
    assert "sparse-checkout-cone-mode: false" in checkout
    for path in ("/keys/spectrapdf-rpm-signing.pub.asc", f"/{LINUX_SMOKE}",
                 "/scripts/verify-rpm-signature.sh", "/tests/fixtures/sample.pdf"):
        assert path in checkout, path
    smoke = (ROOT / LINUX_SMOKE).read_text(encoding="utf-8")
    rpm = smoke[smoke.index("    --rpm)"):]
    assert rpm.index("sh scripts/verify-rpm-signature.sh") < rpm.index("dnf -y install")
    # Every step a docker run names is one the smoke script still accepts.
    for run in runs:
        for flag in re.findall(r"(?<= )--[a-z-]+", run.split("linux-packages", 1)[1]):
            assert f"    {flag})" in smoke, (workflow, flag)
    bare = smoke[smoke.index("    --bare-cli)"):smoke.index("    --deb)")]
    assert "ldconfig -p" in bare and "libgtk-3" in bare and "libwebkit2gtk-4" in bare
    if workflow == "release.yml":
        for run in runs:
            flags = run.split("linux-packages", 1)[1].split()
            installed = "--deb" if "--deb" in flags else "--rpm"
            assert flags.index(installed) < flags.index("--icc-assent"), run
        assent = smoke[smoke.index("    --icc-assent)"):smoke.index("    --appimage)")]
        for needle in ('env -u XDG_CONFIG_HOME HOME="$home"', "icc-assent --accept",
                       '"assent": "accepted"', '"container": "package"',
                       '.config/com.spectrapdf.app/icc-assent.json', "/usr/bin/data"):
            assert needle in assent, needle


def test_the_redo_selects_the_appimage_regime_from_the_tag_tree() -> None:
    header = _job_header("release-redo.yml", "regime")
    assert "appimage: ${{ steps.appimage.outputs.regime }}" in header
    select = dict(_job_steps("release-redo.yml", "regime"))["Select the AppImage regime from the tag's tree"]
    assert "id: appimage" in select
    assert "git cat-file -e HEAD:scripts/appimage-catalog-gate.sh" in select
    assert "regime=selfcontained" in select and "regime=legacy" in select
    assert "${{ inputs.tag }}" not in select.split("run: |", 1)[1].split("env:", 1)[0]
    # The tree that introduces the gate builds the AppImage in its own job.
    assert (ROOT / "scripts" / "appimage-catalog-gate.sh").is_file()
    release_build = (ROOT / "scripts" / "linux-release-build.sh").read_text(encoding="utf-8")
    assert "build-appimage.sh --" not in release_build and ".AppImage" not in release_build


def test_the_linux_jobs_precede_any_windows_minutes() -> None:
    assert _workflow_jobs("release.yml") == ["verify", *LINUX_JOBS, "release"]
    assert _workflow_jobs("release-redo.yml") == ["regime", *LINUX_JOBS, "release"]


@pytest.mark.parametrize("workflow,switch", (("release.yml", "verify"), ("release-redo.yml", "regime")))
def test_the_windows_job_collects_both_linux_artifacts_into_one_directory(workflow: str, switch: str) -> None:
    steps = _job_steps(workflow, "release")
    names = [n for n, _t in steps]
    by_name = dict(steps)
    packages = by_name["Download the Linux packages"]
    appimage = by_name["Download the Linux AppImage"]
    assert "name: linux-packages" in packages and "name: linux-appimage" in appimage
    for text in (packages, appimage):
        assert f"path: {LINUX_BUNDLE_DIR}\n" in text + "\n"
    if workflow == "release-redo.yml":
        assert f"needs.{switch}.outputs.appimage == 'selfcontained'" in appimage
    upload = names.index("Upload the Linux packages to the draft")
    assert names.index("Download the Linux packages") < upload
    assert names.index("Download the Linux AppImage") < upload


def _linux_assets(directory: Path, version: str) -> subprocess.CompletedProcess:
    script = "\n".join([
        f". '{ROOT / LINUX_ASSETS}'",
        f"$a = Get-LinuxReleaseAssets -Directory '{directory}' -Version '{version}'",
        "'uploaded=' + (($a.Uploaded | ForEach-Object Name) -join ',')",
        "'checksummed=' + (($a.Checksummed | ForEach-Object Name) -join ',')",
    ])
    return subprocess.run(["pwsh", "-NoProfile", "-Command", script], capture_output=True, text=True)


def test_the_linux_release_uploads_four_files_and_never_the_sig(tmp_path: Path) -> None:
    _require_shell("pwsh")
    version = "2026.1004.151"
    _linux_build(tmp_path, version)
    run = _linux_assets(tmp_path, version)
    assert run.returncode == 0, run.stdout + run.stderr
    lines = run.stdout.splitlines()
    assert (f"uploaded=spectrapdf_{version}_amd64.AppImage,spectrapdf_{version}_amd64.AppImage.zsync,"
            f"spectrapdf_{version}_amd64.deb,spectrapdf-{version}-1.x86_64.rpm") in lines
    assert (f"checksummed=spectrapdf_{version}_amd64.AppImage,spectrapdf_{version}_amd64.deb,"
            f"spectrapdf-{version}-1.x86_64.rpm") in lines


@pytest.mark.parametrize("change", ("missing", "extra", "other-version"))
def test_the_linux_release_refuses_a_directory_that_is_not_this_build(tmp_path: Path, change: str) -> None:
    _require_shell("pwsh")
    version = "2026.1004.151"
    built = _linux_build(tmp_path, version)
    if change == "missing":
        built["zsync"].unlink()
    elif change == "extra":
        (tmp_path / f"spectrapdf_{version}_amd64.AppImage.sig.bak").write_bytes(b"x")
    else:
        built["rpm"].rename(tmp_path / "spectrapdf-2026.1004.150-1.x86_64.rpm")
    run = _linux_assets(tmp_path, version)
    assert run.returncode != 0
    assert _verifier_says(run, f"Linux assets in {tmp_path}")


def test_the_linux_entry_keeps_every_other_manifest_value(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path, version="2026.1004.151", linux=True)
    manifest = json.loads((downloaded / "latest.json").read_text(encoding="utf-8"))
    assert manifest["pub_date"] == "2026-09-02T15:00:00.000Z"
    assert manifest["notes"] == RELEASE_BODY
    assert manifest["version"] == "2026.1004.151"
    assert manifest["platforms"]["linux-x86_64"] == {
        "signature": APPIMAGE_SIGNATURE,
        "url": "https://api.github.com/repos/o/r/releases/assets/104",
    }
    assert sorted(manifest["platforms"]) == ["linux-x86_64", "windows-x86_64", "windows-x86_64-nsis"]
    raw = (downloaded / "latest.json").read_bytes()
    assert b"\r" not in raw and not raw.startswith(b"\xef\xbb\xbf")
    sizes = {a["name"]: a["size"] for a in json.loads((downloaded / "assets.json").read_text(encoding="utf-8"))}
    assert sizes["latest.json"] == len(raw)
    # A re-run replaces the entry instead of adding a second one.
    again = _add_linux_entry(downloaded, tmp_path / "linux", "2026.1004.151")
    assert again.returncode == 0, again.stdout + again.stderr
    assert json.loads((downloaded / "latest.json").read_text(encoding="utf-8")) == manifest


def test_the_draft_verifier_accepts_a_faithful_linux_release(tmp_path: Path) -> None:
    args, _downloaded = _draft_fixture(tmp_path, version="2026.1004.151", linux=True)
    run = _run_verifier(args)
    assert run.returncode == 0, run.stdout + run.stderr
    assert "verified from downloaded bytes: 9 assets hashed, latest.json at 2026.1004.151" in run.stdout


def test_the_draft_verifier_refuses_a_linux_release_without_its_updater_entry(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path, version="2026.1004.151", linux=True)
    _mutate_manifest(downloaded, lambda p: p.pop("linux-x86_64"))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(
        run, "latest.json platforms [windows-x86_64, windows-x86_64-nsis] != "
        "[linux-x86_64, windows-x86_64, windows-x86_64-nsis]")


def test_the_draft_verifier_refuses_an_uploaded_appimage_signature(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path, version="2026.1004.151", linux=True)
    name = "spectrapdf_2026.1004.151_amd64.AppImage.sig"
    shutil.copyfile(tmp_path / "linux" / name, downloaded / name)
    assets = json.loads((downloaded / "assets.json").read_text(encoding="utf-8"))
    assets.append({"name": name, "id": 300, "size": (downloaded / name).stat().st_size})
    (downloaded / "assets.json").write_text(json.dumps(assets))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "draft assets differ from the built set")


def test_the_draft_verifier_refuses_a_linux_entry_naming_the_installer(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path, version="2026.1004.151", linux=True)
    _mutate_manifest(downloaded, lambda p: p["linux-x86_64"].update(url=p["windows-x86_64"]["url"]))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(
        run, "url mismatch (platform linux-x86_64): 'https://api.github.com/repos/o/r/releases/assets/100'")


def test_the_draft_verifier_refuses_a_linux_entry_with_the_installer_signature(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path, version="2026.1004.151", linux=True)
    _mutate_manifest(downloaded, lambda p: p["linux-x86_64"].update(signature=p["windows-x86_64"]["signature"]))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "latest.json signature is not the built AppImage's .sig (platform linux-x86_64)")


def test_the_draft_verifier_refuses_a_stale_linux_checksum(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path, version="2026.1004.151", linux=True)
    deb = "spectrapdf_2026.1004.151_amd64.deb"
    sums = downloaded / "SHA256SUMS.txt"
    lines = sums.read_text(encoding="utf-8").splitlines()
    index = next(i for i, line in enumerate(lines) if line.endswith("  " + deb))
    digest = lines[index].split("  ", 1)[0]
    lines[index] = ("0" if digest[0] != "0" else "1") + digest[1:] + "  " + deb
    body = ("\n".join(lines) + "\n").encode("ascii")
    sums.write_bytes(body)
    (tmp_path / "nsis" / "SHA256SUMS.txt").write_bytes(body)
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, f"SHA256SUMS.txt is wrong for {deb}")


def test_the_draft_verifier_refuses_a_linux_release_whose_checksums_omit_a_package(tmp_path: Path) -> None:
    args, downloaded = _draft_fixture(tmp_path, version="2026.1004.151", linux=True)
    rpm = "spectrapdf-2026.1004.151-1.x86_64.rpm"
    sums = downloaded / "SHA256SUMS.txt"
    lines = [line for line in sums.read_text(encoding="utf-8").splitlines() if not line.endswith(rpm)]
    body = ("\n".join(lines) + "\n").encode("ascii")
    sums.write_bytes(body)
    (tmp_path / "nsis" / "SHA256SUMS.txt").write_bytes(body)
    assets = json.loads((downloaded / "assets.json").read_text(encoding="utf-8"))
    for asset in assets:
        if asset["name"] == "SHA256SUMS.txt":
            asset["size"] = len(body)
    (downloaded / "assets.json").write_text(json.dumps(assets))
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "SHA256SUMS.txt covers")


@pytest.mark.parametrize("tag", ("v2026.0930.150", "v2026.930.65536", "v2026.930", "v2026.930.150-rc1"))
def test_the_draft_verifier_refuses_a_tag_that_is_not_a_release_version(tmp_path: Path, tag: str) -> None:
    args, _downloaded = _draft_fixture(tmp_path)
    args[args.index("-Tag") + 1] = tag
    run = _run_verifier(args)
    assert run.returncode != 0
    assert _verifier_says(run, "-Tag must be a lowercase 'v' release tag")


def test_the_checksum_step_adds_the_linux_packages_only_when_linux_ships() -> None:
    for workflow in ("release.yml", "release-redo.yml"):
        switch = "verify" if workflow == "release.yml" else "regime"
        step = dict(_job_steps(workflow, "release"))["Upload SHA-256 checksums to the draft"]
        assert (f"LINUX_DIR: ${{{{ needs.{switch}.outputs.linux == 'true' && "
                f"'{LINUX_BUNDLE_DIR}' || '' }}}}") in step, workflow
        assert "if ($env:LINUX_DIR) {" in step
        assert ").Checksummed)" in step


def test_the_linux_parity_gates_follow_the_switch_and_fail_without_a_linux_environment() -> None:
    script = (ROOT / CI_PARITY).read_text(encoding="utf-8")
    block = script[script.index('LINUX_RELEASE="$('):script.index("esac", script.index('LINUX_RELEASE="$('))]
    assert "scripts/release_platforms.py" in block
    assert f'LINUX_HOOK="{CI_PARITY_LINUX_HOOK}"' in block
    enabled = block[block.index("linux=true)"):block.index("linux=false)")]
    assert "gate python-linux-toolchain" in enabled and "check-toolchains.py python-linux" in enabled
    on_linux = enabled.index('if [ "$(uname -s)" = "Linux" ]; then')
    direct = enabled.index("gate linux sh scripts/ci-parity-linux.sh")
    hook = enabled.index('elif [ -f "$R/$LINUX_HOOK" ]; then')
    delegated = enabled.index('gate linux sh "$LINUX_HOOK"')
    refused = enabled.index("the Linux gates need a Linux environment; run scripts/ci-parity-linux.sh on a Linux host")
    assert on_linux < direct < hook < delegated < enabled.index("else") < refused
    assert "exit 1" in enabled[refused:], "a host that is neither Linux nor holds the hook must fail the gate"
    # The hook is host-specific: ignored and untracked (check-ignore exits 1
    # for a tracked path).
    _git("check-ignore", "-q", CI_PARITY_LINUX_HOOK)
    linux = (ROOT / CI_PARITY_LINUX).read_text(encoding="utf-8")
    for step in (
        "sh scripts/build-appimage.sh --prepare",
        "sh scripts/build-appimage.sh --check",
        "sh scripts/bundle-libreoffice.sh",
        "sh scripts/bundle-tesseract.sh",
        "sh scripts/bundle-jbig2enc.sh",
        "sh scripts/bundle-dictionaries.sh",
        "sh scripts/bundle-voikko.sh",
        "cargo check --all-targets",
    ):
        assert f"step {step}" in linux, step
    assert 'FLOOR="2.35"' in linux


def test_the_readme_describes_the_linux_release_exactly_when_the_switch_lists_linux() -> None:
    """The README is a public surface: it names the Linux packages, their
    requirements and the policy file in the commit that turns the Linux
    release on, and drops them in the commit that turns it off."""
    module = _script_module(RELEASE_PLATFORMS, "release_platforms")
    linux = "linux" in module.read(ROOT)
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    for claim in ("AppImage", ".deb", ".rpm", "rpm --import", "platform-Windows%20%7C%20Linux",
                  "/etc/spectrapdf/policies.json", "**Linux end users**", "glibc 2.35 or newer",
                  "WebKitGTK 4.1"):
        assert (claim in readme) == linux, (claim, linux)
    if not linux:
        return
    # The package verification lines belong to the code-signing note and
    # nowhere else.
    note = readme[readme.index("> **Code signing:**"):]
    note = note[:note.index("\n\n")]
    for line in ("> sudo rpm --import https://raw.githubusercontent.com/jasonulbright/Spectra-PDF/main/"
                 "keys/spectrapdf-rpm-signing.pub.asc",
                 "> rpm -K spectrapdf-<version>-1.x86_64.rpm"):
        assert line in note, line
    assert readme.count("rpm --import") == 1 and readme.count("rpm -K") == 1


@pytest.mark.parametrize(
    ("workflow", "tag_expression"),
    [("release.yml", "github.ref_name"), ("release-redo.yml", "inputs.tag")],
)
def test_one_release_publisher_runs_per_tag(workflow, tag_expression):
    """Two runs for one tag would edit the same draft release together. Both
    workflows share the group name, so a redo waits for a running release, and
    neither cancels a run that has begun to upload."""
    text = (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8")
    block = text.split("\nconcurrency:\n", 1)[1].split("\n\n", 1)[0]
    assert "group: release-${{ " + tag_expression + " }}" in block
    assert "cancel-in-progress: false" in block
    assert "queue: max" in block  # a waiting redo is kept, not replaced by a later run
