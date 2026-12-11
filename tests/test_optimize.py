"""Tests for the lossless optimize pass, including in-place output."""

import pikepdf
import pytest

from engine.optimize import optimize


def _doc(path, pages=3):
    pdf = pikepdf.new()
    for _ in range(pages):
        pdf.add_blank_page(page_size=(612, 792))
    with pdf.open_metadata() as meta:
        meta["dc:title"] = "before"
    pdf.save(path)
    pdf.close()


def test_optimize_writes_a_distinct_output(tmp_path):
    src = tmp_path / "in.pdf"
    out = tmp_path / "out.pdf"
    _doc(src)
    report = optimize(str(src), str(out))
    assert out.exists()
    assert report["original_size"] == src.stat().st_size
    assert report["output_size"] == out.stat().st_size
    with pikepdf.open(out) as pdf:
        assert len(pdf.pages) == 3


def test_optimize_accepts_output_equal_to_input(tmp_path):
    """The Compress panel's second step optimizes the file the first step just
    wrote, so `output == file` has to stage rather than save over an open
    input."""
    target = tmp_path / "same.pdf"
    _doc(target)
    before = target.stat().st_size

    report = optimize(str(target), str(target), strip_metadata=True)

    assert report["original_size"] == before
    assert report["output_size"] == target.stat().st_size
    with pikepdf.open(target) as pdf:
        assert len(pdf.pages) == 3
        assert pdf.open_metadata().get("dc:title") is None
    # No staging file left beside the target.
    assert [p.name for p in tmp_path.iterdir()] == ["same.pdf"]


def _all_stream_bytes(path):
    with pikepdf.open(path) as pdf:
        return b"".join(
            o.read_bytes() for o in pdf.objects if isinstance(o, pikepdf.Stream)
        )


def test_the_rebrand_patches_the_staged_file_before_it_lands(tmp_path, monkeypatch):
    """The toolkit rename is applied to the staged file inside the swap, so a
    failure while patching never leaves a rewritten destination behind."""
    import engine.optimize as module

    src = tmp_path / "in.pdf"
    out = tmp_path / "out.pdf"
    _doc(src)
    patched = []
    real = module._rebrand_xmptk

    def spy(path):
        patched.append((path, out.exists()))
        real(path)

    monkeypatch.setattr(module, "_rebrand_xmptk", spy)
    optimize(str(src), str(out), strip_metadata=True, compress_streams=False)
    assert len(patched) == 1
    staged, landed_before_patch = patched[0]
    assert staged != out
    assert landed_before_patch is False
    assert b'xmptk="pikepdf"' not in _all_stream_bytes(out)
    assert sorted(p.name for p in tmp_path.iterdir()) == ["in.pdf", "out.pdf"]


def test_a_failed_rebrand_leaves_no_output(tmp_path, monkeypatch):
    import engine.optimize as module

    src = tmp_path / "in.pdf"
    out = tmp_path / "out.pdf"
    _doc(src)

    def broken(path):
        raise OSError("disk full")

    monkeypatch.setattr(module, "_rebrand_xmptk", broken)
    with pytest.raises(OSError, match="disk full"):
        optimize(str(src), str(out), strip_metadata=True)
    assert sorted(p.name for p in tmp_path.iterdir()) == ["in.pdf"]
