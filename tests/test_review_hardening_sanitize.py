"""Hidden-information audit and removal on hostile structure.

Each document here is built in the test. The shapes are the ones a sanitize
pass must not pass over: a script far down an action chain, an action graph
that repeats itself, payloads hung off associated-file arrays, scripts inside
an XML form, XMP packets on objects other than the catalog and the pages, and
action types a block list never named.
"""

import os
import time
import zlib

import pikepdf
import pytest
from pikepdf import Array, Dictionary, Name, String

import engine.sanitize as sanitize
from engine.sanitize import audit_hidden_information, sanitize_pdf


def _counts(result) -> dict:
    return {row["id"]: row["count"] for row in result["categories"]}


def _row(result, category):
    return next(r for r in result["categories"] if r["id"] == category)


def _doc(path, mutate):
    pdf = pikepdf.new()
    pdf.add_blank_page()
    mutate(pdf)
    pdf.save(path)
    return path


def _goto(pdf, **extra):
    return pdf.make_indirect(
        Dictionary(S=Name.GoTo, D=Array([pdf.pages[0].obj, Name.Fit]), **extra)
    )


def _all_stream_bytes(path) -> bytes:
    with pikepdf.open(path) as pdf:
        out = []
        for obj in pdf.objects:
            if isinstance(obj, pikepdf.Stream):
                try:
                    out.append(bytes(obj.read_bytes()))
                except Exception:
                    out.append(bytes(obj.read_raw_bytes()))
        return b"".join(out)


def _open_action_kinds(path) -> list:
    """The /S of every action the open action reaches, in walk order."""
    with pikepdf.open(path) as pdf:
        kinds, seen, stack = [], set(), [pdf.Root.get("/OpenAction")]
        while stack:
            node = stack.pop()
            if not isinstance(node, Dictionary):
                continue
            if node.is_indirect:
                if node.objgen in seen:
                    continue
                seen.add(node.objgen)
            kinds.append(str(node.get("/S")))
            nxt = node.get("/Next")
            if isinstance(nxt, Dictionary):
                stack.append(nxt)
            elif isinstance(nxt, Array):
                stack.extend(reversed(list(nxt)))
        return kinds


# ── action chains ──────────────────────────────────────────────────────────


