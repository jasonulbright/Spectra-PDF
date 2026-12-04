"""Headless OCR recognition through the native engine.

This is the app's only recognizer, shared by GUI, CLI, batch, and scheduled
runs. Keeping recognition in the engine supports headless operation and avoids
multiple recognizers disagreeing about the same page.

The pipeline is two external tools, both already required by the product
(tesseract ships with it; Ghostscript is bundled with it or installed as a
package dependency, and validated before each raster):

    page -> Ghostscript raster (PNG, 150-300 dpi) -> tesseract TSV -> word boxes

Coordinates: tesseract reports boxes in IMAGE PIXELS. This returns them
normalized to fractions of the rendered page (x, y, w, h in 0..1, y measured
from the top). Consumers retain responsibility for display-to-PDF conversion.
Doing the PDF-space conversion here instead would have been a second geometry
idiom for the same job; `lib/pdfx-build.displayRectToPdf` stays the one recipe.

That recipe denormalizes against the CROP-INTERSECTED page box —
`lib/pdfx-build.displayRectToPdf` against pdf.js's `page.view`,
`batch_ocr._to_pdf_rects` and `form_detect` against `/CropBox`. The raster is
therefore framed on the CropBox too. Framing it on the MediaBox instead scales
and translates every recognised box by the ratio between the two boxes, so the
invisible text layer written back into the document sits away from the glyphs
it transcribes and no reader's text selection lands on the words.
"""

import base64
import csv
import io
import os
import re
import subprocess
import tempfile
from pathlib import Path

from . import budget, platform_support

# Matches the renderer's old rasterizer (ocr-client.ts): 300 dpi is the density
# tesseract's models are trained around -- materially lower loses small type,
# materially higher costs time for no accuracy.
OCR_DPI = 300

# A page that draws one picture and nothing else renders at the picture's
# effective density on the page times OCR_SOURCE_HEADROOM, clamped to
# [OCR_MIN_DPI, OCR_DPI]. At a flat OCR_DPI a low-density picture is upsampled
# several times over its own samples, and tesseract finds less text in that
# upsampled raster than in one near the source density.
OCR_SOURCE_HEADROOM = 1.5
# Below this density the glyphs of a low-density picture are too few pixels
# tall for tesseract to read.
OCR_MIN_DPI = 150

# ISO 32000-2 12.5.3, Table 167: an annotation flagged Hidden (bit 2) or
# NoView (bit 6) is not drawn on screen, so the raster does not contain it.
_ANNOT_NOT_DRAWN = 2 | 32

# Tesseract TSV columns. `level` 5 is a WORD row; the coarser levels (page,
# block, paragraph, line) describe layout and are not what we index.
_LEVEL_WORD = 5

# A language string reaches us already validated by ocr/language-selection.ts,
# but this process also serves the CLI, where it arrives straight from a user.
# Tesseract treats the value as a filename stem, so anything outside this set
# could reach the filesystem.
#
# A stem is an ISO 639-2/T code with an optional script/variant suffix. The
# suffix is THREE OR FOUR letters: the vendored tessdata's only suffixed models
# are `chi_sim` and `chi_tra`, and tesseract's own script suffixes elsewhere
# (`_cyrl`, `_latn`, `_vert`) are four. A pattern that admitted only the
# four-letter form rejected both Chinese models -- offered by the picker,
# present in the tree -- with "Invalid recognition language", so Chinese
# recognition could not be reached through this door at all. Widen only to
# real stem shapes: the guard's job is that no separator, dot, or path
# character survives.
_LANG_STEM = r"[a-z]{3}(?:_[a-z]{3,4})?"
_LANG_RE = re.compile(rf"^{_LANG_STEM}(?:\+{_LANG_STEM})*$", re.IGNORECASE)


def _tesseract_exe(tesseract_path: str) -> Path:
    exe = Path(tesseract_path) if tesseract_path else Path()
    if not exe.is_file():
        program = platform_support.program_name("tesseract")
        script = platform_support.bundle_script("bundle-tesseract")
        raise RuntimeError(
            f"The OCR engine is not available: no {program} at "
            f"{tesseract_path or '(no path given)'}. Run {script}."
        )
    return exe


