"""Reads whose size an untrusted document decides.

A few hundred kilobytes of Flate data can inflate to gigabytes. Each read here
is measured before it is held, so a bomb costs a refusal or an unreadable
verdict, never the memory it asks for.
"""

import json
import os
import subprocess
import sys
import textwrap
import zlib

import pikepdf
import pytest
from pikepdf import Array, Dictionary, Name, String

from engine.document_js import MAX_SCRIPT_BYTES, decode_js
from engine.pdf_fonts import bounded_read, decoded_within

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "src")


def _deflate(size: int, level: int = 9) -> bytes:
    co = zlib.compressobj(level)
    chunk = b" " * (1 << 20)
    return b"".join(co.compress(chunk) for _ in range(size >> 20)) + co.flush()


def _js_bomb_pdf(path: str, size: int) -> str:
    pdf = pikepdf.new()
    pdf.add_blank_page()
    js = pdf.make_stream(b"")
    js.write(_deflate(size), filter=Name.FlateDecode)
    widget = pdf.make_indirect(
        Dictionary(
            Type=Name.Annot, Subtype=Name.Widget, FT=Name.Tx, T=String("f"),
            Rect=Array([0, 0, 100, 20]), P=pdf.pages[0].obj,
            AA=Dictionary(K=Dictionary(S=Name.JavaScript, JS=js)),
        )
    )
    pdf.pages[0].obj.Annots = Array([widget])
    pdf.Root.AcroForm = Dictionary(Fields=Array([widget]))
    pdf.save(path)
    return path


def test_an_oversized_script_is_present_but_unreadable(tmp_dir):
    path = _js_bomb_pdf(os.path.join(tmp_dir, "bomb.pdf"), 64 * 1024 * 1024)
    with pikepdf.open(path) as pdf:
        action = pdf.pages[0].obj.Annots[0].AA.K
        assert decode_js(action) == ""


def test_read_form_fields_on_a_script_bomb_returns_a_small_result(tmp_dir):
    from engine.forms import read_form_fields

    path = _js_bomb_pdf(os.path.join(tmp_dir, "bomb.pdf"), 64 * 1024 * 1024)
    result = read_form_fields(path)
    assert len(json.dumps(result, default=str)) < 100_000


def test_a_script_within_the_cap_still_reads(tmp_dir):
    pdf = pikepdf.new()
    stream = pdf.make_stream(b"")
    stream.write(zlib.compress(b"app.alert(1);"), filter=Name.FlateDecode)
    assert decode_js(Dictionary(S=Name.JavaScript, JS=stream)) == "app.alert(1);"


def test_a_two_layer_flate_bomb_is_measured_through_every_layer():
    pdf = pikepdf.new()
    inner = _deflate(64 * 1024 * 1024)
    stream = pdf.make_stream(b"")
    stream.write(
        zlib.compress(inner, 9),
        filter=Array([Name.FlateDecode, Name.FlateDecode]),
    )
    assert decoded_within(stream, MAX_SCRIPT_BYTES) is False
    assert bounded_read(stream, MAX_SCRIPT_BYTES) == (None, True)
    assert decode_js(Dictionary(S=Name.JavaScript, JS=stream)) == ""


@pytest.mark.skipif(sys.platform == "win32", reason="resource.getrusage is POSIX only")
@pytest.mark.timeout(240)
def test_the_script_bomb_does_not_grow_the_process(tmp_dir):
    """Measured in a fresh process so the peak belongs to this read alone."""
    path = _js_bomb_pdf(os.path.join(tmp_dir, "bomb.pdf"), 400 * 1024 * 1024)
    probe = textwrap.dedent(
        f"""
        import json, resource, sys
        sys.path.insert(0, {SRC!r})
        from engine.forms import read_form_fields
        import engine.document_js
        before = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        result = read_form_fields({path!r})
        after = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        print(json.dumps({{"grew_kb": after - before, "size": len(json.dumps(result, default=str))}}))
        """
    )
    done = subprocess.run(
        [sys.executable, "-c", probe], capture_output=True, text=True, timeout=200
    )
    assert done.returncode == 0, done.stderr
    report = json.loads(done.stdout.strip().splitlines()[-1])
    assert report["size"] < 100_000
    assert report["grew_kb"] < 300 * 1024, report


