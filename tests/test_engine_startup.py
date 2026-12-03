"""Update-trial readiness must exercise the native PDF runtime."""

import builtins
from pathlib import Path
import subprocess
import sys

import pytest

from engine.startup import verify_pdf_engine


def test_pdf_engine_readiness_opens_a_minimal_document():
    assert verify_pdf_engine() == {"ready": True}


def test_pdf_engine_readiness_runs_from_the_staged_runtime(tmp_path):
    script = Path(__file__).resolve().parents[1] / "src" / "engine" / "startup.py"
    run = subprocess.run(
        [sys.executable, "-I", "-B", str(script)],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=15,
    )
    assert run.returncode == 0, run.stderr


def test_pdf_engine_readiness_propagates_native_import_failure(monkeypatch):
    original = builtins.__import__

    def reject_pikepdf(name, *args, **kwargs):
        if name == "pikepdf":
            raise ImportError("native core unavailable")
        return original(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", reject_pikepdf)
    with pytest.raises(ImportError, match="native core unavailable"):
        verify_pdf_engine()
