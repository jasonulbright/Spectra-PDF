"""`<use>` fan-out: a short file must not expand without bound."""

import time

import pikepdf
import pytest

from engine.svg_pdf import MAX_USE_EXPANSION, SvgUnsupported, compile_svg


def _nested_uses(levels: int, width: int) -> bytes:
    parts = ['<defs><rect id="l0" width="1" height="1"/>']
    for level in range(1, levels + 1):
        uses = "".join(f'<use href="#l{level - 1}"/>' for _ in range(width))
        parts.append(f'<g id="l{level}">{uses}</g>')
    parts.append("</defs>")
    parts.append(f'<use href="#l{levels}"/>')
    body = "".join(parts).encode()
    return b'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">' + body + b"</svg>"


@pytest.mark.timeout(60)
def test_ten_levels_of_ten_uses_is_refused_quickly():
    pdf = pikepdf.new()
    started = time.monotonic()
    with pytest.raises(SvgUnsupported, match="expand to more than"):
        compile_svg(pdf, _nested_uses(10, 10))
    assert time.monotonic() - started < 30


def test_a_modest_reuse_still_compiles():
    pdf = pikepdf.new()
    form, _w, _h = compile_svg(pdf, _nested_uses(3, 10))
    assert form is not None
    assert 10 ** 3 < MAX_USE_EXPANSION
