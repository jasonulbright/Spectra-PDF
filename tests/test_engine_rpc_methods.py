"""Lazy RPC dispatch keeps engine startup independent of feature imports."""

import os
import re
import subprocess
import sys
from pathlib import Path
from types import ModuleType

from engine import rpc_methods


def test_rpc_method_table_is_unique_and_excludes_the_fast_ping():
    assert len(rpc_methods.RPC_METHODS) == len(set(rpc_methods.RPC_METHODS))
    assert "ping" not in rpc_methods.RPC_METHODS
    assert len(rpc_methods.RPC_METHODS) == 227


def test_rpc_method_table_matches_the_rust_engine_routes():
    rust_source = Path(__file__).parents[1] / "src-tauri" / "src" / "engine.rs"
    routed = set(
        re.findall(
            r'^\s*\("([a-z0-9_]+)",\s*ProcessClass::',
            rust_source.read_text(),
            re.MULTILINE,
        )
    )

    assert routed == set(rpc_methods.RPC_METHODS) | {"ping"}


def test_rpc_method_aliases_keep_their_registered_names():
    assert rpc_methods.HANDLER_MODULES["engine.split"]["split_plan"] == "plan_split"
    assert (
        rpc_methods.HANDLER_MODULES["engine.office_export"]["supported_export_formats"]
        == "supported_formats"
    )
    assert rpc_methods.HANDLER_MODULES["engine.printer"]["print"] == "print_pdf"


def test_lazy_handler_imports_only_when_called(monkeypatch):
    module_name = "engine._rpc_lazy_test"
    module = ModuleType(module_name)
    module.handle = lambda value: value + 1
    imports = []

    monkeypatch.setitem(rpc_methods.HANDLER_MODULES, module_name, {"lazy_probe": "handle"})
    monkeypatch.setattr(rpc_methods, "import_module", lambda name: imports.append(name) or module)
    rpc_methods._resolve.cache_clear()
    try:
        handler = rpc_methods.lazy_handler("lazy_probe")
        assert imports == []
        assert handler(value=41) == 42
        assert imports == [module_name]
    finally:
        rpc_methods._resolve.cache_clear()


def test_background_preload_visits_each_module_once(monkeypatch):
    imported = []
    monkeypatch.setattr(rpc_methods, "import_module", imported.append)

    rpc_methods.preload_handlers()

    assert imported == [
        module for module in rpc_methods.HANDLER_MODULES
        if module not in rpc_methods._DEFERRED_PRELOAD_MODULES
    ]


def test_numpy_heavy_scan_handler_stays_out_of_background_preload():
    assert {
        "engine.enhance_scan",
        "engine.batch_ocr",
        "engine.guided_actions",
    } <= rpc_methods._DEFERRED_PRELOAD_MODULES
    assert "enhance_scan" in rpc_methods.HANDLER_MODULES["engine.enhance_scan"]
    assert "batch_ocr" in rpc_methods.HANDLER_MODULES["engine.batch_ocr"]
    assert "run_action" in rpc_methods.HANDLER_MODULES["engine.guided_actions"]


def test_preflight_sweep_import_does_not_load_numpy():
    source = Path(__file__).parents[1] / "src"
    env = os.environ.copy()
    env["PYTHONPATH"] = os.pathsep.join(
        [str(source), env.get("PYTHONPATH", "")]
    )
    result = subprocess.run(
        [
            sys.executable,
            "-c",
            "import sys; import engine.preflight_sweep; assert 'numpy' not in sys.modules",
        ],
        env=env,
        capture_output=True,
        text=True,
        timeout=20,
        check=False,
    )
    assert result.returncode == 0, result.stderr


def test_only_persistent_window_role_preloads_handlers():
    assert rpc_methods.should_preload_handlers(["engine", "--spectra-role=window"])
    for role in ("health", "work", "job", "run"):
        assert not rpc_methods.should_preload_handlers(["engine", f"--spectra-role={role}"])
    assert not rpc_methods.should_preload_handlers(["engine"])


def test_heavy_request_modules_are_preloaded_before_the_reader_by_worker_role():
    preload = rpc_methods.modules_to_preload_before_server
    assert preload(["engine", "--spectra-role=job"], {}) == ("engine.mrc",)
    assert preload(["engine", "--spectra-role=work"], {}) == ("engine.mrc",)
    assert preload(["engine", "--spectra-role=run"], {}) == ("engine.guided_actions",)
    assert preload(["engine"], {"SPECTRAPDF_ENGINE_SURFACE": "cli"}) == (
        "engine.mrc",
        "engine.guided_actions",
    )
    assert preload(["engine", "--spectra-role=window"], {}) == ()
    assert preload(["engine", "--spectra-role=health"], {}) == ()