# ── scan passes decode no image larger than the pixel budget ───────────────


def _huge_scan_pdf(path: str) -> str:
    pdf = pikepdf.new()
    image = pdf.make_stream(zlib.compress(b"\x00" * 1024))
    image.Type = Name.XObject
    image.Subtype = Name.Image
    image.Width = 40000
    image.Height = 40000
    image.ColorSpace = Name.DeviceRGB
    image.BitsPerComponent = 8
    image.Filter = Name.FlateDecode
    page = pdf.add_blank_page(page_size=(612, 792))
    page.Resources = Dictionary(XObject=Dictionary(Im0=image))
    page.Contents = pdf.make_stream(b"q 612 0 0 792 0 0 cm /Im0 Do Q")
    pdf.save(path)
    return path


def test_the_classifier_refuses_a_page_image_past_the_pixel_budget(tmp_dir):
    from engine.mrc_classify import classify_page

    path = _huge_scan_pdf(os.path.join(tmp_dir, "huge.pdf"))
    with pikepdf.open(path) as pdf:
        candidate, reason = classify_page(pdf, pdf.pages[0], 1)
    assert candidate is None
    assert reason == "the page image is too large to process"


@pytest.mark.parametrize("module_name", ["mrc", "enhance_scan"])
def test_a_lift_never_decodes_an_image_past_the_pixel_budget(tmp_dir, monkeypatch, module_name):
    import importlib

    from engine.mrc_classify import _Candidate

    module = importlib.import_module(f"engine.{module_name}")

    class Refuse:
        def __init__(self, *_args, **_kwargs):
            raise AssertionError("the oversized image was decoded")

    monkeypatch.setattr(module.pikepdf, "PdfImage", Refuse)
    path = _huge_scan_pdf(os.path.join(tmp_dir, "huge.pdf"))
    candidate = _Candidate(page_number=1, index=0, rect=(0, 0, 612, 792),
                           width=40000, height=40000, source_dpi=4705)
    with pikepdf.open(path) as pdf:
        if module_name == "mrc":
            assert module._lift_image(pdf, pdf.pages[0], candidate) is None
        else:
            image, _filter = module._lift(pdf, pdf.pages[0], candidate)
            assert image is None


# ── extraction of embedded files ───────────────────────────────────────────


def _attachment_bomb(path: str, size: int, declared: int | None = None) -> str:
    pdf = pikepdf.new()
    pdf.add_blank_page()
    pdf.attachments["bomb.bin"] = pikepdf.AttachedFileSpec(pdf, b"x", filename="bomb.bin")
    stream = pdf.attachments["bomb.bin"].get_file().obj
    stream.write(_deflate(size), filter=Name.FlateDecode)
    stream.Params = Dictionary(Size=declared if declared is not None else 1)
    pdf.save(path)
    return path


def test_extracting_an_attachment_that_inflates_past_the_cap_refuses(tmp_dir, monkeypatch):
    import engine.attachments as attachments

    monkeypatch.setattr(attachments, "MAX_EXTRACT_BYTES", 4 * 1024 * 1024)
    src = _attachment_bomb(os.path.join(tmp_dir, "in.pdf"), 32 * 1024 * 1024)
    out = os.path.join(tmp_dir, "out.bin")
    with pytest.raises(ValueError, match="too large to extract"):
        attachments.extract_attachment(src, "bomb.bin", out)
    assert not os.path.exists(out)


def test_a_declared_size_past_the_cap_refuses_before_reading(tmp_dir, monkeypatch):
    import engine.attachments as attachments
    import engine.portfolio as portfolio

    monkeypatch.setattr(attachments, "MAX_EXTRACT_BYTES", 4 * 1024 * 1024)
    src = _attachment_bomb(os.path.join(tmp_dir, "in.pdf"), 1 << 20, declared=1 << 30)
    with pytest.raises(ValueError, match="too large to extract"):
        portfolio.extract_member_to_dir(src, "bomb.bin", os.path.join(tmp_dir, "dest"))


def test_an_ordinary_attachment_still_extracts(tmp_dir):
    from engine.attachments import extract_attachment

    pdf = pikepdf.new()
    pdf.add_blank_page()
    pdf.attachments["a.txt"] = pikepdf.AttachedFileSpec(pdf, b"hello" * 1000, filename="a.txt")
    src = os.path.join(tmp_dir, "in.pdf")
    pdf.save(src)
    out = os.path.join(tmp_dir, "a.txt")
    assert extract_attachment(src, "a.txt", out)["size"] == 5000
    with open(out, "rb") as handle:
        assert handle.read() == b"hello" * 1000


