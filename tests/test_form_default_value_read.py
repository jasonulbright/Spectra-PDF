"""`read_form_fields` reports a text `/DV`, so the Prepare Form editor can
seed it and an apply of the value half does not clear it."""

import os

import pikepdf
from pikepdf import Array, Dictionary, Name, String


def _form(path: str, **fields) -> str:
    pdf = pikepdf.new()
    pdf.add_blank_page()
    widgets = []
    for i, (name, extra) in enumerate(fields.items()):
        widget = pdf.make_indirect(
            Dictionary(
                Type=Name.Annot, Subtype=Name.Widget, T=String(name),
                Rect=Array([0, 700 - 30 * i, 100, 720 - 30 * i]), P=pdf.pages[0].obj, **extra,
            )
        )
        widgets.append(widget)
    pdf.pages[0].obj.Annots = Array(widgets)
    pdf.Root.AcroForm = Dictionary(Fields=Array(widgets))
    pdf.save(path)
    return path


def test_a_text_default_value_is_reported(tmp_dir):
    from engine.forms import read_form_fields

    path = _form(
        os.path.join(tmp_dir, "dv.pdf"),
        Name_=dict(FT=Name.Tx, DV=String("Smith")),
        Plain=dict(FT=Name.Tx),
        Pick=dict(FT=Name.Ch, Ff=1 << 17, Opt=Array([String("A"), String("B")]), DV=String("B")),
        Box=dict(FT=Name.Btn, DV=Name.Off),
    )
    by_name = {f["name"]: f for f in read_form_fields(path)["fields"]}
    assert by_name["Name_"]["default_value"] == "Smith"
    assert by_name["Pick"]["default_value"] == "B"
    assert "default_value" not in by_name["Plain"]
    # A name has no text form in the editor, so it is not reported.
    assert "default_value" not in by_name["Box"]


def test_an_inherited_default_value_is_reported(tmp_dir):
    from engine.forms import read_form_fields

    pdf = pikepdf.new()
    pdf.add_blank_page()
    parent = pdf.make_indirect(Dictionary(FT=Name.Tx, T=String("Addr"), DV=String("n/a")))
    kid = pdf.make_indirect(
        Dictionary(Type=Name.Annot, Subtype=Name.Widget, T=String("Line"), Parent=parent,
                   Rect=Array([0, 0, 100, 20]), P=pdf.pages[0].obj)
    )
    parent.Kids = Array([kid])
    pdf.pages[0].obj.Annots = Array([kid])
    pdf.Root.AcroForm = Dictionary(Fields=Array([parent]))
    path = os.path.join(tmp_dir, "inherit.pdf")
    pdf.save(path)
    fields = read_form_fields(path)["fields"]
    assert [f.get("default_value") for f in fields] == ["n/a"]