class TestActionChains:
    def test_a_script_seventeen_links_down_is_found_and_removed(self, tmp_dir):
        def mutate(pdf):
            cur = pdf.make_indirect(Dictionary(S=Name.JavaScript, JS=String("app.alert('deep')")))
            for _ in range(17):
                cur = _goto(pdf, Next=cur)
            pdf.Root.OpenAction = cur

        src = _doc(os.path.join(tmp_dir, "deep.pdf"), mutate)
        found = _row(audit_hidden_information(src), "javascript")
        assert found["count"] == 1
        assert found["detail"][0]["site"] == "open_action"
        out = os.path.join(tmp_dir, "out.pdf")
        result = sanitize_pdf(src, out, categories=["javascript"])
        removed = {c["id"]: c["removed"] for c in result["categories"]}
        assert removed["javascript"] == 1
        assert _open_action_kinds(out) == ["/GoTo"] * 17
        assert _counts(audit_hidden_information(out))["javascript"] == 0

    @pytest.mark.timeout(60)
    def test_a_self_referencing_fan_out_is_walked_once(self, tmp_dir):
        def mutate(pdf):
            action = _goto(pdf)
            action.Next = Array([action] * 4)
            pdf.Root.OpenAction = action

        src = _doc(os.path.join(tmp_dir, "fan.pdf"), mutate)
        started = time.monotonic()
        result = audit_hidden_information(src)
        assert time.monotonic() - started < 5
        assert result["unreadable"] == []
        out = os.path.join(tmp_dir, "out.pdf")
        started = time.monotonic()
        sanitize_pdf(src, out, categories=["javascript", "links_and_actions"])
        assert time.monotonic() - started < 5

    def test_removing_a_link_splices_what_it_would_run_next(self, tmp_dir):
        def mutate(pdf):
            named = pdf.make_indirect(Dictionary(S=Name.Named, N=Name.NextPage))
            script = pdf.make_indirect(
                Dictionary(S=Name.JavaScript, JS=String("app.alert(1)"), Next=named)
            )
            pdf.Root.OpenAction = _goto(pdf, Next=script)

        src = _doc(os.path.join(tmp_dir, "splice.pdf"), mutate)
        out = os.path.join(tmp_dir, "out.pdf")
        sanitize_pdf(src, out, categories=["javascript"])
        assert _open_action_kinds(out) == ["/GoTo", "/Named"]

    def test_a_shared_and_cyclic_script_is_removed_without_looping(self, tmp_dir):
        def mutate(pdf):
            head = _goto(pdf)
            script = pdf.make_indirect(
                Dictionary(S=Name.JavaScript, JS=String("app.alert(1)"), Next=head)
            )
            named = pdf.make_indirect(Dictionary(S=Name.Named, N=Name.FirstPage, Next=script))
            head.Next = Array([script, named, script])
            pdf.Root.OpenAction = head
            pdf.pages[0].obj.AA = Dictionary(O=script)

        src = _doc(os.path.join(tmp_dir, "cycle.pdf"), mutate)
        assert _counts(audit_hidden_information(src))["javascript"] == 2
        out = os.path.join(tmp_dir, "out.pdf")
        sanitize_pdf(src, out, categories=["javascript"])
        assert "/JavaScript" not in _open_action_kinds(out)
        assert set(_open_action_kinds(out)) == {"/GoTo", "/Named"}
        assert b"app.alert" not in _all_stream_bytes(out)
        with pikepdf.open(out) as pdf:
            # The page trigger ran the script and then the chain it led to;
            # the chain still runs.
            assert str(pdf.pages[0].obj.AA.O.S) == "/GoTo"
        assert _counts(audit_hidden_information(out))["javascript"] == 0

    @pytest.mark.timeout(60)
    def test_a_next_array_that_repeats_one_action_is_charged_per_entry(self, tmp_dir):
        # One action named 200,000 times: one node, but every entry is a step.
        def mutate(pdf):
            action = _goto(pdf)
            action.Next = Array([action] * 200_000)
            pdf.Root.OpenAction = action

        src = _doc(os.path.join(tmp_dir, "repeat.pdf"), mutate)
        started = time.monotonic()
        result = audit_hidden_information(src)
        assert time.monotonic() - started < 10
        assert _row(result, "links_and_actions").get("unreadable") is True
        out = os.path.join(tmp_dir, "out.pdf")
        with pytest.raises(ValueError, match="could not read"):
            sanitize_pdf(src, out, categories=["links_and_actions"])
        assert not os.path.exists(out)

    def test_repeated_entries_under_the_limit_still_walk_and_strip(self, tmp_dir, monkeypatch):
        monkeypatch.setattr(sanitize, "MAX_CHAIN_EDGES", 100)

        def mutate(pdf):
            script = pdf.make_indirect(Dictionary(S=Name.JavaScript, JS=String("app.alert(1)")))
            action = _goto(pdf, Next=Array([script] * 50))
            pdf.Root.OpenAction = action

        src = _doc(os.path.join(tmp_dir, "under.pdf"), mutate)
        assert _counts(audit_hidden_information(src))["javascript"] == 1
        out = os.path.join(tmp_dir, "out.pdf")
        sanitize_pdf(src, out, categories=["javascript"])
        assert _open_action_kinds(out) == ["/GoTo"]

    def test_a_removed_head_with_several_branches_leaves_one_action(self, tmp_dir):
        # The open action is a script whose /Next names two kept actions. The
        # slot takes one action dictionary, never an array.
        def mutate(pdf):
            first = pdf.make_indirect(Dictionary(S=Name.Named, N=Name.FirstPage))
            second = _goto(pdf)
            pdf.Root.OpenAction = pdf.make_indirect(
                Dictionary(S=Name.JavaScript, JS=String("app.alert(1)"), Next=Array([first, second]))
            )
            pdf.pages[0].obj.A = pdf.make_indirect(
                Dictionary(S=Name.JavaScript, JS=String("app.alert(2)"), Next=Array([first, second]))
            )
            pdf.pages[0].obj.AA = Dictionary(O=first)

        src = _doc(os.path.join(tmp_dir, "branches.pdf"), mutate)
        out = os.path.join(tmp_dir, "out.pdf")
        sanitize_pdf(src, out, categories=["javascript"])
        with pikepdf.open(out) as pdf:
            assert isinstance(pdf.Root.OpenAction, Dictionary)
            assert isinstance(pdf.pages[0].obj.A, Dictionary)
            # The shared first action is not changed for its other owner.
            assert "/Next" not in pdf.pages[0].obj.AA.O
        assert _open_action_kinds(out) == ["/Named", "/GoTo"]
        assert _counts(audit_hidden_information(out))["javascript"] == 0

    def test_a_chain_past_the_walk_limit_is_unreadable_and_refused(self, tmp_dir, monkeypatch):
        monkeypatch.setattr(sanitize, "MAX_CHAIN_ACTIONS", 50)

        def mutate(pdf):
            cur = pdf.make_indirect(Dictionary(S=Name.JavaScript, JS=String("app.alert(1)")))
            for _ in range(60):
                cur = _goto(pdf, Next=cur)
            pdf.Root.OpenAction = cur

        src = _doc(os.path.join(tmp_dir, "long.pdf"), mutate)
        result = audit_hidden_information(src)
        assert _row(result, "javascript").get("unreadable") is True
        assert _row(result, "links_and_actions").get("unreadable") is True
        assert {e["category"] for e in result["unreadable"]} >= {"javascript", "links_and_actions"}
        out = os.path.join(tmp_dir, "out.pdf")
        with pytest.raises(ValueError, match="could not read javascript"):
            sanitize_pdf(src, out, categories=["javascript"])
        assert not os.path.exists(out)


