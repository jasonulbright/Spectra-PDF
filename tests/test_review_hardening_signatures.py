"""An approval signature (no certification) followed by a later revision.

With no certification in force, page structure and geometry may change after
an approval signature (the incremental transplant relies on that), but what a
signed page shows may not. A revision that replaces page content is OTHER to
the difference analysis, exactly as a rotation is, so the signed pages are
compared: the replaced content reads as a violation in the signature row and
in the summary, and the rotation and a form fill do not.
"""

import os

import pytest
from pyhanko.pdf_utils import generic

from engine.signatures import sign_pdf, verify_signatures
from test_certification import _appended, _base_pdf, _first_page
from test_pades import _build_pki


_PKI: dict | None = None


@pytest.fixture
def pki(tmp_path_factory):
    global _PKI
    if _PKI is None:
        _PKI = _build_pki(str(tmp_path_factory.mktemp("approval-pki")))
    return _PKI


def _approved(tmp_dir, pki):
    src = _base_pdf(os.path.join(tmp_dir, "base.pdf"))
    out = os.path.join(tmp_dir, "approved.pdf")
    sign_pdf(src, out, pfx_path=pki["pfx"], password="pw")
    return out


def _swap_content(writer):
    page = _first_page(writer)
    stream = generic.StreamObject(stream_data=b"BT /F1 12 Tf 72 700 Td (Pay 9999.) Tj ET")
    page[generic.pdf_name("/Contents")] = writer.add_object(stream)
    writer.update_container(page)


def _fill(writer):
    acro = writer.root[generic.pdf_name("/AcroForm")]
    for raw in acro.raw_get(generic.pdf_name("/Fields")).get_object():
        field = raw.get_object()
        if field.get(generic.pdf_name("/FT")) == generic.pdf_name("/Tx"):
            field[generic.pdf_name("/V")] = generic.pdf_string("filled")
            writer.update_container(field)


def test_replaced_page_content_after_an_approval_signature_is_a_violation(tmp_dir, pki):
    signed = _approved(tmp_dir, pki)
    assert verify_signatures(signed)["summary"]["all_valid"] is True
    tampered = _appended(signed, os.path.join(tmp_dir, "tampered.pdf"), _swap_content)
    verdict = verify_signatures(tampered)
    sig = verdict["signatures"][0]
    assert sig["intact"] is True
    assert sig["modification_level"] == "OTHER"
    assert sig["policy_judged"] is True
    assert sig["policy_ok"] is False
    assert verdict["summary"]["any_policy_violation"] is True
    assert verdict["summary"]["all_valid"] is False


def test_a_form_fill_after_an_approval_signature_is_not_a_violation(tmp_dir, pki):
    signed = _approved(tmp_dir, pki)
    filled = _appended(signed, os.path.join(tmp_dir, "filled.pdf"), _fill)
    verdict = verify_signatures(filled)
    sig = verdict["signatures"][0]
    assert sig["modification_level"] in ("FORM_FILLING", "LTA_UPDATES")
    assert sig["policy_judged"] is True
    assert sig["policy_ok"] is True
    assert verdict["summary"]["any_policy_violation"] is False
    assert verdict["summary"]["all_valid"] is True


def _rotate(writer):
    page = _first_page(writer)
    page[generic.pdf_name("/Rotate")] = generic.NumberObject(90)
    writer.update_container(page)


def test_a_rotation_after_an_approval_signature_stays_within_policy(tmp_dir, pki):
    signed = _approved(tmp_dir, pki)
    rotated = _appended(signed, os.path.join(tmp_dir, "rotated.pdf"), _rotate)
    verdict = verify_signatures(rotated)
    sig = verdict["signatures"][0]
    assert sig["modification_level"] == "OTHER"
    assert sig["policy_judged"] is True
    assert sig["policy_ok"] is True
    assert verdict["summary"]["any_policy_violation"] is False
    assert verdict["summary"]["all_valid"] is True