def _draws_annotations(page) -> bool:
    """True when the raster of `page` contains an annotation's appearance.

    Ghostscript draws annotations with the page, and synthesises an appearance
    for several subtypes that carry none, so any annotation that is not a
    Popup and not flagged out of the screen view counts.
    """
    import pikepdf

    annots = page.obj.get("/Annots")
    if not isinstance(annots, pikepdf.Array):
        return False
    for annot in annots:
        if not isinstance(annot, pikepdf.Dictionary):
            continue
        if annot.get("/Subtype") == pikepdf.Name.Popup:
            continue
        if int(annot.get("/F", 0)) & _ANNOT_NOT_DRAWN:
            continue
        return True
    return False


def _picture_page_dpi(pdf, page) -> float | None:
    """The effective density of the one picture `page` draws, or None.

    None when the page draws anything else that reaches the raster: visible
    text, vector art, a second picture, an annotation. Invisible text (`3 Tr`,
    an existing OCR layer) does not reach it. The density is samples per inch
    on the page along each sample axis of the placement matrix, scaled by
    /UserUnit (ISO 32000-2 8.3.2.3), and the denser axis decides: rendering
    below either axis's density discards samples on that axis. This holds for
    a rotated or skewed placement and for any /Rotate, which only turns the
    raster. The sample format plays no part.
    """
    import math

    import pikepdf

    from .page_images import _walk_placements
    from .redact import IDENTITY, _resolve_resources
    # Keep the per-page OCR path light: importing mrc here also imports NumPy
    # and image-codec machinery, which can stall a background read while it
    # holds the document's shared lock.
    from .visible_content import has_other_visible_content

    if _draws_annotations(page):
        return None
    resources = _resolve_resources(page)
    instructions = list(pikepdf.parse_content_stream(page))
    placements = [
        p
        for p in _walk_placements(pdf, instructions, resources, IDENTITY, 0, None, [], False)
        if not p.get("clipped")
    ]
    if len(placements) != 1 or placements[0].get("kind") not in ("xobject", "inline"):
        return None
    if has_other_visible_content(pdf, instructions, resources, None, inline_images=False):
        return None
    placement = placements[0]
    a, b, c, d, _e, _f = (float(v) for v in placement["matrix"])
    unit = float(page.obj.get("/UserUnit", 1))
    across = math.hypot(a, b) * unit
    down = math.hypot(c, d) * unit
    width = int(placement["native_width"] or 0)
    height = int(placement["native_height"] or 0)
    if not (across > 0 and down > 0 and width > 0 and height > 0):
        return None
    dpi = max(width * 72.0 / across, height * 72.0 / down)
    return dpi if math.isfinite(dpi) else None


def _ocr_dpi_for_page(file: str, page: int) -> int:
    """The resolution to rasterise ONE 1-based page at for recognition.

    A page that draws one picture and nothing else gets that picture's
    effective density times OCR_SOURCE_HEADROOM, clamped to
    [OCR_MIN_DPI, OCR_DPI]; every other page gets OCR_DPI. Any failure to
    open or read the page (no stored password, a broken content stream, a page
    out of range) also gets OCR_DPI: recognition never stops here.
    """
    try:
        from engine.credentials import open_pdf

        with open_pdf(file) as pdf:
            if not 1 <= page <= len(pdf.pages):
                return OCR_DPI
            dpi = _picture_page_dpi(pdf, pdf.pages[page - 1])
        if dpi is None:
            return OCR_DPI
        # Clamped before round(): a finite density near the float maximum
        # overflows to inf under the headroom, and round(inf) raises.
        return max(OCR_MIN_DPI, round(min(dpi * OCR_SOURCE_HEADROOM, OCR_DPI)))
    except Exception:
        return OCR_DPI