# ── action types ───────────────────────────────────────────────────────────


@pytest.mark.parametrize(
    "action",
    [
        {"S": "/RichMediaExecute", "TA": None},
        {"S": "/GoToE", "NewWindow": True},
        {"S": "/Rendition", "OP": 0},
        {"S": "/GoTo3DView", "V": 0},
        {"S": "/SomeVendorAction"},
        {"S": "/Thread", "F": "other.pdf", "D": 0},
    ],
    ids=lambda a: a["S"].lstrip("/") + ("-remote" if "F" in a else ""),
)
def test_an_action_outside_the_harmless_set_is_found_and_removed(tmp_dir, action):
    def mutate(pdf):
        entries = {}
        for key, value in action.items():
            if key == "S":
                entries[key] = Name(value)
            elif isinstance(value, str):
                entries[key] = String(value)
            elif value is not None:
                entries[key] = value
        pdf.pages[0].obj.AA = Dictionary(O=Dictionary(**entries))

    src = _doc(os.path.join(tmp_dir, "kind.pdf"), mutate)
    found = _row(audit_hidden_information(src), "links_and_actions")
    assert found["count"] == 1
    assert found["detail"][0]["kind"] == action["S"].lstrip("/")
    out = os.path.join(tmp_dir, "out.pdf")
    sanitize_pdf(src, out, categories=["links_and_actions"])
    assert _counts(audit_hidden_information(out))["links_and_actions"] == 0


@pytest.mark.parametrize("kind", ["/GoTo", "/Named", "/SetOCGState", "/Hide", "/ResetForm", "/Trans", "/Thread"])
def test_navigation_inside_the_document_is_not_counted(tmp_dir, kind):
    def mutate(pdf):
        extra = {"D": Array([pdf.pages[0].obj, Name.Fit])} if kind == "/GoTo" else {}
        pdf.pages[0].obj.AA = Dictionary(O=Dictionary(S=Name(kind), **extra))

    src = _doc(os.path.join(tmp_dir, "nav.pdf"), mutate)
    assert _counts(audit_hidden_information(src))["links_and_actions"] == 0


# ── associated files ───────────────────────────────────────────────────────


def _associated_files(pdf):
    spec = pikepdf.AttachedFileSpec(pdf, b"<invoice>SECRET-PAYLOAD</invoice>", filename="factur-x.xml")
    pdf.attachments["factur-x.xml"] = spec
    catalog_spec = pdf.Root.Names.EmbeddedFiles.Names[1]
    catalog_spec.AFRelationship = Name.Alternative
    pdf.Root.AF = Array([catalog_spec])
    # A specification with no /Type, reached only through a page's /AF.
    payload = pdf.make_stream(b"PAGE-AF-SECRET")
    payload.Type = Name.EmbeddedFile
    page_spec = pdf.make_indirect(
        Dictionary(F=String("p.txt"), UF=String("p.txt"), EF=Dictionary(F=payload))
    )
    pdf.pages[0].obj.AF = Array([page_spec])
    # One held directly inside a launch action on an image XObject's /AF and
    # an annotation, which no named route reaches.
    hidden = pdf.make_stream(b"ACTION-SECRET")
    hidden.Type = Name.EmbeddedFile
    link = pdf.make_indirect(
        Dictionary(
            Type=Name.Annot, Subtype=Name.Square, Rect=Array([0, 0, 10, 10]),
            A=Dictionary(S=Name.Launch, F=Dictionary(F=String("run.exe"), EF=Dictionary(F=hidden))),
        )
    )
    pdf.pages[0].obj.Annots = Array([link])


