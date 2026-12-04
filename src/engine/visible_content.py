"""Lightweight PDF content checks shared by scan analysis and OCR."""

from __future__ import annotations

import pikepdf

from .pdf_tree import key_text, token_text
from .redact import IDENTITY, _lookup_xobject


def has_other_visible_content(
    pdf,
    instructions,
    resources,
    fallback,
    depth: int = 0,
    parent=None,
    inline_images: bool = True,
) -> bool:
    """True when the page draws anything besides its single image.

    Invisible text (render mode 3) and annotations do not count. Other visible
    text, vector art, shadings, extra images, and non-image form content do.
    """
    from .text_metrics import _child_state

    state = _child_state(IDENTITY, parent)
    for instruction in list(instructions):
        op = token_text(instruction.operator)
        operands = list(instruction.operands)
        if state.feed(op, operands):
            continue
        if op in ("Tj", "TJ", "'", '"'):
            if state.render_mode != 3:
                return True
            continue
        if op in ("S", "s", "f", "F", "f*", "B", "B*", "b", "b*", "sh"):
            return True
        if op == "INLINE IMAGE":
            if inline_images:
                return True
            continue
        if op == "Do":
            name = key_text(operands[0]) if operands else None
            xobj = _lookup_xobject(name, resources, fallback)
            if xobj is None:
                continue
            subtype = token_text(xobj.get("/Subtype", ""))
            if subtype == "/Image":
                continue
            if subtype == "/Form":
                if depth >= 4:
                    return True
                form_resources = xobj.get("/Resources")
                if has_other_visible_content(
                    pdf,
                    pikepdf.parse_content_stream(xobj),
                    form_resources if form_resources is not None else resources,
                    resources,
                    depth + 1,
                    parent=state,
                    inline_images=inline_images,
                ):
                    return True
                continue
            return True
    return False