def _render_page_png(
    file: str, page: int, gs_path: str, out_png: Path, dpi: int = OCR_DPI
) -> None:
    """Rasterise ONE page with the configured Ghostscript.

    Same device/idiom as image_export.py. -dFirstPage/-dLastPage bound the work
    to the single page being recognised, so a 900-page scan costs one page's
    render per call rather than re-rendering the document.

    -dUseCropBox frames the raster the way every consumer of these coordinates
    denormalizes them (see the module docstring). The device clips page content
    to the CropBox with or without the flag, so the flag changes the frame and
    never what is recognised, and on a page with no CropBox it changes nothing.
    Both the flag and the page box apply /Rotate, so the two agree with no
    further normalization.
    """
    cmd = [
        gs_path,
        "-q",
        "-dNOPAUSE",
        "-dBATCH",
        "-dSAFER",
        "-sDEVICE=png16m",
        f"-r{dpi}",
        "-dUseCropBox",
        f"-dFirstPage={page}",
        f"-dLastPage={page}",
        f"-sOutputFile={out_png}",
        str(file),
    ]
    # Through the gs family's door: it validates the executable (a file that
    # exists is not a Ghostscript that runs) and derives the budget. This run
    # previously had no timeout at all, so an interpreter that hung stalled
    # the whole recognition with nothing to report.
    proc = budget.gs(cmd, what=f"Ghostscript (OCR raster, page {page})",
                     path=file, pages=1)
    if proc.returncode != 0 or not out_png.is_file():
        detail = (proc.stderr or proc.stdout or "").strip()[:400]
        raise RuntimeError(f"Could not render page {page} for OCR: {detail}")


def _png_size_bytes(header: bytes) -> tuple[int, int]:
    """Width/height straight out of the PNG IHDR.

    Deliberately not Pillow: the normalisation below divides by these numbers,
    so reading them from the header keeps the denominator exact and
    avoids a decode of a 300-dpi page purely to learn its dimensions.
    """
    if len(header) < 24 or header[:8] != b"\x89PNG\r\n\x1a\n":
        raise RuntimeError("OCR rasterizer did not produce a PNG")
    width = int.from_bytes(header[16:20], "big")
    height = int.from_bytes(header[20:24], "big")
    if width <= 0 or height <= 0:
        raise RuntimeError("OCR rasterizer produced a zero-sized page image")
    return width, height


def _png_size(path: Path) -> tuple[int, int]:
    with open(path, "rb") as fh:
        return _png_size_bytes(fh.read(24))


def _parse_tsv(tsv_text: str, width: int, height: int) -> tuple[str, list[dict]]:
    """TSV -> (plain text, normalised word boxes).

    Rows are tab-separated and the `text` column may itself contain spaces, so
    this uses a real TSV reader rather than splitting -- a naive split drops the
    right-hand columns of any multi-space word and silently shortens the text.
    """
    words: list[dict] = []
    reader = csv.DictReader(io.StringIO(tsv_text), delimiter="\t", quoting=csv.QUOTE_NONE)
    for row in reader:
        try:
            if int(row.get("level", "0")) != _LEVEL_WORD:
                continue
        except (TypeError, ValueError):
            continue
        text = (row.get("text") or "").strip()
        if not text:
            continue
        try:
            left = float(row["left"])
            top = float(row["top"])
            w = float(row["width"])
            h = float(row["height"])
        except (KeyError, TypeError, ValueError):
            continue
        if w <= 0 or h <= 0:
            continue
        # `conf` is tesseract's own per-word confidence, 0..100, and -1 on a
        # row it did not classify as text. Carried through rather than
        # thresholded here: the view-tier selection layer gates SNAPPING on
        # it, while the text-layer writer wants every word it recognised, and
        # one number filtered at the source could not serve both.
        try:
            conf = float(row.get("conf", "-1"))
        except (TypeError, ValueError):
            conf = -1.0
        words.append(
            {
                "text": text,
                "x": left / width,
                "y": top / height,
                "w": w / width,
                "h": h / height,
                "conf": conf,
            }
        )
    # The plain text is the words in reading order -- the same thing the search
    # index consumed from tesseract.js's `text`.
    return " ".join(word["text"] for word in words), words


def _validated_lang(lang: str) -> str:
    lang = (lang or "eng").strip()
    if not _LANG_RE.match(lang):
        raise ValueError(f"Invalid recognition language: {lang!r}")
    return lang