def test_associated_files_are_counted_and_their_payloads_leave(tmp_dir):
    src = _doc(os.path.join(tmp_dir, "af.pdf"), _associated_files)
    found = _row(audit_hidden_information(src), "embedded_files")
    assert found["count"] == 3
    names = {d["name"] for d in found["detail"]}
    assert names == {"factur-x.xml", "p.txt", "run.exe"}
    out = os.path.join(tmp_dir, "out.pdf")
    sanitize_pdf(src, out, categories=["embedded_files"])
    body = _all_stream_bytes(out)
    for secret in (b"SECRET-PAYLOAD", b"PAGE-AF-SECRET", b"ACTION-SECRET"):
        assert secret not in body
    with pikepdf.open(out) as pdf:
        assert "/AF" not in pdf.Root
        assert "/AF" not in pdf.pages[0].obj
    assert _counts(audit_hidden_information(out))["embedded_files"] == 0


def test_an_embedded_file_bomb_is_sized_without_inflating_it(tmp_dir):
    def mutate(pdf):
        pdf.attachments["bomb.bin"] = pikepdf.AttachedFileSpec(pdf, b"x", filename="bomb.bin")
        stream = pdf.attachments["bomb.bin"].get_file().obj
        co = zlib.compressobj(9)
        data = b"".join(co.compress(b"\0" * (1 << 20)) for _ in range(96)) + co.flush()
        stream.write(data, filter=Name.FlateDecode)
        stream.Params = Dictionary(Size=123)

    src = _doc(os.path.join(tmp_dir, "bomb.pdf"), mutate)
    found = _row(audit_hidden_information(src), "embedded_files")
    assert found["detail"][0]["bytes"] == 123


# ── the written file is audited before it lands ────────────────────────────


def test_a_selected_category_left_in_the_output_refuses_the_save(tmp_dir, monkeypatch):
    def mutate(pdf):
        thumb = pdf.make_stream(b"\0" * 16, Type=Name.XObject, Subtype=Name.Image,
                                Width=4, Height=4, ColorSpace=Name.DeviceGray,
                                BitsPerComponent=8)
        pdf.pages[0].obj.Thumb = thumb

    src = _doc(os.path.join(tmp_dir, "thumb.pdf"), mutate)
    monkeypatch.setitem(sanitize.REMOVERS, "thumbnails", lambda pdf, audit, options: 1)
    out = os.path.join(tmp_dir, "out.pdf")
    with pytest.raises(ValueError, match="did not remove all thumbnails"):
        sanitize_pdf(src, out, categories=["thumbnails"])
    assert not os.path.exists(out)
    before = open(src, "rb").read()
    with pytest.raises(ValueError, match="did not remove all thumbnails"):
        sanitize_pdf(src, src, categories=["thumbnails"])
    assert open(src, "rb").read() == before
    assert sorted(os.listdir(tmp_dir)) == ["thumb.pdf"]


# ── XML form scripts ───────────────────────────────────────────────────────

_XDP = (
    b'<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">'
    b'<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform>'
    b'<event activity="initialize"><script contentType="application/x-javascript">'
    b"app.alert(1)</script></event>"
    b'<field name="total"><calculate><script>a + b</script></calculate></field>'
    b"</subform></template>"
    b'<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/">'
    b"<xfa:data><script>user data named script</script></xfa:data></xfa:datasets>"
    b"</xdp:xdp>"
)


def _xfa_form(pdf, packet=_XDP):
    widget = pdf.make_indirect(
        Dictionary(Type=Name.Annot, Subtype=Name.Widget, FT=Name.Tx, T=String("total"),
                   Rect=Array([0, 0, 100, 20]), P=pdf.pages[0].obj)
    )
    pdf.pages[0].obj.Annots = Array([widget])
    pdf.Root.AcroForm = Dictionary(Fields=Array([widget]), XFA=pdf.make_stream(packet))
    pdf.Root.NeedsRendering = True


