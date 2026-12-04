"""
Spectra PDF Engine - JSON-RPC 2.0 server over stdin/stdout.

Receives requests from the Tauri backend, dispatches to
the appropriate handler, and returns results.
"""

import sys

# The JSON-RPC channel is UTF-8 BY CONTRACT. On Windows an embedded Python
# defaults its stdio to the ANSI codepage (cp1252), which silently decodes the
# Rust side's UTF-8 request bytes as cp1252 — mojibake for EVERY non-ASCII
# value on every text-carrying op (metadata titles, watermark text, form
# values, bookmark titles, signer names), in the GUI and the CLI alike, and it
# corrupts valid values, such as "José García", and can turn non-WinAnsi text
# into cp1252 gibberish that passes later encoding checks.
# Reconfigure both directions before the server reads anything. The spawners
# also set PYTHONUTF8=1 (engine.rs / cli.rs) as belt-and-suspenders — this
# line is the authoritative fix that holds no matter how the engine is run.
sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8")

def ping() -> dict:
    return {"status": "ok", "engine": "spectra-pdf", "version": "0.2.0"}


def _sweep_stale_temp() -> None:
    """Remove what a killed engine left in the temporary directory: staged
    writes and Ghostscript argument folders (each holding a stored password).

    Both sweeps list the whole temporary directory, which on a long-lived
    Windows machine holds tens of thousands of entries. They run on a thread
    beside the server so they cannot delay the ready line or first request.
    Both only touch entries
    whose owning process is provably dead — this process's own stages carry
    its pid and its argument folders are younger than the stale age — so a
    request served meanwhile never races them, and `staging_target` still
    reclaims a write's own folder before using it."""
    import tempfile

    from engine.inplace import reclaim_stale_stages
    from engine.credentials import remove_stale_gs_argfiles

    reclaim_stale_stages(tempfile.gettempdir())
    remove_stale_gs_argfiles()


def main() -> None:
    import threading

    from engine import platform_support
    from engine.ipc import JsonRpcServer
    from engine.rpc_methods import (
        RPC_METHODS,
        lazy_handler,
        modules_to_preload_before_server,
        preload_handlers,
        should_preload_handlers,
    )

    # Import heavy first-call modules before JsonRpcServer starts its stdin
    # reader thread. Importing them on the first request can stall the
    # handler while that reader is active. The window process keeps lazy
    # imports to preserve its fast first response.
    modules = modules_to_preload_before_server(sys.argv)
    if modules:
        from importlib import import_module

        for module in modules:
            import_module(module)

    platform_support.adopt_lease_channel()
    server = JsonRpcServer()
    server.register("ping", ping)
    for method in RPC_METHODS:
        server.register(method, lazy_handler(method))

    # Readiness is the interactive ping contract. Feature handlers are already
    # routable through lazy imports, while the full module set warms beside the
    # server instead of delaying this window's first response.
    print("engine: ready", file=sys.stderr, flush=True)
    if should_preload_handlers(sys.argv):
        threading.Thread(target=preload_handlers, name="engine-preload", daemon=True).start()
    sweep = threading.Thread(target=_sweep_stale_temp, name="stale-temp-sweep", daemon=True)
    sweep.start()
    server.run(input_stream=sys.stdin, output_stream=sys.stdout)
    # A short-lived CLI engine can finish before the sweep does; give it a
    # bounded moment so stale argument folders are not left to the next start.
    sweep.join(timeout=2.0)

if __name__ == "__main__":
    main()