def _installed_lang(lang: str, tessdata: Path) -> str:
    """The shape guard above, plus: every model named is actually STAGED.

    The shape guard only proves nothing reaches the filesystem that should not.
    A well-formed stem with no traineddata behind it is the other half: tesseract
    exits non-zero with its own wording, which reaches the user as an OCR
    failure on a page that is perfectly recognisable with a model that IS
    installed. Refuse BY NAME instead, naming the model that is missing, so the
    answer is actionable rather than a generic failure.

    Applied at the one spawn point rather than per entry point: `recognize`,
    `recognize_image` and `recognize_raster` all load models from the same
    staged tessdata, and a check on one door is a check that the other two
    silently skip.
    """
    lang = _validated_lang(lang)
    for code in lang.split("+"):
        if not (tessdata / f"{code}.traineddata").is_file():
            raise ValueError(f"Recognition language is not installed: {code}")
    return lang


def _tessdata_for(exe: Path) -> Path:
    """The vendored tree's tessdata (`platform_support.tessdata_dir`).

    Passing it explicitly means recognition does not depend on TESSDATA_PREFIX
    being set in whatever environment the run happens in -- which for a
    SCHEDULED run under a service account is an environment nobody configured.
    """
    tessdata = platform_support.tessdata_dir(exe)
    if not tessdata.is_dir():
        script = platform_support.bundle_script("bundle-tesseract")
        raise RuntimeError(f"No tessdata beside {exe}; run {script}.")
    return tessdata


class _TesseractFailure(Exception):
    """The recognizer failed; the caller owns the WORDING.

    Deliberately not a formatted RuntimeError raised here: the refusal table
    (`locales/engine-messages.tsv`) matches a message by SHAPE, and folding
    "page 3" or "the page image" into one `{{what}}` placeholder would leave
    an English fragment sitting inside every translated sentence. Two call
    sites, two literal messages, two translatable rows.
    """

    def __init__(self, detail: str) -> None:
        super().__init__(detail)
        self.detail = detail


def _run_tesseract(png: Path | bytes, lang: str, exe: Path, tessdata: Path) -> tuple[str, list[dict]]:
    """One tesseract invocation over one PNG -> (text, normalised word boxes).

    The ONE place the recognizer is spawned. `recognize` (page of a PDF),
    `recognize_image` (a raster somebody else produced -- the MRC text-
    verification gate) and `recognize_raster` (PNG bytes handed straight in)
    differ only in how the PNG arrives; two invocations that could drift apart
    in flags or parsing would be two recognizers, which is the
    silent-degradation class this module exists to have exactly one of.

    PNG BYTES take tesseract's `-` input, so a raster handed in for
    recognition never reaches the filesystem. That is a requirement, not an
    optimisation: the view-tier selection layer recognises pages of documents
    the user has not asked to modify, and a temp file would put their content
    on disk for a read-only gesture.
    """
    lang = _installed_lang(lang, tessdata)
    from_bytes = isinstance(png, (bytes, bytearray))
    width, height = _png_size_bytes(bytes(png[:24])) if from_bytes else _png_size(png)
    cmd = [
        str(exe),
        "-" if from_bytes else str(png),
        "stdout",
        "-l",
        lang,
        "--tessdata-dir",
        str(tessdata),
        "tsv",
    ]
    env = dict(os.environ)
    env["TESSDATA_PREFIX"] = str(tessdata)
    # Binary stdin for the bytes arm, so `text=True` cannot mangle the PNG on
    # the way in; stdout is decoded either way.
    proc = platform_support.run(
        cmd,
        input=bytes(png) if from_bytes else None,
        capture_output=True,
        env=env,
    )
    proc.stdout = (proc.stdout or b"").decode("utf-8", "replace")
    proc.stderr = (proc.stderr or b"").decode("utf-8", "replace")
    if proc.returncode != 0:
        raise _TesseractFailure((proc.stderr or "").strip()[:400])
    # A missing configs/tsv makes tesseract print PLAIN TEXT, exit 0, and
    # only mention it on stderr. That would parse as zero words and read as
    # "this page has no text" -- the exact silent degradation this program
    # refuses. Fail loudly instead.
    if "Can't open tsv" in (proc.stderr or ""):
        script = platform_support.bundle_script("bundle-tesseract")
        raise RuntimeError(
            "OCR produced no word boxes: tessdata/configs/tsv is missing from the "
            f"vendored Tesseract. Re-run {script}."
        )
    return _parse_tsv(proc.stdout or "", width, height)