def test_xfa_scripts_count_as_javascript_and_leave_with_it(tmp_dir):
    src = _doc(os.path.join(tmp_dir, "xfa.pdf"), _xfa_form)
    found = _row(audit_hidden_information(src), "javascript")
    assert found["count"] == 2
    assert {d["site"] for d in found["detail"]} == {"xfa"}
    out = os.path.join(tmp_dir, "out.pdf")
    result = sanitize_pdf(src, out, categories=["javascript"])
    assert {c["id"]: c["removed"] for c in result["categories"]}["javascript"] == 2
    with pikepdf.open(out) as pdf:
        assert "/XFA" not in pdf.Root.AcroForm
        assert "/NeedsRendering" not in pdf.Root
        assert len(pdf.Root.AcroForm.Fields) == 1
    after = audit_hidden_information(out)
    assert _counts(after)["javascript"] == 0
    assert _counts(after)["form_fields"] == 1


def test_an_xfa_form_without_scripts_is_kept(tmp_dir):
    packet = (
        b'<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">'
        b'<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform>'
        b'<field name="total"/></subform></template></xdp:xdp>'
    )
    src = _doc(os.path.join(tmp_dir, "xfa.pdf"), lambda pdf: _xfa_form(pdf, packet))
    assert _counts(audit_hidden_information(src))["javascript"] == 0
    out = os.path.join(tmp_dir, "out.pdf")
    sanitize_pdf(src, out, categories=["javascript"])
    with pikepdf.open(out) as pdf:
        assert "/XFA" in pdf.Root.AcroForm


def test_an_xfa_form_that_cannot_be_read_is_not_reported_clean(tmp_dir):
    src = _doc(os.path.join(tmp_dir, "xfa.pdf"), lambda pdf: _xfa_form(pdf, b"<not xml"))
    found = _row(audit_hidden_information(src), "javascript")
    assert found["count"] == 1
    out = os.path.join(tmp_dir, "out.pdf")
    sanitize_pdf(src, out, categories=["javascript"])
    with pikepdf.open(out) as pdf:
        assert "/XFA" not in pdf.Root.AcroForm


def test_form_field_removal_still_refuses_an_xml_form(tmp_dir):
    src = _doc(os.path.join(tmp_dir, "xfa.pdf"), _xfa_form)
    with pytest.raises(ValueError, match="XML form"):
        sanitize_pdf(src, os.path.join(tmp_dir, "out.pdf"), categories=["form_fields"])


# ── XMP on objects other than the catalog and the pages ────────────────────


def _object_xmp(pdf):
    def packet(text):
        stream = pdf.make_stream(
            b'<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF '
            b'xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description '
            b'xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>' + text
            + b"</dc:creator></rdf:Description></rdf:RDF></x:xmpmeta>"
        )
        stream.Type = Name.Metadata
        stream.Subtype = Name.XML
        return stream

    image = pdf.make_stream(
        b"\xff" * 3, Type=Name.XObject, Subtype=Name.Image, Width=1, Height=1,
        ColorSpace=Name.DeviceRGB, BitsPerComponent=8,
        Metadata=packet(b"C:\\Users\\jane\\secret-merger.psd"),
    )
    form = pdf.make_stream(
        b"0 0 1 1 re f", Type=Name.XObject, Subtype=Name.Form, BBox=Array([0, 0, 1, 1]),
        PieceInfo=Dictionary(Vendor=Dictionary(Private=String("form-private-note"))),
    )
    font = pdf.make_indirect(
        Dictionary(Type=Name.Font, Subtype=Name.Type1, BaseFont=Name.Helvetica,
                   Metadata=packet(b"font-author-secret"))
    )
    page = pdf.pages[0].obj
    page.Resources = Dictionary(XObject=Dictionary(Im0=image, Fm0=form), Font=Dictionary(F1=font))
    page.Contents = pdf.make_stream(b"q 100 0 0 100 0 0 cm /Im0 Do /Fm0 Do Q")


def test_object_level_xmp_and_private_data_are_counted_and_removed(tmp_dir):
    src = _doc(os.path.join(tmp_dir, "meta.pdf"), _object_xmp)
    found = _row(audit_hidden_information(src), "metadata")
    assert found["count"] == 3
    out = os.path.join(tmp_dir, "out.pdf")
    result = sanitize_pdf(src, out, categories=["metadata"])
    assert {c["id"]: c["removed"] for c in result["categories"]}["metadata"] == 3
    body = _all_stream_bytes(out)
    assert b"secret-merger" not in body
    assert b"font-author-secret" not in body
    with pikepdf.open(out) as pdf:
        assert all("/PieceInfo" not in o for o in pdf.objects if isinstance(o, (Dictionary, pikepdf.Stream)))
    assert _counts(audit_hidden_information(out))["metadata"] == 0
