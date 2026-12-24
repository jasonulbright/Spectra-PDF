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


# ── a color space named through the resources is counted as what it names ──


def test_an_image_color_space_named_through_the_resources_is_resolved():
    from engine.mrc_classify import _image_refusal, image_too_large

    pdf = pikepdf.new()
    tint = pdf.make_stream(b"{}")
    devicen = Array([Name.DeviceN, Array([Name.Cyan, Name.Spot]), Name.DeviceCMYK, tint])
    icc = pdf.make_stream(b"")
    icc.N = 8
    resources = Dictionary(ColorSpace=Dictionary(
        Spot=devicen, Wide=Array([Name.ICCBased, icc]), Plain=Name.DeviceRGB,
        Hop=Name("/Wide"), Loop=Name("/Loop"),
    ))
    assert "DeviceN" in _image_refusal(_image(pdf, Name("/Spot")), resources=resources)
    assert "more than four" in _image_refusal(_image(pdf, Name("/Hop")), resources=resources)
    assert image_too_large(_image(pdf, Name("/Wide"), 8000, 8000), resources)
    assert image_too_large(_image(pdf, Name("/Hop"), 8000, 8000), resources)
    assert _image_refusal(_image(pdf, Name("/Plain")), resources=resources) is None
    assert not image_too_large(_image(pdf, Name("/Plain"), 8000, 8000), resources)
    # A name that resolves to nothing, or only to itself, is refused and
    # cannot be measured.
    for name in ("/Loop", "/Missing"):
        assert "not defined" in _image_refusal(_image(pdf, Name(name)), resources=resources)
        assert image_too_large(_image(pdf, Name(name), 100, 100), resources)
    assert "not defined" in _image_refusal(_image(pdf, Name("/Spot")))


def test_the_classifier_resolves_a_named_page_image_color_space(tmp_dir):
    from engine.mrc_classify import classify_page

    pdf = pikepdf.new()
    pdf.add_blank_page(page_size=(612, 792))
    tint = pdf.make_stream(b"{}")
    devicen = Array([Name.DeviceN, Array([Name.Cyan, Name.Spot]), Name.DeviceCMYK, tint])
    page = pdf.pages[0]
    page.obj.Resources = Dictionary(
        XObject=Dictionary(Im0=_image(pdf, Name("/Spot"), 200, 200)),
        ColorSpace=Dictionary(Spot=devicen),
    )
    page.obj.Contents = pdf.make_stream(b"q 612 0 0 792 0 0 cm /Im0 Do Q")
    candidate, decision = classify_page(pdf, page, 1)
    assert candidate is None
    assert "DeviceN" in decision


# ── the raw read is bounded before it is copied ─────────────────────────────


def _lying_length_pdf(path: str, payload: bytes, filler: int) -> str:
    """A catalog XMP whose stored data runs `filler` bytes past a small Flate
    packet while its /Length says 1, so qpdf recovers the real length."""
    pdf = pikepdf.new()
    pdf.add_blank_page()
    meta = pdf.make_stream(b"")
    meta.write(zlib.compress(payload) + b"\x00" * filler, filter=Name.FlateDecode)
    pdf.Root.Metadata = meta
    pdf.save(path, compress_streams=False, stream_decode_level=pikepdf.StreamDecodeLevel.none,
             object_stream_mode=pikepdf.ObjectStreamMode.disable, fix_metadata_version=False)
    raw = open(path, "rb").read()
    declared = f"/Length {len(zlib.compress(payload)) + filler}".encode()
    assert raw.count(declared) == 1
    with open(path, "wb") as handle:
        handle.write(raw.replace(declared, b"/Length 1".ljust(len(declared)), 1))
    return path


_XMP = (
    b'<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF '
    b'xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">'
    b'<rdf:Description xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/" '
    b'pdfaid:part="2" pdfaid:conformance="B"/></rdf:RDF></x:xmpmeta>'
)


def test_a_stored_size_past_the_ceiling_refuses_before_the_raw_read(tmp_dir, monkeypatch):
    import engine.pdf_save as pdf_save
    from engine.pdf_fonts import stored_size_bound

    path = _lying_length_pdf(os.path.join(tmp_dir, "lying.pdf"), _XMP, 4 << 20)
    with pikepdf.open(path) as pdf:
        meta = pdf.Root.Metadata
        assert int(meta.Length) == 1
        assert stored_size_bound(pdf, meta) >= 4 << 20
        # Without the document the old measure reads the whole raw stream and
        # finds only the small packet.
        assert decoded_within(meta, 1 << 20) is True
        reads = []
        real = pikepdf.Object.read_raw_bytes
        monkeypatch.setattr(pikepdf.Object, "read_raw_bytes",
                            lambda self, *a: reads.append(1) or real(self, *a))
        assert decoded_within(meta, 1 << 20, pdf) is False
        monkeypatch.setattr(pdf_save, "MAX_XMP_BYTES", 1 << 20)
        assert pdf_save.pdfa_claim(pdf) == pdf_save.UNREADABLE
        assert reads == []
        # The patch does see a raw read when one happens.
        decoded_within(meta, 1 << 20)
        assert reads == [1]


