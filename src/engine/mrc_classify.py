"""Lightweight scan-page classification shared by MRC and read-only reports.

Keep this module free of raster codecs and numerical libraries. The Properties
summary needs the same scan verdict as MRC, but loading the full compressor to
answer that read can make a simple document inspection wait on its runtime.
"""

from __future__ import annotations

from dataclasses import dataclass

import pikepdf

from .page_images import _walk_placements
from .pdf_tree import token_text
from .redact import IDENTITY, _lookup_xobject, _resolve_resources
from .visible_content import has_other_visible_content

MIN_COVERAGE = 0.90
PLACEMENT_TOLERANCE = 1e-3
DECISION_MRC = "mrc"

# The largest page image a scan pass decodes, in pixels: Pillow's own
# decompression-bomb warning threshold. It admits an A3 page scanned at 600 dpi
# (7016 x 9921) and refuses a declared size that would be decoded into one
# allocation of gigabytes before anything could look at it.
MAX_SCAN_PIXELS = 89_478_485

# Samples per pixel by colour space, for the decoded-size estimate. A space not
# listed counts as four, the most a page image this pass reads can carry.
_COMPONENTS = {
    "/DeviceGray": 1, "/CalGray": 1, "/DeviceRGB": 3, "/CalRGB": 3, "/Lab": 3, "/DeviceCMYK": 4,
}
# Names that are color space families themselves, not resource names.
_FAMILY_NAMES = frozenset(_COMPONENTS) | {
    "/Pattern", "/Indexed", "/Separation", "/DeviceN", "/NChannel", "/ICCBased",
}
# How many resource names one color space may pass through before it counts
# as unresolved. A loop of names never resolves.
MAX_COLORSPACE_HOPS = 8
_UNRESOLVED = object()


@dataclass
class _Candidate:
    """A page that classified as a scan, with what the pass needs to act."""

    page_number: int
    index: int
    rect: tuple[float, float, float, float]
    width: int
    height: int
    source_dpi: int


def page_box(page) -> tuple[float, float, float, float]:
    box = page.obj.get("/CropBox", page.obj.get("/MediaBox"))
    try:
        x0, y0, x1, y1 = (float(v) for v in box)
    except (TypeError, ValueError):
        x0, y0, x1, y1 = 0.0, 0.0, 612.0, 792.0
    return min(x0, x1), min(y0, y1), max(x0, x1), max(y0, y1)


def resolve_colorspace(cs, resources):
    """The color space `cs` stands for, following a name that is not a
    family through the drawing resources' /ColorSpace table, the way a viewer
    does. `_UNRESOLVED` when a name leads nowhere or loops."""
    for _ in range(MAX_COLORSPACE_HOPS + 1):
        if not isinstance(cs, pikepdf.Name) or token_text(cs) in _FAMILY_NAMES:
            return cs
        try:
            table = resources.get("/ColorSpace") if resources is not None else None
            target = table.get(cs) if isinstance(table, pikepdf.Dictionary) else None
        except Exception:
            target = None
        if target is None:
            return _UNRESOLVED
        cs = target
    return _UNRESOLVED


def _image_refusal(xobj, *, allow_bilevel: bool = False, resources=None) -> str | None:
    """Why this image XObject cannot be separated, or None."""
    if xobj.get("/SMask") is not None:
        return "the page image carries a soft mask"
    if xobj.get("/Mask") is not None:
        return "the page image is already masked"
    try:
        bpc = int(xobj.get("/BitsPerComponent", 8))
    except (TypeError, ValueError):
        bpc = 8
    image_mask = bool(xobj.get("/ImageMask", False))
    if image_mask or bpc < 8:
        if not (allow_bilevel and not image_mask and bpc == 1):
            return "the page image is already 1-bit"
    cs = resolve_colorspace(xobj.get("/ColorSpace"), resources)
    if cs is _UNRESOLVED:
        return "the page image names a color space that is not defined"
    if cs is not None and isinstance(cs, pikepdf.Array) and len(cs) and token_text(cs[0]) == "/Indexed":
        return "the page image uses an indexed color space"
    if isinstance(cs, pikepdf.Array) and len(cs) and token_text(cs[0]) in ("/DeviceN", "/NChannel"):
        return "the page image uses a DeviceN color space"
    components = image_components(cs)
    if components is not None and components > 4:
        return "the page image has more than four color components"
    return None