def _image(pdf, color_space, width=4000, height=4000):
    image = pdf.make_stream(zlib.compress(b"\x00" * 1024))
    image.Type = Name.XObject
    image.Subtype = Name.Image
    image.Width = width
    image.Height = height
    image.ColorSpace = color_space
    image.BitsPerComponent = 8
    image.Filter = Name.FlateDecode
    return image


def test_an_image_size_counts_every_colorant():
    from engine.mrc_classify import image_too_large

    pdf = pikepdf.new()
    tint = pdf.make_stream(b"{}")
    tint.FunctionType = 4
    tint.Domain = Array([0, 1] * 8)
    tint.Range = Array([0, 1] * 4)
    eight = Array([Name(f"/Ink{i}") for i in range(8)])
    devicen = Array([Name.DeviceN, eight, Name.DeviceCMYK, tint])
    icc = pdf.make_stream(b"")
    icc.N = 8
    icc_eight = Array([Name.ICCBased, icc])
    # 8,000 x 8,000 is under the pixel budget; at eight samples a pixel it is
    # far over the byte budget, and at four it was not.
    assert image_too_large(_image(pdf, devicen, 8000, 8000))
    assert image_too_large(_image(pdf, icc_eight, 8000, 8000))
    assert not image_too_large(_image(pdf, Name.DeviceRGB, 8000, 8000))
    assert not image_too_large(_image(pdf, Name.DeviceCMYK, 8000, 8000))


def test_the_classifier_refuses_a_devicen_or_many_component_page_image(tmp_dir):
    from engine.mrc_classify import _image_refusal

    pdf = pikepdf.new()
    tint = pdf.make_stream(b"{}")
    devicen = Array([Name.DeviceN, Array([Name.Cyan, Name.Spot]), Name.DeviceCMYK, tint])
    assert "DeviceN" in _image_refusal(_image(pdf, devicen))
    icc = pdf.make_stream(b"")
    icc.N = 6
    assert "more than four" in _image_refusal(_image(pdf, Array([Name.ICCBased, icc])))
    assert _image_refusal(_image(pdf, Name.DeviceRGB)) is None
    assert _image_refusal(_image(pdf, Name.DeviceCMYK)) is None


# ── XFA datasets and catalog XMP are read only within a bound ──────────────


def test_an_xfa_datasets_bomb_is_unreadable_not_inflated(monkeypatch):
    import engine.forms as forms

    monkeypatch.setattr(forms, "MAX_DATASETS_BYTES", 1 << 20)
    pdf = pikepdf.new()
    pdf.add_blank_page()
    datasets = pdf.make_stream(b"")
    datasets.write(_deflate(8 << 20), filter=Name.FlateDecode)
    pdf.Root.AcroForm = Dictionary(
        Fields=Array([]), XFA=Array([String("datasets"), datasets])
    )
    stream, packet = forms._open_datasets(pdf)
    assert stream is not None
    assert packet is None


def test_a_catalog_xmp_bomb_is_an_unreadable_claim(monkeypatch):
    import engine.pdf_save as pdf_save

    monkeypatch.setattr(pdf_save, "MAX_XMP_BYTES", 1 << 20)
    pdf = pikepdf.new()
    pdf.add_blank_page()
    meta = pdf.make_stream(b"")
    meta.write(_deflate(8 << 20), filter=Name.FlateDecode)
    pdf.Root.Metadata = meta
    assert pdf_save.pdfa_claim(pdf) == pdf_save.UNREADABLE


def test_an_ordinary_catalog_xmp_still_reads_its_claim():
    import engine.pdf_save as pdf_save

    pdf = pikepdf.new()
    pdf.add_blank_page()
    pdf.Root.Metadata = pdf.make_stream(
        b'<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF '
        b'xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">'
        b'<rdf:Description xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/" '
        b'pdfaid:part="2" pdfaid:conformance="B"/></rdf:RDF></x:xmpmeta>'
    )
    assert pdf_save.pdfa_claim(pdf) == 2
