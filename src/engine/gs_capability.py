"""Is a usable Ghostscript configured? — the one place that answers.

Every gs-backed op has to answer "is one there, and does it work?" before it
spawns anything. The Windows install tree and the portable zip carry a copy
in `ghostscript/`, the .deb and .rpm depend on the distribution's package,
and the AppImage carries its own; an explicit path or `PATH_ENV_VAR`
outranks all of them, and the answer can still be "none" (a broken explicit
path, a damaged tree, a host without the package). Answering by file
existence is what this module exists to stop. A path can name a file that is
not a program, a program that cannot initialise, or a build too old for the
flags the engine passes. Each of those reaches the user as a different
broken thing when the answer is `os.path.isfile`, and as one named refusal
when the answer is a probe.

The answer is structured — `available`, `path`, `version`, `reason` — because
callers need the REASON, not a boolean: "no Ghostscript is configured" and
"the configured Ghostscript is too old" lead to different actions, and a
refusal that cannot tell them apart sends the user to the wrong control.

Probing costs two subprocess runs, so it is cached per path + mtime + size:
a rebuilt or replaced binary at the same path re-probes, an unchanged one
answers from the cache for the life of the process.
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

from engine import platform_support

#: The oldest Ghostscript this engine will drive, as (major, minor).
#:
#: The FUNCTIONAL floor is 9.50: `prepress` passes `--permit-file-read=` and
#: `--permit-file-write=` (the destination-profile embed and the ROM-profile
#: extraction cannot work without them), and those options arrived with the
#: 9.50 rework that also made `-dSAFER` the default. An older build rejects
#: them as unknown options, so PDF/X and the CMYK profile paths cannot run at
#: all there.
#:
#: The floor is set at 10.0 rather than 9.50 because 9.5x still shipped the
#: PostScript-based PDF interpreter alongside the C one, and `compare` reads
#: the interpreter's own page-tree behaviour — a short render at rc 0 is how a
#: document end is discovered — to decide what to report. Driving an
#: interpreter generation that behaviour was never measured against risks a
#: WRONG comparison rather than a refusal, and a wrong result is the outcome
#: this whole capability layer exists to avoid. 10.x is also the only
#: generation the suites exercise. This is a minimum, never a pin.
MINIMUM_VERSION = (10, 0)

#: Reasons a capability answer can carry. Named so a caller branches on the
#: reason instead of matching the message text.
NOT_CONFIGURED = "not-configured"
NOT_EXECUTABLE = "not-executable"
PROBE_FAILED = "probe-failed"
VERSION_BELOW_MINIMUM = "version-below-minimum"

#: The first place discovery looks. It is a search candidate, not a configured
#: path: a candidate here that fails gives way to the bundled copy, then PATH.
#: A configured path, from the GUI or the CLI, arrives as the `path` argument
#: of `resolve` instead.
PATH_ENV_VAR = "SPECTRAPDF_GS_PATH"

#: Console executable names, most specific first. The Windows console builds
#: are named for their word size; every other platform installs `gs`.
_CANDIDATE_NAMES = ("gswin64c", "gswin32c", "gs") if os.name == "nt" else ("gs",)

#: Which surface this engine process serves, so a refusal names that
#: surface's fix. The command line sets it to `CLI_SURFACE` on the engine it
#: starts; the window leaves it unset.
SURFACE_ENV_VAR = "SPECTRAPDF_ENGINE_SURFACE"
CLI_SURFACE = "cli"


@dataclass(frozen=True)
class GsCapability:
    """One validated answer about one Ghostscript path."""

    available: bool
    path: str
    version: str
    reason: str
    #: Probe output kept for the settings surface; never matched on.
    detail: str = ""

    def as_dict(self) -> dict:
        return {
            "available": self.available,
            "path": self.path,
            "version": self.version,
            "reason": self.reason,
            "detail": self.detail,
        }


class GsUnavailable(RuntimeError):
    """No usable Ghostscript for an operation that needs one.

    Its own type, not a bare RuntimeError: a door that wants to report
    "unavailable" differently from "this document defeated the conversion"
    must be able to tell them apart without matching message text, which this
    repo bans in control flow. It stays a RuntimeError subclass so the
    existing per-file and per-folder handlers keep turning it into a reported
    row rather than a crash.

    Its text names the fix of the surface the process serves. The message is
    the window's (Preferences); on the command line the text is built from
    the structured fields and names `--gs-path` and `PATH_ENV_VAR` instead.
    Every report row and error reply takes `str()` of the refusal, so each
    one names the fix of the surface that shows it.
    """

    def __init__(
        self,
        message: str,
        *,
        reason: str,
        path: str = "",
        version: str = "",
        detail: str = "",
    ) -> None:
        super().__init__(message)
        self.reason = reason
        self.path = path
        self.version = version
        self.detail = detail

    def __str__(self) -> str:
        if os.environ.get(SURFACE_ENV_VAR) == CLI_SURFACE:
            return _cli_text(self)
        return super().__str__()


# --------------------------------------------------------------------------
# Probing
# --------------------------------------------------------------------------

_CACHE: dict[tuple[str, int, int], GsCapability] = {}
VERSION_BUDGET = 30.0
SMOKE_BUDGET = 60.0
RESOLUTION_BUDGET = 90.0


def _remember_probe_result(key, answer: GsCapability, budget: float) -> None:
    # A failure under the shorter remainder of auto-discovery must not poison
    # a later explicit check that gets the full probe window.
    if budget >= RESOLUTION_BUDGET or answer.reason != PROBE_FAILED:
        _CACHE[key] = answer


def clear_cache() -> None:
    """Forget every probed answer (tests, and a settings change)."""
    _CACHE.clear()


def parse_version(text: str) -> tuple[int, ...]:
    """The leading dotted integers of a `gs --version` line.

    Ghostscript prints `10.07.1`; the zero-padded minor is a spelling, not a
    value, so `10.07` compares as (10, 7) and sorts after 9.50's (9, 50).
    """
    match = re.search(r"(\d+(?:\.\d+)*)", text or "")
    if not match:
        return ()
    return tuple(int(part) for part in match.group(1).split("."))


def _run(cmd: list[str], timeout: float) -> subprocess.CompletedProcess:
    kwargs: dict = {}
    if os.name == "nt":
        # A probe must never flash a console window in the GUI process.
        kwargs["creationflags"] = 0x08000000  # CREATE_NO_WINDOW
    return platform_support.run(
        cmd,
        capture_output=True,
        text=True,
        timeout=timeout,
        stdin=subprocess.DEVNULL,
        **kwargs,
    )


def _smoke(path: str, *, timeout: float = SMOKE_BUDGET) -> tuple[bool, str]:
    """Render one tiny page. True when a raster actually came out.

    `--version` proves a file answers; it does not prove the interpreter can
    initialise, find its `Resource/` tree, or write through `-dSAFER`. Every
    consumer in this engine needs all three, so the probe asks for all three.
    """
    with tempfile.TemporaryDirectory(prefix="spectra_gs_probe_") as work:
        png = Path(work) / "probe.png"
        try:
            result = _run(
                [
                    path, "-q", "-dNOPAUSE", "-dBATCH", "-dSAFER",
                    "-sDEVICE=png16m", "-g16x16", "-r72",
                    f"-sOutputFile={png}",
                    "-c", "0 0 moveto 16 16 lineto 0.5 setlinewidth stroke showpage",
                ],
                timeout=timeout,
            )
        except (OSError, subprocess.SubprocessError) as exc:
            return False, str(exc)
        if result.returncode != 0:
            return False, (result.stderr or result.stdout or "").strip()
        if not png.is_file() or png.stat().st_size == 0:
            return False, "the probe render produced no output"
        return True, ""


def probe(path: str | Path) -> GsCapability:
    """Validate ONE candidate path. Cached per path + mtime + size."""
    return _probe_with_budget(path, RESOLUTION_BUDGET)


def _probe_with_budget(path: str | Path, budget: float) -> GsCapability:
    started = time.monotonic()
    text = str(path or "")
    if not text:
        return GsCapability(False, "", "", NOT_CONFIGURED)
    try:
        stat = os.stat(text)
    except OSError:
        return GsCapability(False, text, "", NOT_EXECUTABLE)
    if not os.path.isfile(text):
        return GsCapability(False, text, "", NOT_EXECUTABLE)

    key = (os.path.abspath(text), stat.st_mtime_ns, stat.st_size)
    cached = _CACHE.get(key)
    if cached is not None:
        return cached

    try:
        version_run = _run([text, "--version"], timeout=min(VERSION_BUDGET, budget))
    except (OSError, subprocess.SubprocessError) as exc:
        answer = GsCapability(False, text, "", PROBE_FAILED, str(exc))
        _remember_probe_result(key, answer, budget)
        return answer

    version = (version_run.stdout or "").strip().splitlines()
    version_text = version[0].strip() if version else ""
    if version_run.returncode != 0 or not version_text:
        answer = GsCapability(
            False, text, "", PROBE_FAILED,
            (version_run.stderr or "").strip() or "no version was reported",
        )
        _remember_probe_result(key, answer, budget)
        return answer

    parsed = parse_version(version_text)
    if not parsed or parsed[:2] < MINIMUM_VERSION:
        answer = GsCapability(False, text, version_text, VERSION_BELOW_MINIMUM)
        _remember_probe_result(key, answer, budget)
        return answer

    smoke_budget = min(SMOKE_BUDGET, budget - (time.monotonic() - started))
    if smoke_budget <= 0:
        answer = GsCapability(
            False, text, version_text, PROBE_FAILED,
            "the capability check exceeded its total time budget",
        )
        _remember_probe_result(key, answer, budget)
        return answer

    ok, detail = _smoke(text, timeout=smoke_budget)
    answer = (
        GsCapability(True, text, version_text, "")
        if ok
        else GsCapability(False, text, version_text, PROBE_FAILED, detail)
    )
    _remember_probe_result(key, answer, budget)
    return answer


# --------------------------------------------------------------------------
# Discovery
# --------------------------------------------------------------------------


def _looks_like_a_path(text: str) -> bool:
    return bool(text) and (os.sep in text or bool(os.altsep and os.altsep in text))


def bundled_candidates() -> list[str]:
    """The Windows install tree's `ghostscript/gswin64c.exe`, when it exists.

    Only files count: an empty stub `ghostscript/` folder (the CI resource
    stubs) must leave the answer NOT_CONFIGURED rather than turn it into
    NOT_EXECUTABLE for a path nothing was ever going to run. The AppImage's
    own `bin/gs` needs no entry here: the image puts its `bin/` first on PATH.
    """
    if os.name != "nt":
        return []
    return [
        str(candidate)
        for candidate in platform_support.vendored_candidates(
            Path(__file__).parent, "ghostscript", "gswin64c.exe"
        )
        if candidate.is_file()
    ]


def discover() -> list[str]:
    """Candidate paths when nothing explicit was configured, best first.

    The environment override, then the bundled copy, then PATH. A bare
    command name is never spawned blind: `shutil.which` turns it into a real
    path first, and that path is then probed like any other. Registry-installed
    copies that are not on PATH are found on the Rust side and arrive here as
    an explicit path.
    """
    found: list[str] = []
    override = os.environ.get(PATH_ENV_VAR, "").strip()
    if override:
        found.append(override)
    for candidate in bundled_candidates():
        if candidate not in found:
            found.append(candidate)
    for name in _CANDIDATE_NAMES:
        resolved = shutil.which(name)
        if resolved and resolved not in found:
            found.append(resolved)
    return found


#: The detail of a configured path refused for its name.
NOT_GHOSTSCRIPT_NAME = "this program name is not a Ghostscript name"


def names_ghostscript(path: str) -> bool:
    """Whether the file name in `path` is one a Ghostscript program has.

    `gs`, `gsc`, `gswin64c`, `gswin32c` and the like, `gs-10.05`, or a name
    with "ghostscript" in it, with or without `.exe`. Either slash separates
    folders, whatever the platform. The Rust host applies the same rule.
    """
    name = re.split(r"[\\/]", path.strip())[-1].lower()
    stem = name[:-4] if name.endswith(".exe") else name
    return (
        stem in ("gs", "gsc")
        or stem.startswith("gswin")
        or stem.startswith("gs-")
        or "ghostscript" in stem
    )


def resolve(path: str | Path | None = None) -> GsCapability:
    """The capability answer for `path`, or for what discovery turns up.

    `path` carries the distinction every caller shares. An empty or blank
    value means nothing is configured, and it is the only value discovery
    answers. Any other value is configured and is the whole answer, even when
    it fails: silently running a different Ghostscript than the one the user
    named is how a settings screen starts lying. A path is probed as given; a
    bare command name (the old `or "gs"` shape) resolves through PATH under
    that name only.
    """
    text = str(path or "").strip()
    if text:
        if not names_ghostscript(text):
            # The path arrives with the request. Probing runs it, so a program
            # whose name is not Ghostscript's is never started.
            return GsCapability(False, text, "", NOT_EXECUTABLE, NOT_GHOSTSCRIPT_NAME)
        if _looks_like_a_path(text):
            return probe(text)
        # A bare name is still explicit. It resolves through PATH before
        # anything is spawned — and a name PATH cannot resolve is the answer,
        # not a reason to go looking for some other install.
        resolved = shutil.which(text)
        return probe(resolved) if resolved else GsCapability(
            False, text, "", NOT_EXECUTABLE
        )

    return _resolve_candidates_with(discover(), RESOLUTION_BUDGET, _probe_with_budget)


def _resolve_candidates_with(candidates, budget: float, probe_candidate) -> GsCapability:
    deadline = time.monotonic() + budget
    first_failure: GsCapability | None = None
    first_candidate = True
    for candidate in candidates:
        remaining = budget if first_candidate else deadline - time.monotonic()
        if remaining <= 0:
            return GsCapability(
                False,
                first_failure.path if first_failure else "",
                "",
                PROBE_FAILED,
                "Ghostscript discovery exceeded its total time budget.",
            )
        first_candidate = False
        answer = probe_candidate(candidate, remaining)
        if answer.available:
            return answer
        if time.monotonic() >= deadline:
            return GsCapability(
                False,
                candidate,
                answer.version,
                PROBE_FAILED,
                "Ghostscript discovery exceeded its total time budget.",
            )
        if first_failure is None:
            first_failure = answer
    return first_failure or GsCapability(False, "", "", NOT_CONFIGURED)


def _refuse(answer: GsCapability) -> None:
    """Raise the named refusal for one unavailable answer.

    The window's four messages are authored HERE, as literals, and nowhere
    else: the refusal table (`scripts/engine_message_sweep.py`) enumerates
    raise sites, so a message assembled somewhere else would reach the UI
    unlocalized. `message()` reads them back rather than restating them. The
    command line's text is `_cli_text`'s, built from the same answer.
    """
    if answer.reason == NOT_EXECUTABLE:
        raise GsUnavailable(
            f"Ghostscript is required for this operation and there is no program "
            f"at {answer.path}. Reinstall Spectra PDF, or choose a Ghostscript "
            f"program in Preferences > Engine.",
            reason=answer.reason,
            path=answer.path,
            version=answer.version,
            detail=answer.detail,
        )
    if answer.reason == PROBE_FAILED:
        raise GsUnavailable(
            f"Ghostscript at {answer.path} did not pass its capability check "
            f"({answer.detail or 'the probe render produced nothing'}). Reinstall "
            f"Spectra PDF, or choose a Ghostscript program in Preferences > Engine.",
            reason=answer.reason,
            path=answer.path,
            version=answer.version,
            detail=answer.detail,
        )
    if answer.reason == VERSION_BELOW_MINIMUM:
        raise GsUnavailable(
            f"Ghostscript {answer.version or '(unknown version)'} at {answer.path} "
            f"is older than the {_minimum_text()} this build requires. Reinstall "
            f"Spectra PDF, or choose a Ghostscript program in Preferences > Engine.",
            reason=answer.reason,
            path=answer.path,
            version=answer.version,
            detail=answer.detail,
        )
    raise GsUnavailable(
        "Ghostscript is required for this operation and none is configured. "
        "Reinstall Spectra PDF, or choose a Ghostscript program in "
        "Preferences > Engine.",
        reason=NOT_CONFIGURED,
        path=answer.path,
        version=answer.version,
        detail=answer.detail,
    )


def _cli_text(refusal: GsUnavailable) -> str:
    """The command line's text for one refusal, from its structured fields.

    English only and never localized: the renderer never receives it, so it
    has no row in the refusal table.
    """
    fix = (
        "Reinstall Spectra PDF, or name a Ghostscript program with --gs-path or "
        f"the {PATH_ENV_VAR} environment variable."
    )
    if refusal.reason == NOT_EXECUTABLE:
        return (
            f"Ghostscript is required for this operation and there is no program "
            f"at {refusal.path}. {fix}"
        )
    if refusal.reason == PROBE_FAILED:
        return (
            f"Ghostscript at {refusal.path} did not pass its capability check "
            f"({refusal.detail or 'the probe render produced nothing'}). {fix}"
        )
    if refusal.reason == VERSION_BELOW_MINIMUM:
        return (
            f"Ghostscript {refusal.version or '(unknown version)'} at {refusal.path} "
            f"is older than the {_minimum_text()} this build requires. {fix}"
        )
    return (
        f"Ghostscript is required for this operation and none is configured. {fix}"
    )


def _minimum_text() -> str:
    return ".".join(str(n) for n in MINIMUM_VERSION)


def message(answer: GsCapability) -> str:
    """The English refusal for one unavailable answer ("" when it is usable)."""
    if answer.available:
        return ""
    try:
        _refuse(answer)
    except GsUnavailable as exc:
        return str(exc)
    return ""


def require(path: str | Path | None = None) -> GsCapability:
    """`resolve`, but an unusable answer is raised as the one named refusal."""
    answer = resolve(path)
    if not answer.available:
        _refuse(answer)
    return answer


def describe(path: str | Path | None = None) -> dict:
    """The structured answer plus its English reason, for a settings surface."""
    answer = resolve(path)
    payload = answer.as_dict()
    payload["message"] = "" if answer.available else message(answer)
    payload["minimum_version"] = _minimum_text()
    return payload