def image_components(cs, resources=None) -> int | None:
    """Samples per pixel of an image color space, or None when it cannot be
    told. DeviceN, NChannel and ICCBased count exactly, so an image with more
    than four colorants is never measured as four. A resource name is
    followed to the space it stands for first; one that resolves to nothing
    cannot be told. A family this does not know is counted as four, the most
    a decodable image space has."""
    cs = resolve_colorspace(cs, resources)
    if cs is _UNRESOLVED:
        return None
    if cs is None:
        return 1
    if isinstance(cs, pikepdf.Array):
        if not len(cs):
            return None
        family = token_text(cs[0])
        if family == "/ICCBased":
            try:
                components = int(cs[1].get("/N"))
            except (TypeError, ValueError, AttributeError, IndexError):
                return None
            return components if components > 0 else None
        if family in ("/DeviceN", "/NChannel"):
            try:
                names = cs[1]
                count = len(names) if isinstance(names, pikepdf.Array) else 0
            except (IndexError, TypeError):
                return None
            return count if count > 0 else None
        if family == "/Separation":
            return 1
        if family == "/Indexed":
            return 1
        return _COMPONENTS.get(family, 4)
    return _COMPONENTS.get(token_text(cs), 4)


def image_too_large(xobj, resources=None) -> bool:
    """Whether decoding this image XObject would exceed the scan budget.

    Judged from the dictionary alone, before any sample is decoded, because
    the decode itself is the allocation being bounded. A size that cannot be
    read is too large: nothing downstream can decode it either."""
    try:
        width = int(xobj.get("/Width"))
        height = int(xobj.get("/Height"))
        bpc = int(xobj.get("/BitsPerComponent", 8))
    except (TypeError, ValueError):
        return True
    if width <= 0 or height <= 0:
        return True
    components = image_components(xobj.get("/ColorSpace"), resources)
    if components is None:
        # A DeviceN or ICC space whose count cannot be read, or a name that
        # resolves to nothing, cannot be decoded either.
        return True
    pixels = width * height
    sample_bytes = pixels * components * max(1, (bpc + 7) // 8)
    return pixels > MAX_SCAN_PIXELS or sample_bytes > MAX_SCAN_PIXELS * 3


def _placement_is_upright(matrix) -> bool:
    a, b, c, d, _e, _f = (float(v) for v in matrix)
    scale = max(abs(a), abs(d), 1e-9)
    return (
        abs(b) <= PLACEMENT_TOLERANCE * scale
        and abs(c) <= PLACEMENT_TOLERANCE * scale
        and a > 0
        and d > 0
    )


def classify_page(
    pdf, page, page_number: int, *, allow_bilevel: bool = False
) -> tuple[_Candidate | None, str]:
    """Return the MRC candidate and decision, without importing MRC codecs."""
    resources = _resolve_resources(page)
    try:
        instructions = list(pikepdf.parse_content_stream(page))
    except Exception:
        return None, "the page content stream could not be read"
    placements = _walk_placements(pdf, instructions, resources, IDENTITY, 0, None, [], False)
    images = [p for p in placements if p.get("kind") == "xobject" and not p.get("clipped")]
    if len(images) != 1:
        return None, "this page is not a scanned image"
    placement = images[0]
    if placement.get("nested"):
        return None, "the page image is drawn inside a form"
    if not _placement_is_upright(placement["matrix"]):
        return None, "the page image placement is rotated or skewed"

    px0, py0, px1, py1 = page_box(page)
    page_area = max((px1 - px0) * (py1 - py0), 1e-6)
    rx0, ry0, rx1, ry1 = placement["rect"]
    if ((rx1 - rx0) * (ry1 - ry0)) / page_area < MIN_COVERAGE:
        return None, "this page is not a scanned image"

    xobj = _lookup_xobject(placement["name"], resources, None)
    if xobj is None:
        return None, "this page is not a scanned image"
    refusal = _image_refusal(xobj, allow_bilevel=allow_bilevel, resources=resources)
    if refusal is not None:
        return None, refusal
    if image_too_large(xobj, resources):
        return None, "the page image is too large to process"
    if has_other_visible_content(pdf, instructions, resources, None):
        return None, "this page draws more than a scanned image"

    width = int(placement["native_width"] or 0)
    height = int(placement["native_height"] or 0)
    if width < 2 or height < 2:
        return None, "this page is not a scanned image"
    dpi = int(round(width * 72.0 / max(rx1 - rx0, 1e-6)))
    return (
        _Candidate(
            page_number=page_number,
            index=int(placement["index"]),
            rect=(rx0, ry0, rx1, ry1),
            width=width,
            height=height,
            source_dpi=max(1, dpi),
        ),
        DECISION_MRC,
    )