def test_a_recovered_stream_within_the_ceiling_still_reads(tmp_dir):
    import engine.pdf_save as pdf_save

    path = _lying_length_pdf(os.path.join(tmp_dir, "lying.pdf"), _XMP, 4096)
    with pikepdf.open(path) as pdf:
        assert pdf_save.pdfa_claim(pdf) == 2


def _lying_script_pdf(path: str, script: bytes, filler: int) -> str:
    """A document-level `/JS` stream whose stored data runs `filler` bytes
    past a small Flate script while its /Length says 1."""
    pdf = pikepdf.new()
    pdf.add_blank_page()
    js = pdf.make_stream(b"")
    js.write(zlib.compress(script) + b"\x00" * filler, filter=Name.FlateDecode)
    action = pdf.make_indirect(Dictionary(S=Name.JavaScript, JS=js))
    pdf.Root.Names = Dictionary(JavaScript=Dictionary(Names=Array([String("a"), action])))
    pdf.save(path, compress_streams=False, stream_decode_level=pikepdf.StreamDecodeLevel.none,
             object_stream_mode=pikepdf.ObjectStreamMode.disable)
    raw = open(path, "rb").read()
    declared = f"/Length {len(zlib.compress(script)) + filler}".encode()
    assert raw.count(declared) == 1
    with open(path, "wb") as handle:
        handle.write(raw.replace(declared, b"/Length 1".ljust(len(declared)), 1))
    return path


def test_a_script_stream_past_the_stored_ceiling_is_unreadable_before_the_raw_read(tmp_dir, monkeypatch):
    from engine.document_js import list_document_js

    path = _lying_script_pdf(os.path.join(tmp_dir, "lying-js.pdf"), b"app.alert(1)", 8 << 20)
    with pikepdf.open(path) as pdf:
        action = pdf.Root.Names.JavaScript.Names[1]
        reads = []
        real = pikepdf.Object.read_raw_bytes
        monkeypatch.setattr(pikepdf.Object, "read_raw_bytes",
                            lambda self, *a: reads.append(1) or real(self, *a))
        assert decode_js(action, pdf) == ""
        assert reads == []
        # Without the document the stored size is not known, and the whole
        # raw stream is read to find the small script.
        assert decode_js(action) == "app.alert(1)"
        assert reads == [1]
    monkeypatch.undo()
    listed = list_document_js(path)
    assert listed["scripts"] == [{"name": "a", "js": ""}]
    assert list_document_js(path, for_edit=True)["complete"] is False


def test_a_recovered_script_stream_within_the_ceiling_still_reads(tmp_dir):
    from engine.document_js import list_document_js

    path = _lying_script_pdf(os.path.join(tmp_dir, "lying-js.pdf"), b"app.alert(1)", 4096)
    assert list_document_js(path)["scripts"] == [{"name": "a", "js": "app.alert(1)"}]


# ── the stored size counts only live objects ────────────────────────────────


_CALC = 'AFSimple_Calculate("SUM", new Array("Item1"));'
_FORMAT = 'AFNumber_Format(0, 0, 0, 0, "", true);'


