"""Embedded file attachments — the /EmbeddedFiles name tree.

PDF documents can carry attached files, such as a spreadsheet beside its report
or a source file beside its export. They live in the catalog's /Names
/EmbeddedFiles name tree; pikepdf exposes them as `pdf.attachments`. This module
lists, adds, extracts, and removes them — a name-tree editor, like the AcroJS
and page-labels editors.
"""

import mimetypes
from pathlib import Path

import pikepdf
from engine.credentials import open_pdf
from engine.inplace import is_same_file, staged_write, write_bytes_staged
from engine.pdf_fonts import bounded_read
from engine.pdf_save import save_pdf

# The most decoded bytes one embedded file may hold when it is extracted.
# pikepdf offers no streaming decode, so the whole file is held in memory once;
# the cap is checked while the data inflates, because the size the file
# declares in /Params is the author's word and a short Flate stream can expand
# to gigabytes.
MAX_EXTRACT_BYTES = 512 * 1024 * 1024


def _count(value) -> int | None:
    return int(value) if isinstance(value, int) and value >= 0 else None


def _declared_size(stream, encrypted: bool) -> int | None:
    """The embedded file's decoded byte size as its stream declares it, or
    None when it declares none.

    In order: `/Params /Size` (ISO 32000-2 Table 45), the stream's `/DL`
    (7.3.8.2, the decoded length), and `/Length` only when the stream has no
    `/Filter` and the document is not encrypted: a filtered stream's
    `/Length` counts encoded bytes, and an encrypted one's counts the
    ciphertext, padding and initialization vector included. The stream is
    never decoded, so a listing costs one dictionary read per file however
    large the files are."""
    params = stream.get("/Params")
    if isinstance(params, pikepdf.Dictionary):
        size = _count(params.get("/Size"))
        if size is not None:
            return size
    decoded = _count(stream.get("/DL"))
    if decoded is not None:
        return decoded
    if stream.get("/Filter") is None and not encrypted:
        return _count(stream.get("/Length"))
    return None


def list_attachments(file: str) -> dict:
    """Every embedded file: name, byte size (None when the file declares
    none), description, and MIME type."""
    with open_pdf(file) as pdf:
        out = []
        for name in pdf.attachments.keys():
            spec = pdf.attachments[name]
            size = None
            mime = ""
            try:
                data = spec.get_file()
                size = _declared_size(data.obj, pdf.is_encrypted)
                mime = data.mime_type or ""
            except Exception:
                pass
            out.append({
                "name": name,
                "size": size,
                "description": spec.description or "",
                "mime": mime,
            })
        out.sort(key=lambda a: a["name"].lower())
        return {"attachments": out, "count": len(out)}


def add_attachment(
    file: str,
    output: str,
    source: str,
    name: str = "",
    description: str = "",
) -> dict:
    """Embed `source` into the PDF as an attachment.

    Args:
        source: path of the file to embed.
        name: the embedded name (defaults to the source's base name).
        description: optional human description.
    """
    src = Path(source)
    if not src.is_file():
        raise ValueError(f"source file not found: {source}")
    attach_name = name.strip() or src.name
    data = src.read_bytes()
    mime = mimetypes.guess_type(attach_name)[0] or "application/octet-stream"

    input_path = Path(file)
    output_path = Path(output)
    same_file = is_same_file(str(input_path), str(output_path))

    with open_pdf(file) as pdf:
        if attach_name in pdf.attachments:
            raise ValueError(f"an attachment named {attach_name!r} already exists")
        spec = pikepdf.AttachedFileSpec(
            pdf, data, filename=attach_name, description=description or "", mime_type=mime
        )
        pdf.attachments[attach_name] = spec
        _save(pdf, output_path, same_file)

    return {"output": str(output_path), "name": attach_name, "size": len(data), "mime": mime}


def embedded_file_bytes(spec) -> bytes:
    """The decoded bytes of an attached file spec, within `MAX_EXTRACT_BYTES`."""
    stream = spec.get_file().obj
    params = stream.get("/Params")
    declared = params.get("/Size") if isinstance(params, pikepdf.Dictionary) else None
    if isinstance(declared, int) and declared > MAX_EXTRACT_BYTES:
        raise ValueError("The embedded file is too large to extract.")
    data, too_large = bounded_read(stream, MAX_EXTRACT_BYTES)
    if too_large:
        raise ValueError("The embedded file is too large to extract.")
    if data is None:
        # Not decodable within the bound's own reader: let the library report
        # the failure in its own words, exactly as before the bound existed.
        data = spec.get_file().read_bytes()
    return data


def extract_attachment(file: str, name: str, output: str) -> dict:
    """Write an embedded file out to `output` on disk."""
    with open_pdf(file) as pdf:
        if name not in pdf.attachments:
            raise ValueError(f"no attachment named {name!r}")
        data = embedded_file_bytes(pdf.attachments[name])
    write_bytes_staged(output, data)
    return {"output": str(output), "name": name, "size": len(data)}


def remove_attachment(file: str, output: str, name: str) -> dict:
    """Delete an embedded file from the document."""
    input_path = Path(file)
    output_path = Path(output)
    same_file = is_same_file(str(input_path), str(output_path))

    with open_pdf(file) as pdf:
        if name not in pdf.attachments:
            raise ValueError(f"no attachment named {name!r}")
        del pdf.attachments[name]
        _save(pdf, output_path, same_file)

    return {"output": str(output_path), "name": name}


def _save(pdf, output_path: Path, same_file: bool) -> None:
    """A same-file write stages beside the document and swaps the directory
    entry, so a write that dies leaves the input whole. The Pdf is closed
    inside the block because the destination cannot be replaced while it is
    held open."""
    if same_file:
        with staged_write(output_path) as staged:
            save_pdf(pdf, str(staged))
            pdf.close()
    else:
        save_pdf(pdf, output_path)