def recognize_image(
    image: str,
    lang: str = "eng",
    tesseract_path: str = "",
) -> dict:
    """Recognise an already-rasterised page image (PNG) -- ``{text, words}``.

    The MRC text-verification gate compares what the SOURCE page
    says against what the RECONSTRUCTED page says, and both sides are rasters
    the pass already holds in memory -- there is no PDF to render, and writing
    one purely to be re-rendered would put a second (lossy, differently-scaled)
    step between the thing measured and the measurement. Coordinates are
    normalised exactly as `recognize` normalises them.
    """
    exe = _tesseract_exe(tesseract_path)
    png = Path(image)
    if not png.is_file():
        raise FileNotFoundError(f"File not found: {image}")
    try:
        text, words = _run_tesseract(png, _validated_lang(lang), exe, _tessdata_for(exe))
    except _TesseractFailure as exc:
        # Bound to a local named `detail` deliberately: the refusal table names
        # its placeholder after the expression it interpolates, so raising
        # `exc.detail` inline would rewrite `{{detail}}` to `{{v0}}` and orphan
        # every translation of the row.
        detail = exc.detail
        raise RuntimeError(f"OCR failed on the page image: {detail}") from exc
    return {"text": text, "words": words}


def recognize_raster(
    data: str,
    lang: str = "eng",
    tesseract_path: str = "",
) -> dict:
    """Recognise a caller-supplied PNG handed in as base64 -- ``{text, words}``.

    The view-tier door: the viewer has already rasterised the page it is
    showing, so recognising THOSE pixels costs no second render and needs no
    PDF interpreter. It also needs no Ghostscript, which matters -- the
    distribution no longer bundles one, and a default-on reading-view
    capability cannot depend on a component the user may not have installed.

    Nothing is written: the bytes go to tesseract's stdin and the word boxes
    come back. There is no `file` parameter by construction, so this op cannot
    read or touch a document.
    """
    exe = _tesseract_exe(tesseract_path)
    # ONE refusal for both ways the payload can be unusable: a caller that
    # sends garbage and a caller that sends nothing have made the same
    # mistake, and two rows in the refusal table would be two translations of
    # one sentence.
    try:
        raw = base64.b64decode(data or "", validate=True)
    except Exception as exc:
        raise ValueError("Recognition input is not a readable image") from exc
    if not raw:
        raise ValueError("Recognition input is not a readable image")
    try:
        text, words = _run_tesseract(raw, _validated_lang(lang), exe, _tessdata_for(exe))
    except _TesseractFailure as exc:
        detail = exc.detail  # see recognize_image -- the placeholder's name
        raise RuntimeError(f"OCR failed on the page image: {detail}") from exc
    return {"text": text, "words": words}


def recognize(
    file: str,
    page: int,
    lang: str = "eng",
    tesseract_path: str = "",
    gs_path: str = "",
) -> dict:
    """Recognise ONE page and return ``{text, words}``.

    Args:
        file: PDF path.
        page: 1-based page number.
        lang: Tesseract language string; '+'-joined for several at once
            (e.g. ``eng+fra``). NOT auto-detection -- each model is loaded and
            run, which is slower and slightly less accurate on a page that is
            only one of them.
        tesseract_path: Path to the vendored Tesseract program.
        gs_path: Path to the Ghostscript to drive ("" resolves one).

    Returns:
        ``{"text": str, "words": [{text, x, y, w, h, conf}]}`` with coordinates
        normalised to the rendered page (y from the top) -- the tesseract.js
        contract, unchanged.
    """
    if page < 1:
        raise ValueError("page must be 1-based")
    lang = _validated_lang(lang)

    exe = _tesseract_exe(tesseract_path)
    input_path = Path(file)
    if not input_path.is_file():
        raise FileNotFoundError(f"File not found: {file}")

    tessdata = _tessdata_for(exe)

    with tempfile.TemporaryDirectory(prefix="opdfs-ocr-") as tmp:
        png = Path(tmp) / "page.png"
        _render_page_png(
            str(input_path), page, gs_path, png, _ocr_dpi_for_page(str(input_path), page)
        )
        try:
            text, words = _run_tesseract(png, lang, exe, tessdata)
        except _TesseractFailure as exc:
            detail = exc.detail  # see recognize_image — the placeholder's name
            raise RuntimeError(f"OCR failed on page {page}: {detail}") from exc

    return {"text": text, "words": words}