def _updated_script_pdf(path: str, scripts: dict, dead: int = 3 << 20, lie=None) -> str:
    """A form whose field `Total` carries one unfiltered /JS stream per
    trigger in `scripts`. In the file, each script stream is followed by a
    `dead` byte stream that an incremental update then replaces, so the
    space after each script belongs to no live object. With `lie`, every
    script stream declares that /Length instead of its own."""
    objs: dict = {}
    order: list = []

    def put(num, body):
        objs[num] = body
        order.append(num)

    put(1, b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R] /CO [5 0 R]"
           b" /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv << /Type /Font /Subtype /Type1"
           b" /BaseFont /Helvetica >> >> >> >> /Names << /JavaScript << /Names [(a) 6 0 R] >> >> >>")
    put(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
    put(3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R 5 0 R] >>")
    put(4, b"<< /FT /Tx /T (Item1) /Type /Annot /Subtype /Widget /Rect [50 700 250 720]"
           b" /P 3 0 R /DA (/Helv 0 Tf 0 g) >>")
    aa = b" ".join(b"/%s %d 0 R" % (t.encode(), 6 + i) for i, t in enumerate(scripts))
    put(5, b"<< /FT /Tx /T (Total) /Type /Annot /Subtype /Widget /Rect [50 560 250 580]"
           b" /P 3 0 R /DA (/Helv 0 Tf 0 g) /AA << " + aa + b" >> >>")
    first = 6 + len(scripts)
    for i in range(len(scripts)):
        put(6 + i, b"<< /S /JavaScript /JS %d 0 R >>" % (first + 2 * i))
    dead_objects = []
    for i, js in enumerate(scripts.values()):
        data = js.encode()
        length = len(data) if lie is None else lie
        put(first + 2 * i, b"<< /Length %d >>\nstream\n" % length + data + b"\nendstream")
        put(first + 2 * i + 1, b"<< /Length %d >>\nstream\n" % dead + b"\x00" * dead + b"\nendstream")
        dead_objects.append(first + 2 * i + 1)
    # Keep the dead objects reachable, so the update replaces live objects.
    objs[1] = objs[1][:-2] + b" /Junk [" + b" ".join(b"%d 0 R" % n for n in dead_objects) + b"] >>"
    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = {}
    for num in order:
        offsets[num] = len(out)
        out += b"%d 0 obj\n" % num + objs[num] + b"\nendobj\n"
    size = max(order) + 1
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % size
    for num in range(1, size):
        out += b"%010d 00000 n \n" % offsets[num]
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (size, xref)
    replaced = {}
    for num in dead_objects:
        replaced[num] = len(out)
        out += b"%d 0 obj\n<< /Length 1 >>\nstream\nx\nendstream\nendobj\n" % num
    xref2 = len(out)
    out += b"xref\n0 1\n0000000000 65535 f \n"
    for num in dead_objects:
        out += b"%d 1\n%010d 00000 n \n" % (num, replaced[num])
    out += (b"trailer\n<< /Size %d /Root 1 0 R /Prev %d >>\nstartxref\n%d\n%%%%EOF\n"
            % (size, xref, xref2))
    with open(path, "wb") as handle:
        handle.write(bytes(out))
    return path


def test_space_an_update_replaced_does_not_count_as_stored_data(tmp_dir):
    from engine.pdf_fonts import stored_size_bound

    path = _updated_script_pdf(os.path.join(tmp_dir, "updated.pdf"), {"C": _CALC})
    with pikepdf.open(path) as pdf:
        js = pdf.Root.AcroForm.Fields[1].AA.C.JS
        assert stored_size_bound(pdf, js) == len(_CALC)


def test_scripts_before_replaced_space_read_in_every_form_path(tmp_dir):
    from engine.document_js import list_document_js
    from engine.form_authoring import _existing_calculations
    from engine.forms import fill_form_fields, read_form_fields

    path = _updated_script_pdf(os.path.join(tmp_dir, "updated.pdf"), {"C": _CALC, "F": _FORMAT})
    total = next(f for f in read_form_fields(path)["fields"] if f["name"] == "Total")
    assert total["actions"] == {"C": _CALC, "F": _FORMAT}
    assert "scripts_not_run" not in total
    with pikepdf.open(path) as pdf:
        assert _existing_calculations(pdf) == (["Total"], {"Total": ["Item1"]})
    listed = list_document_js(path, for_edit=True)
    assert listed["scripts"][0]["js"] == _CALC
    assert listed["complete"] is True
    out = os.path.join(tmp_dir, "filled.pdf")
    result = fill_form_fields(path, out, {"Item1": "10"})
    assert "Total" in result["calculated"]
    filled = {f["name"]: f["value"] for f in read_form_fields(out)["fields"]}
    assert filled["Total"] == "10"


def test_a_false_length_with_endstream_after_the_data_still_reads(tmp_dir):
    from engine.form_authoring import _existing_calculations
    from engine.forms import read_form_fields

    path = _updated_script_pdf(os.path.join(tmp_dir, "lie.pdf"), {"C": _CALC}, lie=1)
    total = next(f for f in read_form_fields(path)["fields"] if f["name"] == "Total")
    assert total["actions"]["C"].strip() == _CALC
    assert "scripts_not_run" not in total
    with pikepdf.open(path) as pdf:
        assert _existing_calculations(pdf) == (["Total"], {"Total": ["Item1"]})


def test_a_stream_keyword_inside_a_dictionary_string_is_not_the_data_start():
    from engine.pdf_fonts import _stream_data_start

    header = b"7 0 obj\n<< /Note (a >>stream\n b) /Length 3 >>\nstream\nabc\nendstream"
    start = _stream_data_start(header, (7, 0))
    assert header[start:start + 3] == b"abc"
    assert _stream_data_start(header, (8, 0)) is None


# ── the accessibility check reads a script stream bounded ───────────────────


def test_the_accessibility_script_inventory_does_not_inflate_a_bomb(tmp_dir, monkeypatch):
    from engine.accessibility import _script_sites

    pdf = pikepdf.new()
    pdf.add_blank_page()
    js = pdf.make_stream(b"")
    js.write(_deflate(64 * 1024 * 1024), filter=Name.FlateDecode)
    pdf.Root.OpenAction = pdf.make_indirect(Dictionary(S=Name.JavaScript, JS=js))
    path = os.path.join(tmp_dir, "open-bomb.pdf")
    pdf.save(path)
    with pikepdf.open(path) as doc:
        reads = []
        real = pikepdf.Object.read_bytes
        monkeypatch.setattr(pikepdf.Object, "read_bytes",
                            lambda self, *a, **k: reads.append(1) or real(self, *a, **k))
        sites, unread = _script_sites(doc, [])
    assert reads == []
    assert all(site.get("body", "") == "" for site in sites)
    assert {"reason": "a script stream is too large or does not decode"} in unread


# ── the redaction scan bounds the stored size with the document ─────────────


def test_the_redaction_text_read_refuses_a_lying_stream_before_the_raw_read(tmp_dir, monkeypatch):
    from engine.redact_document import _stream_text

    path = _lying_script_pdf(os.path.join(tmp_dir, "lying-js.pdf"), b"app.alert(1)", 64 << 20)
    with pikepdf.open(path) as pdf:
        js = pdf.Root.Names.JavaScript.Names[1].JS
        reads = []
        real = pikepdf.Object.read_raw_bytes
        monkeypatch.setattr(pikepdf.Object, "read_raw_bytes",
                            lambda self, *a: reads.append(1) or real(self, *a))
        assert _stream_text(js, pdf) is None
        assert reads == []


def test_many_script_streams_in_a_large_file_walk_the_table_once(tmp_dir, monkeypatch):
    # A file past the quick-path ceiling: every script stream takes the full
    # bound. The live-object table is built once per document, not per stream.
    import engine.pdf_fonts as pdf_fonts
    from engine.forms import read_form_fields

    count = 200
    pdf = pikepdf.new()
    pdf.add_blank_page()
    fields = []
    for index in range(count):
        script = pdf.make_stream(b"event.value = %d;" % index)
        fields.append(pdf.make_indirect(Dictionary(
            Type=Name.Annot, Subtype=Name.Widget, FT=Name.Tx, T=String(f"f{index}"),
            Rect=Array([0, 0, 10, 10]), P=pdf.pages[0].obj,
            AA=Dictionary(K=Dictionary(S=Name.JavaScript, JS=script)),
        )))
    pdf.pages[0].obj.Annots = Array(fields)
    pdf.Root.AcroForm = Dictionary(Fields=Array(fields))
    pdf.Root.Pad = pdf.make_stream(b"\0" * (3 << 20))
    path = os.path.join(tmp_dir, "many-scripts.pdf")
    pdf.save(path, compress_streams=False, object_stream_mode=pikepdf.ObjectStreamMode.disable)

    walks = []
    real = pdf_fonts._live_objects

    def counted(document):
        if getattr(document, pdf_fonts._LIVE_OBJECTS_ATTR, None) is None:
            walks.append(1)
        return real(document)

    monkeypatch.setattr(pdf_fonts, "_live_objects", counted)
    result = read_form_fields(path)
    by_name = {field["name"]: field for field in result["fields"]}
    assert len(by_name) == count
    assert by_name["f7"]["actions"] == {"K": "event.value = 7;"}
    assert by_name["f199"]["actions"] == {"K": "event.value = 199;"}
    assert len(walks) == 1


def test_a_stream_dictionary_longer_than_the_first_header_read_is_found(tmp_dir):
    # The data start is looked for in a small first read, then in the whole
    # window: a long dictionary before `stream` must not fall back to the gap.
    from engine.pdf_fonts import stored_size_bound

    pdf = pikepdf.new()
    pdf.add_blank_page()
    script = pdf.make_stream(b"event.value = 1;")
    script["/Note"] = String("n" * 9000)
    pdf.Root.Script = script
    pdf.Root.Pad = pdf.make_stream(b"\0" * (3 << 20))
    path = os.path.join(tmp_dir, "long-dictionary.pdf")
    pdf.save(path, compress_streams=False, object_stream_mode=pikepdf.ObjectStreamMode.disable)
    with pikepdf.open(path) as opened:
        assert stored_size_bound(opened, opened.Root.Script) == len(b"event.value = 1;")
