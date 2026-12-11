"""Hidden-information audit — one categorized inventory of everything a
document carries that is not the page a reader sees.

The audit is a pure READ. It never writes, so it can run the moment a panel
opens and re-run after any edit; the removal half takes an explicit category
selection and is a separate call.

Three of the inventory's answers differ from what the shipped per-feature
readers report, and each difference is a correction:

  * embedded files are counted by REACHABILITY. A /Filespec reached through a
    /FileAttachment annotation is not in the catalog's /EmbeddedFiles name
    tree, so a name-tree walk under-reports a payload the file really carries.
  * metadata spans seven surfaces. Clearing the document information
    dictionary and the catalog XMP packet leaves page-level XMP, private
    application data on the catalog and on every page, page thumbnails and the
    document identifier in place.
  * prior REVISIONS hold content the newest revision removed. An
    incrementally-updated file truncated at its first end-of-file marker is a
    valid document that still extracts the deleted text, and a raw byte search
    for that text finds nothing because streams are compressed.

A category the audit could not read is reported in `unreadable` rather than
skipped: a sweep whose purpose is to say what is in a file may not pass
silently over a structure it failed to parse.
"""

from pathlib import Path

import pikepdf
from engine.credentials import open_pdf
from pikepdf import Name

from engine.default_fonts import release_form
from engine.docmdp import certification_of_pdf
from engine.inplace import staged_write
from engine.pdf_fonts import bounded_read
from engine.pdf_save import save_pdf
from engine.sanitize_content import analyze_page, off_ocg_set
from engine.pdf_tree import token_text

# Every category, in report order. `signatures` is reported and never removed.
CATEGORY_IDS = (
    "metadata",
    "embedded_files",
    "bookmarks",
    "comments",
    "form_fields",
    "javascript",
    "hidden_layers",
    "hidden_text",
    "prior_revisions",
    "unreferenced_objects",
    "links_and_actions",
    "thumbnails",
    "attached_structure",
    "signatures",
)

# Categories a sanitize pass will not remove however they are selected.
UNREMOVABLE = frozenset({"signatures"})

# Categories a full save clears on its own: writing one revision is what drops
# the earlier ones, and a writer will not emit an object the trailer cannot
# reach. They are still selected explicitly and still counted, because a
# report that omits a class it silently fixed is a report nobody can check.
FREE_FROM_SAVE = frozenset({"prior_revisions", "unreferenced_objects"})

# Categories that cost the document something a reader may want, so no surface
# offers them pre-selected.
COSTLY = frozenset({"form_fields", "attached_structure"})

# The action types that only move within the document or change what it
# shows. Every other type is reported under links_and_actions, because a new or
# unfamiliar type is exactly the one a block list misses: `/RichMediaExecute`,
# `/GoToE` and `/Rendition` each reach outside the document or play something.
# `/JavaScript` is its own category and is not counted twice.
HARMLESS_ACTIONS = frozenset(
    {"/GoTo", "/Named", "/Thread", "/SetOCGState", "/Trans", "/ResetForm", "/Hide"}
)

# The most distinct actions one chain may hold, and the most action visits one
# detector or remover makes across every chain it walks. A chain is a graph:
# `/Next` arrays may repeat and share entries, so a walk that follows every
# path does exponential work on a few objects. Past either bound the category
# is reported unreadable rather than partly read.
MAX_CHAIN_ACTIONS = 10_000
MAX_ACTION_VISITS = 500_000
# `/Next` entries followed by one walk, repeats included: an array of the
# same reference a million times is one action but a million steps.
MAX_CHAIN_EDGES = 100_000

# The most decoded bytes read from one embedded file to report its size. Past
# it the size the file declares is reported instead.
MAX_SIZE_READ = 64 * 1024 * 1024

# Annotation subtypes that carry a comment rather than structure.
MARKUP_SUBTYPES = frozenset(
    {
        "/Text", "/FreeText", "/Line", "/Square", "/Circle", "/Polygon", "/PolyLine",
        "/Highlight", "/Underline", "/Squiggly", "/StrikeOut", "/Stamp", "/Caret",
        "/Ink", "/FileAttachment", "/Sound", "/Redact",
    }
)

# Per-category detail rows are capped so a document with tens of thousands of
# bookmarks or hidden runs still returns a payload a panel can render. The
# category's `count` is always the true total.
DETAIL_CAP = 200

# Hidden-text kinds the removal half will act on. Partial coverage is reported
# and never removed, because the uncovered half is content; the recognition
# sub-class is removable only when it is asked for by name.
REMOVABLE_TEXT_KINDS = frozenset({"invisible", "background_fill", "covered", "off_layer"})
OCR_TEXT_KIND = "ocr_layer"


def _text_of(obj) -> str:
    try:
        return token_text(obj) if obj is not None else ""
    except Exception:
        return ""


def _page_numbers(pdf, pages) -> list:
    total = len(pdf.pages)
    if pages is None or (isinstance(pages, str) and str(pages).lower() == "all"):
        return list(range(1, total + 1))
    if isinstance(pages, (int, float)):
        pages = [pages]
    out = []
    for value in pages:
        try:
            n = int(value)
        except (TypeError, ValueError):
            continue
        if 1 <= n <= total and n not in out:
            out.append(n)
    return sorted(out)


def _reachable(pdf) -> set:
    """Every object the trailer can reach. An object outside this set cannot
    be found by a conforming reader, but its bytes are still in the file."""
    seen: set = set()
    stack = [pdf.trailer]
    while stack:
        obj = stack.pop()
        try:
            og = obj.objgen
        except Exception:
            og = None
        if og is not None and og != (0, 0):
            if og in seen:
                continue
            seen.add(og)
        try:
            if isinstance(obj, (pikepdf.Dictionary, pikepdf.Stream)):
                for key in obj.keys():
                    try:
                        stack.append(obj[key])
                    except Exception:
                        continue
            elif isinstance(obj, pikepdf.Array):
                stack.extend(list(obj))
        except Exception:
            continue
    return seen


def _reachable_dicts(pdf):
    """Every dictionary and stream the trailer can reach, each indirect object
    once. Direct objects form a tree under their owner, so they cannot repeat.
    Stream data is never read."""
    seen: set = set()
    stack = [pdf.trailer]
    while stack:
        obj = stack.pop()
        try:
            og = obj.objgen
        except Exception:
            og = None
        if og is not None and og != (0, 0):
            if og in seen:
                continue
            seen.add(og)
        try:
            if isinstance(obj, (pikepdf.Dictionary, pikepdf.Stream)):
                yield obj
                for key in obj.keys():
                    try:
                        stack.append(obj[key])
                    except Exception:
                        continue
            elif isinstance(obj, pikepdf.Array):
                stack.extend(list(obj))
        except Exception:
            continue


class _Report:
    """Collects category rows and the unreadable channel. Every detector runs
    inside `record`, so a detector that raises costs its own category and
    nothing else."""

    def __init__(self):
        self.rows: dict = {}
        self.unreadable: list = []

    def record(self, category: str, fn, removable: bool = True) -> None:
        try:
            count, detail, extra = fn()
        except Exception as exc:  # noqa: BLE001 — the failure IS the report
            self.unreadable.append({"category": category, "page": None, "reason": str(exc)})
            self.rows[category] = {
                "id": category,
                "count": 0,
                "removable": removable,
                "detail": [],
                "unreadable": True,
            }
            return
        row = {
            "id": category,
            "count": int(count),
            "removable": bool(removable),
            "detail": list(detail)[:DETAIL_CAP],
        }
        if len(detail) > DETAIL_CAP:
            row["detail_truncated"] = True
        row.update(extra or {})
        self.rows[category] = row

    def result(self) -> list:
        return [self.rows[cid] for cid in CATEGORY_IDS if cid in self.rows]


# ── detectors ─────────────────────────────────────────────────────────────


def _detect_metadata(pdf, page_numbers):
    detail = []
    count = 0
    info = pdf.trailer.get("/Info")
    if isinstance(info, pikepdf.Dictionary):
        keys = [str(k).lstrip("/") for k in info.keys()]
        if keys:
            detail.append({"where": "document info", "keys": sorted(keys)})
            count += 1
    if "/Metadata" in pdf.Root:
        detail.append({"where": "document", "keys": ["XMP packet"]})
        count += 1
    if "/PieceInfo" in pdf.Root:
        detail.append({"where": "document", "keys": ["private application data"]})
        count += 1
    for n in page_numbers:
        page = pdf.pages[n - 1].obj
        if "/Metadata" in page:
            detail.append({"where": f"page {n}", "keys": ["XMP packet"]})
            count += 1
        if "/PieceInfo" in page:
            detail.append({"where": f"page {n}", "keys": ["private application data"]})
            count += 1
    for owner in _object_metadata_owners(pdf):
        label = _object_label(owner)
        if "/Metadata" in owner:
            detail.append({"where": label, "keys": ["XMP packet"]})
            count += 1
        if "/PieceInfo" in owner:
            detail.append({"where": label, "keys": ["private application data"]})
            count += 1
    if "/ID" in pdf.trailer:
        # A writer always emits a document identifier, so this surface cannot
        # go away; a full save mints a fresh pair and the identifier the file
        # arrived with stops being in it. Reported, never counted — a count
        # that can never reach zero would make the after-report unreadable.
        # A document rewritten under its own encryption keeps its identifier
        # (`_remove_metadata`); every other write replaces it.
        kept = getattr(pdf, "_spectra_preserve_encryption", False)
        detail.append({"where": "document identifier", "keys": ["ID"], "replaced": not kept})
    return count, detail, {}


def _object_metadata_owners(pdf) -> list:
    """Every reachable object other than the catalog and the pages that
    carries its own XMP packet or private application data. Images, form
    XObjects, fonts and structure elements may each hold one (ISO 32000-2
    14.3.2, 14.5), and a packet on an image can name the file it was cut
    from."""
    skip = {pdf.Root.objgen}
    for page in pdf.pages:
        skip.add(page.obj.objgen)
    owners = []
    for obj in _reachable_dicts(pdf):
        try:
            og = obj.objgen
        except Exception:
            og = (0, 0)
        if og in skip and og != (0, 0):
            continue
        if "/Root" in obj or token_text(obj.get("/Type", "")) == "/Catalog":
            continue
        if "/Metadata" in obj or "/PieceInfo" in obj:
            owners.append(obj)
    return owners


def _object_label(obj) -> str:
    kind = token_text(obj.get("/Subtype", "")) or token_text(obj.get("/Type", ""))
    label = kind.lstrip("/") or "object"
    try:
        num = obj.objgen[0]
    except Exception:
        num = 0
    return f"{label} {num}" if num else label


def _filespec_routes(pdf, page_numbers) -> list:
    """Every /Filespec that carries an embedded file, with how it is reached.
    The route decides which remover takes it."""
    found: dict = {}

    def note(spec, via, page=None):
        try:
            og = spec.objgen
        except Exception:
            og = None
        key = og if og and og != (0, 0) else id(spec)
        if key in found:
            return
        ef = spec.get("/EF") if isinstance(spec, pikepdf.Dictionary) else None
        if not isinstance(ef, pikepdf.Dictionary):
            return
        size = 0
        for k in ef.keys():
            stream = ef[k]
            if isinstance(stream, pikepdf.Stream):
                # Measured within a bound: the audit runs the moment a panel
                # opens, and a short Flate stream can inflate to gigabytes.
                data, _too_large = bounded_read(stream, MAX_SIZE_READ)
                if data is not None:
                    size = max(size, len(data))
                else:
                    params = stream.get("/Params")
                    if isinstance(params, pikepdf.Dictionary) and "/Size" in params:
                        try:
                            size = max(size, int(params["/Size"]))
                        except (TypeError, ValueError):
                            pass
        name = _text_of(spec.get("/UF") or spec.get("/F")) or "(unnamed)"
        row = {"name": name, "bytes": size, "via": via}
        if page is not None:
            row["page"] = page
        found[key] = row

    names = pdf.Root.get("/Names")
    if isinstance(names, pikepdf.Dictionary) and isinstance(
        names.get("/EmbeddedFiles"), pikepdf.Dictionary
    ):
        for _name, spec in pikepdf.NameTree(names["/EmbeddedFiles"]).items():
            if isinstance(spec, pikepdf.Dictionary):
                note(spec, "name tree")

    for n in page_numbers:
        annots = pdf.pages[n - 1].obj.get("/Annots")
        if not isinstance(annots, pikepdf.Array):
            continue
        for annot in annots:
            if not isinstance(annot, pikepdf.Dictionary):
                continue
            spec = annot.get("/FS")
            if isinstance(spec, pikepdf.Dictionary):
                note(spec, "annotation", page=n)
            rich = annot.get("/RichMediaContent")
            if isinstance(rich, pikepdf.Dictionary) and isinstance(
                rich.get("/Assets"), pikepdf.Dictionary
            ):
                for _name, asset in pikepdf.NameTree(rich["/Assets"]).items():
                    if isinstance(asset, pikepdf.Dictionary):
                        note(asset, "rich media", page=n)

    # Anything left is reachable from somewhere this walk does not name (an
    # associated-files array, an action), or from nowhere at all; it is still
    # in the file, so it is still reported. A file specification is known by
    # its /EF entry: /Type /Filespec is optional (ISO 32000-2 Table 43), so a
    # test on the type misses a payload that leaves it out. The reachable walk
    # finds specifications held directly inside another object, which the
    # object table does not list.
    for obj in list(pdf.objects) + list(_reachable_dicts(pdf)):
        try:
            if isinstance(obj, pikepdf.Dictionary) and isinstance(
                obj.get("/EF"), pikepdf.Dictionary
            ):
                note(obj, "elsewhere")
        except Exception:
            continue
    return list(found.values())


def _detect_embedded_files(pdf, page_numbers):
    rows = _filespec_routes(pdf, page_numbers)
    return len(rows), rows, {}


def _outline_rows(pdf) -> list:
    rows: list = []

    def walk(items, depth):
        for item in items:
            title = _text_of(getattr(item, "title", ""))
            rows.append({"title": title, "depth": depth})
            walk(getattr(item, "children", []) or [], depth + 1)

    with pdf.open_outline() as ol:
        walk(ol.root, 0)
    return rows


def _detect_bookmarks(pdf, page_numbers):
    rows = _outline_rows(pdf)
    return len(rows), rows, {}


def _detect_comments(pdf, page_numbers):
    rows = []
    for n in page_numbers:
        annots = pdf.pages[n - 1].obj.get("/Annots")
        if not isinstance(annots, pikepdf.Array):
            continue
        for annot in annots:
            if not isinstance(annot, pikepdf.Dictionary):
                continue
            subtype = token_text(annot.get("/Subtype", ""))
            if subtype not in MARKUP_SUBTYPES:
                continue
            rows.append(
                {
                    "page": n,
                    "subtype": subtype.lstrip("/"),
                    "author": _text_of(annot.get("/T")),
                    "contents": _text_of(annot.get("/Contents")),
                }
            )
    return len(rows), rows, {}


def _acroform(pdf):
    acro = pdf.Root.get("/AcroForm")
    return acro if isinstance(acro, pikepdf.Dictionary) else None


def _field_rows(acro) -> list:
    rows: list = []
    if acro is None:
        return rows
    fields = acro.get("/Fields")
    if not isinstance(fields, pikepdf.Array):
        return rows

    def walk(nodes, prefix, depth):
        if depth > 32:
            return
        for node in nodes:
            if not isinstance(node, pikepdf.Dictionary):
                continue
            partial = _text_of(node.get("/T"))
            name = f"{prefix}.{partial}" if prefix and partial else (partial or prefix)
            kids = node.get("/Kids")
            child_fields = []
            if isinstance(kids, pikepdf.Array):
                child_fields = [
                    k for k in kids
                    if isinstance(k, pikepdf.Dictionary) and token_text(k.get("/Subtype", "")) != "/Widget"
                ]
            if child_fields:
                walk(child_fields, name, depth + 1)
                continue
            if "/FT" in node or partial:
                rows.append(
                    {
                        "name": name or "(unnamed)",
                        "type": token_text(node.get("/FT", "")).lstrip("/"),
                        "value": _text_of(node.get("/V")),
                    }
                )

    walk(list(fields), "", 0)
    return rows


def _detect_form_fields(pdf, page_numbers):
    acro = _acroform(pdf)
    rows = _field_rows(acro)
    has_xfa = acro is not None and "/XFA" in acro
    return len(rows), rows, {"xfa": bool(has_xfa)}


class _PacketTooLarge(Exception):
    """An XFA packet that decodes past the XFA reader's own resource limit."""


def _bounded_packet(stream) -> bytes:
    """An XFA packet's bytes, measured as they decode: the XFA reader checks
    the resource's size after each read, which bounds nothing for a short
    Flate stream that inflates to gigabytes."""
    from engine import xfa

    data, _too_large = bounded_read(stream, xfa._MAX_RESOURCE_BYTES)
    if data is None:
        raise _PacketTooLarge
    return data


def _xfa_script_count(pdf) -> int | None:
    """How many `<script>` elements the XML form (XFA) carries, or None when
    it carries one this build cannot read.

    XFA scripts run in a reader that honours the XML form exactly as action
    scripts do, so they count as JavaScript. The resource is read through the
    XFA module's bounded parser, with no document type, entities or network,
    and the elements are found by namespace rather than by a byte search: a
    prefix, an encoding or a split packet sequence spells the same element.
    The data packet is the user's data and may name a field `script`, so it
    is not counted."""
    from engine import xfa

    acro = _acroform(pdf)
    if acro is None or acro.get("/XFA") is None:
        return 0
    shape, _entry, resource = xfa._checked_entry(acro, read_stream=_bounded_packet)
    if shape or resource is None:
        return None
    count = 0
    for element in resource.root.iter():
        tag = element.tag
        if not isinstance(tag, str) or not tag.startswith("{"):
            continue
        namespace, _, local = tag[1:].partition("}")
        if (
            local == "script"
            and namespace.startswith("http://www.xfa.org/schema/")
            and not namespace.startswith("http://www.xfa.org/schema/xfa-data/")
        ):
            count += 1
    return count


def _remove_xfa_scripts(pdf) -> int:
    """Drop the XML form when it carries scripts, or when it cannot be read and
    so cannot be shown to carry none. The AcroForm fields stay: they are the
    form a reader without XFA already shows."""
    count = _xfa_script_count(pdf)
    if count == 0:
        return 0
    del pdf.Root["/AcroForm"]["/XFA"]
    # The flag asks a reader to regenerate the pages from the XML form, which
    # is gone (ISO 32000-2 Table 29).
    if "/NeedsRendering" in pdf.Root:
        del pdf.Root["/NeedsRendering"]
    return count if count is not None else 1


def _is_js_action(action) -> bool:
    """A JavaScript action, or a rendition action whose `/JS` script is its only
    operation (ISO 32000-2 Table 218: `/OP` is required when `/JS` is absent)."""
    if not isinstance(action, pikepdf.Dictionary):
        return False
    kind = token_text(action.get("/S", ""))
    return kind == "/JavaScript" or (
        kind == "/Rendition" and action.get("/JS") is not None and action.get("/OP") is None
    )


def _carries_script(action) -> bool:
    return _is_js_action(action) or (
        isinstance(action, pikepdf.Dictionary)
        and token_text(action.get("/S", "")) == "/Rendition"
        and action.get("/JS") is not None
    )


def _outline_items(pdf):
    """Every outline item dictionary (Table 151), each once, siblings and
    children alike."""
    outlines = pdf.Root.get("/Outlines")
    stack = [outlines.get("/First")] if isinstance(outlines, pikepdf.Dictionary) else []
    seen: set = set()
    while stack:
        item = stack.pop()
        if not isinstance(item, pikepdf.Dictionary):
            continue
        if item.is_indirect:
            if item.objgen in seen:
                continue
            seen.add(item.objgen)
        yield item
        stack.append(item.get("/Next"))
        stack.append(item.get("/First"))


def _field_nodes(pdf):
    """Every form field dictionary that is not itself a widget annotation, with
    its qualified name. A widget's own actions are reached with its page."""
    acro = _acroform(pdf)
    fields = acro.get("/Fields") if acro is not None else None
    stack = [(node, "", 0) for node in (fields if isinstance(fields, pikepdf.Array) else [])]
    seen: set = set()
    while stack:
        node, prefix, depth = stack.pop()
        if not isinstance(node, pikepdf.Dictionary) or depth > 32:
            continue
        if node.is_indirect:
            if node.objgen in seen:
                continue
            seen.add(node.objgen)
        partial = _text_of(node.get("/T"))
        name = f"{prefix}.{partial}" if prefix and partial else (partial or prefix)
        if token_text(node.get("/Subtype", "")) != "/Widget":
            yield node, name or "(unnamed)"
        kids = node.get("/Kids")
        if isinstance(kids, pikepdf.Array):
            stack.extend((kid, name, depth + 1) for kid in kids)


class _TooManyActions(Exception):
    """An action graph larger than a walk will follow. Raised inside a
    detector, it marks that category unreadable."""


class _ActionBudget:
    """Action visits left to one detector or remover, across every chain it
    walks: a chain shared by many owners is walked once per owner."""

    def __init__(self, limit: int = MAX_ACTION_VISITS):
        self.left = limit

    def charge(self) -> None:
        self.left -= 1
        if self.left < 0:
            raise _TooManyActions(
                f"the document's actions take more than {MAX_ACTION_VISITS} steps to walk"
            )


def _node_key(obj, keep: list):
    """Identity of an action for a visited set. A direct object has no number,
    so its wrapper is kept alive and keyed by identity instead."""
    try:
        if obj.is_indirect:
            return obj.objgen
    except Exception:
        pass
    keep.append(obj)
    return ("direct", id(obj))


def _next_entries(action, budget: _ActionBudget | None = None) -> list:
    """The actions an action's `/Next` names, in order.

    Every entry costs a step of `budget`, repeats included, and an array
    longer than a chain may be raises before it is copied, so a `/Next`
    that names one action a million times cannot outrun the limits."""
    nxt = action.get("/Next")
    if isinstance(nxt, pikepdf.Dictionary):
        entries = [nxt]
    elif isinstance(nxt, pikepdf.Array):
        if len(nxt) > MAX_CHAIN_EDGES:
            raise _TooManyActions(
                f"an action names more than {MAX_CHAIN_EDGES} next actions"
            )
        entries = list(nxt)
    else:
        return []
    if budget is not None:
        for _entry in entries:
            budget.charge()
    return entries


def _action_chain(action, budget: _ActionBudget | None = None):
    """An action and every action its /Next reaches, each one once.

    Walked with a visited set rather than by recursion, because `/Next` may
    repeat an entry or loop back; there is no depth limit, because a script
    sixteen links down still runs. A chain past `MAX_CHAIN_ACTIONS` raises
    rather than ending quietly, so the caller reports it unread."""
    if not isinstance(action, pikepdf.Dictionary):
        return
    seen: set = set()
    keep: list = []
    stack = [action]
    edges = 0
    while stack:
        node = stack.pop()
        if not isinstance(node, pikepdf.Dictionary):
            continue
        key = _node_key(node, keep)
        if key in seen:
            continue
        seen.add(key)
        if len(seen) > MAX_CHAIN_ACTIONS:
            raise _TooManyActions(
                f"an action chain holds more than {MAX_CHAIN_ACTIONS} actions"
            )
        if budget is not None:
            budget.charge()
        yield node
        entries = _next_entries(node, budget)
        edges += len(entries)
        if edges > MAX_CHAIN_EDGES:
            raise _TooManyActions(
                f"an action chain names more than {MAX_CHAIN_EDGES} next actions"
            )
        stack.extend(reversed(entries))


def _detect_javascript(pdf, page_numbers):
    budget = _ActionBudget()
    rows: list = []
    names = pdf.Root.get("/Names")
    if isinstance(names, pikepdf.Dictionary) and isinstance(
        names.get("/JavaScript"), pikepdf.Dictionary
    ):
        for name, action in pikepdf.NameTree(names["/JavaScript"]).items():
            if _carries_script(action):
                rows.append({"site": "name_tree", "where": f"document script: {name}"})
    for action in _action_chain(pdf.Root.get("/OpenAction"), budget):
        if _carries_script(action):
            rows.append({"site": "open_action", "where": "open action"})
    catalog_aa = pdf.Root.get("/AA")
    if isinstance(catalog_aa, pikepdf.Dictionary):
        for key in sorted(catalog_aa.keys()):
            for action in _action_chain(catalog_aa[key], budget):
                if _carries_script(action):
                    rows.append(
                        {"site": "catalog_aa", "where": f"document action: {str(key).lstrip('/')}"}
                    )
    for n in page_numbers:
        page = pdf.pages[n - 1].obj
        page_aa = page.get("/AA")
        if isinstance(page_aa, pikepdf.Dictionary):
            for key in sorted(page_aa.keys()):
                for action in _action_chain(page_aa[key], budget):
                    if _carries_script(action):
                        rows.append(
                            {
                                "site": "page_aa",
                                "page": n,
                                "where": f"page {n} action: {str(key).lstrip('/')}",
                            }
                        )
        annots = page.get("/Annots")
        if not isinstance(annots, pikepdf.Array):
            continue
        for annot in annots:
            if not isinstance(annot, pikepdf.Dictionary):
                continue
            label = _text_of(annot.get("/T")) or token_text(annot.get("/Subtype", "")).lstrip("/")
            annot_aa = annot.get("/AA")
            if isinstance(annot_aa, pikepdf.Dictionary):
                for key in sorted(annot_aa.keys()):
                    for action in _action_chain(annot_aa[key], budget):
                        if _carries_script(action):
                            rows.append(
                                {
                                    "site": "annotation_aa",
                                    "page": n,
                                    "where": f"{label} action: {str(key).lstrip('/')}",
                                }
                            )
            for action in _action_chain(annot.get("/A"), budget):
                if _carries_script(action):
                    rows.append(
                        {"site": "annotation_action", "page": n, "where": f"{label} action"}
                    )
    for item in _outline_items(pdf):
        for action in _action_chain(item.get("/A"), budget):
            if _carries_script(action):
                rows.append(
                    {"site": "outline_action", "where": f"bookmark {_text_of(item.get('/Title'))} action"}
                )
    for field, name in _field_nodes(pdf):
        field_aa = field.get("/AA")
        if isinstance(field_aa, pikepdf.Dictionary):
            for key in sorted(field_aa.keys()):
                for action in _action_chain(field_aa[key], budget):
                    if _carries_script(action):
                        rows.append(
                            {"site": "field_aa", "where": f"field {name} action: {str(key).lstrip('/')}"}
                        )
    xfa_scripts = _xfa_script_count(pdf)
    if xfa_scripts is None:
        rows.append({"site": "xfa", "where": "XML form that could not be read"})
    else:
        rows.extend({"site": "xfa", "where": "XML form script"} for _ in range(xfa_scripts))
    return len(rows), rows, {}


def _detect_hidden_layers(pdf, page_numbers, blocks_by_layer_total: int):
    off_set = off_ocg_set(pdf)
    ocp = pdf.Root.get("/OCProperties")
    rows = []
    if isinstance(ocp, pikepdf.Dictionary) and isinstance(ocp.get("/OCGs"), pikepdf.Array):
        for i, ocg in enumerate(ocp["/OCGs"]):
            try:
                og = ocg.objgen
            except Exception:
                og = None
            if og is None or og not in off_set:
                continue
            rows.append({"index": i, "name": _text_of(ocg.get("/Name")) or f"Layer {i + 1}"})
    return len(rows), rows, {"content_blocks": blocks_by_layer_total}


def _detect_prior_revisions(raw: bytes, signature_count: int):
    markers = raw.count(b"%%EOF")
    revisions = max(1, markers)
    prior = max(0, revisions - 1)
    first = raw.find(b"%%EOF")
    detail = [
        {
            "revisions": revisions,
            "recoverable_bytes": (first + 5) if (prior and first >= 0) else 0,
            "destroys_signatures": signature_count if prior else 0,
        }
    ]
    return prior, detail, {}


def _detect_unreferenced(pdf):
    reachable = _reachable(pdf)
    stray = 0
    for obj in pdf.objects:
        try:
            og = obj.objgen
        except Exception:
            continue
        if og and og != (0, 0) and og not in reachable:
            stray += 1
    return stray, ([{"objects": stray}] if stray else []), {}


def _link_target(pdf, annot) -> tuple:
    action = annot.get("/A")
    if isinstance(action, pikepdf.Dictionary):
        kind = token_text(action.get("/S", ""))
        if kind == "/URI":
            return "uri", _text_of(action.get("/URI"))
        if kind == "/GoTo":
            return "internal", "internal destination"
        return kind.lstrip("/").lower() or "action", _text_of(action.get("/F")) or kind.lstrip("/")
    if annot.get("/Dest") is not None:
        return "internal", "internal destination"
    return "none", ""


def _detect_links_and_actions(pdf, page_numbers):
    budget = _ActionBudget()
    rows: list = []
    for n in page_numbers:
        page = pdf.pages[n - 1].obj
        annots = page.get("/Annots")
        if isinstance(annots, pikepdf.Array):
            for annot in annots:
                if not isinstance(annot, pikepdf.Dictionary):
                    continue
                subtype = token_text(annot.get("/Subtype", ""))
                if subtype == "/Link":
                    kind, target = _link_target(pdf, annot)
                    rows.append({"page": n, "site": "link", "kind": kind, "target": target})
                    continue
                annot_actions = [annot.get("/A")]
                annot_aa = annot.get("/AA")
                if isinstance(annot_aa, pikepdf.Dictionary):
                    annot_actions += [annot_aa[key] for key in sorted(annot_aa.keys())]
                for slot in annot_actions:
                    for action in _action_chain(slot, budget):
                        kind = token_text(action.get("/S", ""))
                        if _is_risky_action(action):
                            rows.append(
                                {
                                    "page": n,
                                    "site": "annotation_action",
                                    "kind": kind.lstrip("/"),
                                    "target": _text_of(action.get("/URI") or action.get("/F")),
                                }
                            )
        page_aa = page.get("/AA")
        if isinstance(page_aa, pikepdf.Dictionary):
            for key in sorted(page_aa.keys()):
                for action in _action_chain(page_aa[key], budget):
                    kind = token_text(action.get("/S", ""))
                    if _is_risky_action(action):
                        rows.append(
                            {
                                "page": n,
                                "site": "page_aa",
                                "kind": kind.lstrip("/"),
                                "target": _text_of(action.get("/URI") or action.get("/F")),
                            }
                        )
    for action in _action_chain(pdf.Root.get("/OpenAction"), budget):
        kind = token_text(action.get("/S", ""))
        if _is_risky_action(action):
            rows.append(
                {
                    "site": "open_action",
                    "kind": kind.lstrip("/"),
                    "target": _text_of(action.get("/URI") or action.get("/F")),
                }
            )
    catalog_aa = pdf.Root.get("/AA")
    if isinstance(catalog_aa, pikepdf.Dictionary):
        for key in sorted(catalog_aa.keys()):
            for action in _action_chain(catalog_aa[key], budget):
                kind = token_text(action.get("/S", ""))
                if _is_risky_action(action):
                    rows.append(
                        {"site": "catalog_aa", "kind": kind.lstrip("/"), "target": ""}
                    )
    slots = [("outline_action", item.get("/A")) for item in _outline_items(pdf)]
    for field, _name in _field_nodes(pdf):
        field_aa = field.get("/AA")
        if isinstance(field_aa, pikepdf.Dictionary):
            slots += [("field_aa", field_aa[key]) for key in sorted(field_aa.keys())]
    for site, slot in slots:
        for action in _action_chain(slot, budget):
            kind = token_text(action.get("/S", ""))
            if _is_risky_action(action):
                rows.append(
                    {
                        "site": site,
                        "kind": kind.lstrip("/"),
                        "target": _text_of(action.get("/URI") or action.get("/F")),
                    }
                )
    return len(rows), rows, {}


def _detect_thumbnails(pdf, page_numbers):
    rows = [{"page": n} for n in page_numbers if "/Thumb" in pdf.pages[n - 1].obj]
    return len(rows), rows, {}


def _detect_attached_structure(pdf, page_numbers):
    rows: list = []
    if "/StructTreeRoot" in pdf.Root:
        rows.append({"where": "structure tree"})
    if "/Lang" in pdf.Root:
        rows.append({"where": "language", "value": _text_of(pdf.Root.get("/Lang"))})
    threads = pdf.Root.get("/Threads")
    if isinstance(threads, pikepdf.Array):
        for thread in threads:
            title = ""
            if isinstance(thread, pikepdf.Dictionary) and isinstance(
                thread.get("/I"), pikepdf.Dictionary
            ):
                title = _text_of(thread["/I"].get("/Title"))
            rows.append({"where": "article thread", "value": title})
    return len(rows), rows, {}


def certification_level(pdf) -> str | None:
    """The DocMDP permission a certification signature asserts, as the wire
    level name, or None when the document is not certified. A certified
    document states what may change after signing, and a sanitize pass changes
    more than any level permits.

    A certification whose level cannot be read still reports as certified: the
    warning that matters is the certification's existence, not its degree."""
    state = certification_of_pdf(pdf)
    if state.get("error"):
        return "unknown"
    if not state["certified"]:
        return None
    return state["level"] or "unknown"


def _signature_summary(file: str, pdf) -> dict:
    from engine.signatures import verify_signatures

    try:
        verdict = verify_signatures(file)
        count = int(verdict.get("signature_count", 0))
        timestamps = int(verdict.get("document_timestamps", 0))
        fields = [
            {"field": s.get("field"), "signer": s.get("signer")}
            for s in verdict.get("signatures", [])
        ]
    except Exception:
        # A signature we cannot verify is still a signature: fall back to the
        # structural count so the warning is never silently dropped.
        count = 0
        timestamps = 0
        fields = []
        acro = _acroform(pdf)
        if acro is not None:
            for row in _field_rows(acro):
                if row["type"] == "Sig" and row["value"]:
                    count += 1
                    fields.append({"field": row["name"], "signer": None})
    return {
        "count": count,
        "document_timestamps": timestamps,
        "certification": certification_level(pdf),
        "fields": fields,
    }


# ── the audit door ────────────────────────────────────────────────────────


def audit_hidden_information(file: str, pages="all", deep_text: bool = True) -> dict:
    """Inventory everything in `file` that is not the visible page.

    Args:
        file: PDF path.
        pages: Pages the per-page detectors report on ("all", or a list of
            1-based numbers). Removal is always document-wide; this scopes the
            REPORT.
        deep_text: Walk the content streams for text a reader cannot see.
            Turning it off leaves `hidden_text` at zero and says so in
            `unreadable`.
    """
    raw = b""
    try:
        with open(file, "rb") as handle:
            raw = handle.read()
    except OSError:
        raw = b""

    report = _Report()
    with open_pdf(file) as pdf:
        page_numbers = _page_numbers(pdf, pages)
        signatures = _signature_summary(file, pdf)

        hidden_runs: list = []
        layer_blocks = 0
        text_failed: list = []
        if deep_text:
            off_set = off_ocg_set(pdf)
            for n in page_numbers:
                try:
                    found = analyze_page(pdf, pdf.pages[n - 1], off_set)
                except Exception as exc:  # noqa: BLE001 — the page names itself
                    text_failed.append({"category": "hidden_text", "page": n, "reason": str(exc)})
                    continue
                layer_blocks += found["layer_blocks"]
                for run in found["runs"]:
                    hidden_runs.append(
                        {
                            "page": n,
                            "index": run.index,
                            "kind": run.kind,
                            "text": run.text[:120],
                        }
                    )

        report.record("metadata", lambda: _detect_metadata(pdf, page_numbers))
        report.record("embedded_files", lambda: _detect_embedded_files(pdf, page_numbers))
        report.record("bookmarks", lambda: _detect_bookmarks(pdf, page_numbers))
        report.record("comments", lambda: _detect_comments(pdf, page_numbers))
        report.record("form_fields", lambda: _detect_form_fields(pdf, page_numbers))
        report.record("javascript", lambda: _detect_javascript(pdf, page_numbers))
        report.record(
            "hidden_layers", lambda: _detect_hidden_layers(pdf, page_numbers, layer_blocks)
        )
        if deep_text:
            by_kind: dict = {}
            for run in hidden_runs:
                by_kind[run["kind"]] = by_kind.get(run["kind"], 0) + 1
            report.record(
                "hidden_text",
                lambda: (len(hidden_runs), hidden_runs, {"by_kind": by_kind}),
            )
        else:
            report.rows["hidden_text"] = {
                "id": "hidden_text",
                "count": 0,
                "removable": True,
                "detail": [],
                "unreadable": True,
            }
            report.unreadable.append(
                {
                    "category": "hidden_text",
                    "page": None,
                    "reason": "the content streams were not analyzed",
                }
            )
        report.unreadable.extend(text_failed)
        report.record(
            "prior_revisions", lambda: _detect_prior_revisions(raw, signatures["count"])
        )
        report.record("unreferenced_objects", lambda: _detect_unreferenced(pdf))
        report.record("links_and_actions", lambda: _detect_links_and_actions(pdf, page_numbers))
        report.record("thumbnails", lambda: _detect_thumbnails(pdf, page_numbers))
        report.record("attached_structure", lambda: _detect_attached_structure(pdf, page_numbers))
        report.record(
            "signatures",
            lambda: (
                signatures["count"] + signatures["document_timestamps"],
                signatures["fields"],
                {"certification": signatures["certification"]},
            ),
            removable=False,
        )

        return {
            "file": file,
            "categories": report.result(),
            "signatures": {
                "count": signatures["count"],
                "document_timestamps": signatures["document_timestamps"],
                "certification": signatures["certification"],
            },
            "pages_analyzed": len(page_numbers),
            "pages": len(pdf.pages),
            "unreadable": report.unreadable,
        }


# ── removers ──────────────────────────────────────────────────────────────


def _remove_metadata(pdf) -> int:
    """Every metadata surface, not only the two a docinfo sweep reaches.

    The document identifier is deliberately DELETED rather than cleared: a
    writer mints a fresh pair when the trailer carries none, so the identifier
    the file arrived with stops being in it. A document written back under
    its own encryption (opened with the user password) keeps it: ISO 32000-2
    7.5.5 (Table 15, ID) requires the identifier whenever the trailer has
    /Encrypt, and for revision 4 and earlier the file encryption key is
    computed from its first element (7.6.4.3.2, Algorithm 2, step e), so a
    new identifier would stop the password from opening the file.
    Clearing the XMP packet instead of deleting it leaves a packet behind,
    which is what makes a second audit still report the surface.
    """
    removed = 0
    info = pdf.trailer.get("/Info")
    if isinstance(info, pikepdf.Dictionary) and len(info.keys()):
        removed += 1
    if "/Info" in pdf.trailer:
        del pdf.trailer["/Info"]
    for key in ("/Metadata", "/PieceInfo"):
        if key in pdf.Root:
            del pdf.Root[key]
            removed += 1
    for page in pdf.pages:
        for key in ("/Metadata", "/PieceInfo"):
            if key in page.obj:
                del page.obj[key]
                removed += 1
    for owner in _object_metadata_owners(pdf):
        for key in ("/Metadata", "/PieceInfo"):
            if key in owner:
                del owner[key]
                removed += 1
    if "/ID" in pdf.trailer and not getattr(pdf, "_spectra_preserve_encryption", False):
        del pdf.trailer["/ID"]
    return removed


def _remove_embedded_files(pdf) -> int:
    """Both reachability routes in one pass. An embedded file reached through
    an annotation is not in the name tree, so dropping the tree alone leaves
    the payload in the file."""
    specs = _filespec_routes(pdf, list(range(1, len(pdf.pages) + 1)))
    names = pdf.Root.get("/Names")
    if isinstance(names, pikepdf.Dictionary) and "/EmbeddedFiles" in names:
        del names["/EmbeddedFiles"]
        if not len(names.keys()):
            del pdf.Root["/Names"]
    if "/Collection" in pdf.Root:
        del pdf.Root["/Collection"]
    for page in pdf.pages:
        annots = page.obj.get("/Annots")
        if not isinstance(annots, pikepdf.Array):
            continue
        kept = [
            a
            for a in annots
            if not (
                isinstance(a, pikepdf.Dictionary)
                and (a.get("/FS") is not None or a.get("/RichMediaContent") is not None)
            )
        ]
        _write_annots(page, kept)
    # Associated files (ISO 32000-2 14.13) hang an /AF array off the catalog,
    # pages, XObjects, annotations and structure elements; each entry is a file
    # specification whose payload neither route above reaches.
    for owner in list(_reachable_dicts(pdf)):
        if "/AF" in owner:
            del owner["/AF"]
    # Whatever still holds an embedded payload is reached some other way (an
    # action's target, a private key). The specification stays, so a reference
    # to it still resolves, but the embedded bytes go.
    for owner in list(pdf.objects) + list(_reachable_dicts(pdf)):
        if isinstance(owner, pikepdf.Dictionary) and isinstance(
            owner.get("/EF"), pikepdf.Dictionary
        ):
            del owner["/EF"]
            if "/RF" in owner:
                del owner["/RF"]
    return len(specs)


def _write_annots(page, kept: list) -> None:
    if kept:
        page.obj["/Annots"] = pikepdf.Array(kept)
    elif "/Annots" in page.obj:
        del page.obj["/Annots"]


def _remove_bookmarks(pdf) -> int:
    removed = len(_outline_rows(pdf))
    if "/Outlines" in pdf.Root:
        del pdf.Root["/Outlines"]
    return removed


def _remove_comments(pdf) -> int:
    sweep = MARKUP_SUBTYPES | {"/Popup"}
    removed = 0
    for page in pdf.pages:
        annots = page.obj.get("/Annots")
        if not isinstance(annots, pikepdf.Array):
            continue
        kept = []
        for annot in annots:
            subtype = (
                token_text(annot.get("/Subtype", "")) if isinstance(annot, pikepdf.Dictionary) else ""
            )
            if subtype in sweep:
                removed += 1
                continue
            kept.append(annot)
        _write_annots(page, kept)
    return removed


def _remove_form_fields(pdf, mode: str) -> int:
    from engine.forms import _flatten_fields

    removed = len(_field_rows(_acroform(pdf)))
    if mode == "flatten":
        _flatten_fields(pdf)
        return removed
    for page in pdf.pages:
        annots = page.obj.get("/Annots")
        if not isinstance(annots, pikepdf.Array):
            continue
        kept = [
            a
            for a in annots
            if not (
                isinstance(a, pikepdf.Dictionary) and token_text(a.get("/Subtype", "")) == "/Widget"
            )
        ]
        _write_annots(page, kept)
    release_form(pdf)
    return removed


def _remove_document_scripts(pdf) -> int:
    """The catalog's named script tree."""
    names = pdf.Root.get("/Names")
    if not isinstance(names, pikepdf.Dictionary):
        return 0
    tree = names.get("/JavaScript")
    if not isinstance(tree, pikepdf.Dictionary):
        return 0
    removed = sum(1 for _n, action in pikepdf.NameTree(tree).items() if _is_js_action(action))
    del names["/JavaScript"]
    if not len(names.keys()):
        del pdf.Root["/Names"]
    return removed


def _strip_actions(action, matches, budget: _ActionBudget | None = None):
    """Rebuild an action chain without the actions `matches` selects.

    An action's `/Next` is a chain, so removing one link must splice rather
    than truncate: everything the removed action would have run afterwards
    still runs. Returns (replacement or None, removed count).

    The chain is a graph, walked once per action in post-order: an action
    reached twice is rebuilt once and both owners get the same result, and an
    edge that loops back to an action still being rebuilt keeps a kept action
    and drops a removed one, whose actions are already being spliced in."""
    if not isinstance(action, pikepdf.Dictionary):
        return action, 0
    keep: list = []
    done: dict = {}
    in_progress: set = set()
    removed = 0
    edges = 0
    stack = [(action, None)]
    while stack:
        node, entries = stack.pop()
        key = _node_key(node, keep)
        if entries is None:
            if key in done or key in in_progress:
                continue
            in_progress.add(key)
            if len(in_progress) + len(done) > MAX_CHAIN_ACTIONS:
                raise _TooManyActions(
                    f"an action chain holds more than {MAX_CHAIN_ACTIONS} actions"
                )
            if budget is not None:
                budget.charge()
            entries = _next_entries(node, budget)
            edges += len(entries)
            if edges > MAX_CHAIN_EDGES:
                raise _TooManyActions(
                    f"an action chain names more than {MAX_CHAIN_EDGES} next actions"
                )
            stack.append((node, entries))
            for entry in reversed(entries):
                if isinstance(entry, pikepdf.Dictionary):
                    stack.append((entry, None))
            continue
        following: list = []
        placed: set = set()

        def place(item):
            # One place per action: an action spliced in from several
            # removed links still runs once at its first place, which also
            # keeps the rebuilt arrays from growing past the chain itself.
            if isinstance(item, pikepdf.Dictionary):
                item_key = _node_key(item, keep)
                if item_key in placed:
                    return
                placed.add(item_key)
            following.append(item)

        for entry in entries:
            if not isinstance(entry, pikepdf.Dictionary):
                continue
            entry_key = _node_key(entry, keep)
            if entry_key in done:
                for item in done[entry_key]:
                    place(item)
            elif not matches(entry):
                place(entry)
        in_progress.discard(key)
        if matches(node):
            removed += 1
            done[key] = following
            continue
        if not following:
            if "/Next" in node:
                del node["/Next"]
        elif len(following) == 1 and isinstance(following[0], pikepdf.Dictionary):
            node["/Next"] = following[0]
        else:
            node["/Next"] = pikepdf.Array(following)
        done[key] = [node]
    result = done[_node_key(action, keep)]
    if not result:
        return None, removed
    if len(result) == 1:
        return result[0], removed
    return _one_action(result), removed


def _one_action(actions: list):
    """One action that runs `actions` in order, for a slot that takes a
    single action dictionary (`/OpenAction`, `/A`, an `/AA` trigger).

    The first action is copied, not changed, because other owners may share
    it; the copy runs what the first ran and then the rest."""
    first, rest = actions[0], actions[1:]
    head = pikepdf.Dictionary({str(k): first[k] for k in first.keys()})
    following = _next_entries(first) + list(rest)
    if len(following) == 1:
        head["/Next"] = following[0]
    else:
        head["/Next"] = pikepdf.Array(following)
    return head


def _strip_action_slot(container, key, matches, budget: _ActionBudget | None = None) -> int:
    """Prune one `/A` or one `/AA` entry in place."""
    if not isinstance(container, pikepdf.Dictionary):
        return 0
    slot = container.get(Name(key)) if isinstance(key, str) else container.get(key)
    if not isinstance(slot, pikepdf.Dictionary):
        return 0
    replacement, removed = _strip_actions(slot, matches, budget)
    if replacement is None:
        del container[key]
    else:
        container[key] = replacement
    return removed


def _action_sites(pdf):
    """Every dictionary that owns an action slot, with the slot's key. The
    additional-action dictionaries are enumerated by their own keys, so a
    document, page, field or annotation trigger is reached the same way."""
    def emit(owner):
        if not isinstance(owner, pikepdf.Dictionary):
            return
        if isinstance(owner.get("/A"), pikepdf.Dictionary):
            yield owner, "/A"
        extra = owner.get("/AA")
        if isinstance(extra, pikepdf.Dictionary):
            for key in [str(k) for k in extra.keys()]:
                yield extra, key

    if isinstance(pdf.Root.get("/OpenAction"), pikepdf.Dictionary):
        yield pdf.Root, "/OpenAction"
    catalog_aa = pdf.Root.get("/AA")
    if isinstance(catalog_aa, pikepdf.Dictionary):
        for key in [str(k) for k in catalog_aa.keys()]:
            yield catalog_aa, key
    for page in pdf.pages:
        yield from emit(page.obj)
        annots = page.obj.get("/Annots")
        if not isinstance(annots, pikepdf.Array):
            continue
        for annot in annots:
            yield from emit(annot)
    for item in _outline_items(pdf):
        yield from emit(item)
    for field, _name in _field_nodes(pdf):
        yield from emit(field)


def _prune_empty_action_dicts(pdf) -> None:
    for owner in [pdf.Root] + [p.obj for p in pdf.pages] + [f for f, _n in _field_nodes(pdf)]:
        extra = owner.get("/AA")
        if isinstance(extra, pikepdf.Dictionary) and not len(extra.keys()):
            del owner["/AA"]
    for page in pdf.pages:
        annots = page.obj.get("/Annots")
        if not isinstance(annots, pikepdf.Array):
            continue
        for annot in annots:
            if not isinstance(annot, pikepdf.Dictionary):
                continue
            extra = annot.get("/AA")
            if isinstance(extra, pikepdf.Dictionary) and not len(extra.keys()):
                del annot["/AA"]


def _remove_javascript(pdf) -> int:
    """Every script site. The named tree is one of them; the others are action
    slots — the open action, the additional actions on the catalog, the pages,
    their annotations and the form fields, and the outline items' actions. A
    rendition action that also plays media keeps the media and loses `/JS`."""
    budget = _ActionBudget()
    removed = _remove_document_scripts(pdf)
    for container, key in list(_action_sites(pdf)):
        slot = container.get(Name(key)) if isinstance(key, str) else container.get(key)
        for action in list(_action_chain(slot, budget)):
            if _carries_script(action) and not _is_js_action(action):
                del action["/JS"]
                removed += 1
        removed += _strip_action_slot(container, key, _is_js_action, budget)
    _prune_empty_action_dicts(pdf)
    removed += _remove_xfa_scripts(pdf)
    return removed


def _is_risky_action(action) -> bool:
    """An action that is not plain navigation inside the document. A thread
    action naming another file reaches outside like a remote go-to does."""
    if not isinstance(action, pikepdf.Dictionary):
        return False
    kind = token_text(action.get("/S", ""))
    if not kind or kind == "/JavaScript":
        return False
    if kind == "/Thread" and action.get("/F") is not None:
        return True
    return kind not in HARMLESS_ACTIONS


def _remove_links_and_actions(pdf) -> int:
    """Link annotations, and every action that reaches outside the document or
    runs something. A link's own action goes with the annotation, so the two
    halves cannot double-count."""
    budget = _ActionBudget()
    removed = 0
    for page in pdf.pages:
        annots = page.obj.get("/Annots")
        if not isinstance(annots, pikepdf.Array):
            continue
        kept = []
        for annot in annots:
            if isinstance(annot, pikepdf.Dictionary) and token_text(annot.get("/Subtype", "")) == "/Link":
                removed += 1
                continue
            kept.append(annot)
        _write_annots(page, kept)
    for container, key in list(_action_sites(pdf)):
        removed += _strip_action_slot(container, key, _is_risky_action, budget)
    _prune_empty_action_dicts(pdf)
    return removed


def _remove_hidden_text(pdf, hidden_text_ocr: bool) -> int:
    """Text a reader cannot see, removed run by run.

    The pages are re-analyzed against the LIVE document rather than against the
    audit taken before it: an earlier category in the same pass can rewrite a
    content stream, and a run id names a position in the stream it was read
    from.

    Partially covered runs are never removed — the uncovered half is content —
    and a recognition layer goes only when it is asked for by name, because
    removing it makes a scan unsearchable.
    """
    from engine.sanitize_content import analyze_page, remove_runs

    kinds = set(REMOVABLE_TEXT_KINDS)
    if hidden_text_ocr:
        kinds.add(OCR_TEXT_KIND)
    off_set = off_ocg_set(pdf)
    removed = 0
    for page in pdf.pages:
        found = analyze_page(pdf, page, off_set)
        targets = {run.index for run in found["runs"] if run.kind in kinds}
        if targets:
            removed += remove_runs(pdf, page, targets)
    return removed


def _remove_hidden_layers(pdf) -> int:
    from engine.sanitize_content import drop_optional_content_groups, remove_hidden_layer_content

    off_set = off_ocg_set(pdf)
    if not off_set:
        return 0
    remove_hidden_layer_content(pdf, off_set)
    return drop_optional_content_groups(pdf, off_set)


def _remove_thumbnails(pdf) -> int:
    removed = 0
    for page in pdf.pages:
        if "/Thumb" in page.obj:
            del page.obj["/Thumb"]
            removed += 1
    return removed


def _remove_attached_structure(pdf) -> int:
    removed = 0
    for key in ("/StructTreeRoot", "/Lang"):
        if key in pdf.Root:
            del pdf.Root[key]
            removed += 1
    threads = pdf.Root.get("/Threads")
    if isinstance(threads, pikepdf.Array):
        removed += len(threads)
        del pdf.Root["/Threads"]
    if "/MarkInfo" in pdf.Root:
        del pdf.Root["/MarkInfo"]
    for page in pdf.pages:
        if "/StructParents" in page.obj:
            del page.obj["/StructParents"]
        annots = page.obj.get("/Annots")
        if not isinstance(annots, pikepdf.Array):
            continue
        for annot in annots:
            if isinstance(annot, pikepdf.Dictionary) and "/StructParent" in annot:
                del annot["/StructParent"]
    return removed


# One remover per category, keyed by the id the audit reports. A category with
# no entry here is one whose removal does not exist, and looking it up fails
# rather than reporting a removal that never happened.
REMOVERS = {
    "metadata": lambda pdf, audit, options: _remove_metadata(pdf),
    "embedded_files": lambda pdf, audit, options: _remove_embedded_files(pdf),
    "bookmarks": lambda pdf, audit, options: _remove_bookmarks(pdf),
    "comments": lambda pdf, audit, options: _remove_comments(pdf),
    "form_fields": lambda pdf, audit, options: _remove_form_fields(
        pdf, options["form_fields_mode"]
    ),
    "javascript": lambda pdf, audit, options: _remove_javascript(pdf),
    "hidden_layers": lambda pdf, audit, options: _remove_hidden_layers(pdf),
    "hidden_text": lambda pdf, audit, options: _remove_hidden_text(
        pdf, options["hidden_text_ocr"]
    ),
    "links_and_actions": lambda pdf, audit, options: _remove_links_and_actions(pdf),
    "thumbnails": lambda pdf, audit, options: _remove_thumbnails(pdf),
    "attached_structure": lambda pdf, audit, options: _remove_attached_structure(pdf),
}

# Every category a selection may name: those with a remover, plus the two the
# full save clears on its own.
REMOVERS_OR_FREE = frozenset(REMOVERS) | FREE_FROM_SAVE


# ── the sanitize door ─────────────────────────────────────────────────────


def _selection(categories, all_removable: bool = False) -> list:
    if all_removable and not categories:
        # Everything except the categories that cost the document something.
        # A convenience that silently destroyed an accessibility tree would be
        # the same defect as a surface that pre-checked it.
        return [
            cid
            for cid in CATEGORY_IDS
            if cid not in UNREMOVABLE and cid not in COSTLY and cid in REMOVERS_OR_FREE
        ]
    if not categories:
        raise ValueError(
            "Choose at least one category to remove — sanitize never removes "
            "everything by default."
        )
    chosen = []
    for entry in categories:
        name = str(entry)
        if name not in CATEGORY_IDS:
            raise ValueError(
                f"Unknown category {name!r}. The categories are: {', '.join(CATEGORY_IDS)}."
            )
        if name in UNREMOVABLE:
            raise ValueError(
                f"{name} is reported and never removed — take it out of the selection."
            )
        if name not in chosen:
            chosen.append(name)
    return chosen


def _refuse_unreadable(audit: dict) -> None:
    """A sweep whose purpose is to say what is in a file may not pass silently
    over a structure it failed to parse. The two messages are separate rather
    than one message with an optional fragment: adjacent placeholders cannot be
    told apart when the refusal is matched back to its catalog entry."""
    for entry in audit["unreadable"]:
        if entry.get("page"):
            raise ValueError(
                f"The audit could not read {entry['category']} on page {entry['page']}, "
                f"so this document cannot be sanitized: {entry['reason']}"
            )
        raise ValueError(
            f"The audit could not read {entry['category']}, so this document cannot "
            f"be sanitized: {entry['reason']}"
        )


def _refuse_residue(written, chosen: list, hidden_text_ocr: bool) -> None:
    """Audit the written file and refuse when a selected category is still in
    it or could not be read there.

    The two categories a full save clears are not re-checked: the save itself
    is what removes them, and the revision count is a marker search that the
    bytes of an uncompressed stream could satisfy."""
    after = audit_hidden_information(str(written), deep_text="hidden_text" in chosen)
    rows = {row["id"]: row for row in after["categories"]}
    unreadable = {entry["category"] for entry in after["unreadable"]}
    kinds = set(REMOVABLE_TEXT_KINDS) | ({OCR_TEXT_KIND} if hidden_text_ocr else set())
    for category in chosen:
        if category in FREE_FROM_SAVE:
            continue
        row = rows.get(category, {})
        if category == "hidden_text":
            # Partial coverage, and a recognition layer nobody asked for, are
            # left on purpose and are not residue.
            remaining = sum(n for kind, n in row.get("by_kind", {}).items() if kind in kinds)
        else:
            remaining = row.get("count", 0)
        if remaining or category in unreadable or row.get("unreadable"):
            raise ValueError(
                f"Sanitizing did not remove all {category} from this document, "
                "so the result was not saved."
            )


def sanitize_pdf(
    file: str,
    output: str,
    categories: list | None = None,
    form_fields_mode: str = "remove",
    hidden_text_ocr: bool = False,
    all_removable: bool = False,
) -> dict:
    """Remove exactly the selected categories and write the result.

    Scope is the whole document. Sanitize is a document-level guarantee, and a
    per-page sweep would produce a file the user believes is clean and is not.

    The save is an ordinary FULL save, never an incremental append: collapsing
    prior revisions is what removes content the newest revision deleted, and an
    append would add a revision instead of dropping one. On a signed document
    that invalidates the signatures, which is why the surfaces warn first.

    Args:
        file: Input PDF path.
        output: Output PDF path (may equal `file`).
        categories: The category ids to remove. Never defaulted.
        form_fields_mode: "remove" drops the fields outright; "flatten" bakes
            their appearances into the page first, keeping the look.
        hidden_text_ocr: Also remove invisible text that is a recognition
            layer. Off by default: removing it makes a scan unsearchable.
        all_removable: Select every category except the ones that cost the
            document something. Those are named explicitly or not at all.
    """
    chosen = _selection(categories, all_removable)
    if form_fields_mode not in ("remove", "flatten"):
        raise ValueError("form_fields_mode must be 'remove' or 'flatten'.")

    before = audit_hidden_information(file)
    _refuse_unreadable(before)
    counts = {row["id"]: row["count"] for row in before["categories"]}
    fields_row = next(r for r in before["categories"] if r["id"] == "form_fields")
    if "form_fields" in chosen and fields_row.get("xfa"):
        raise ValueError(
            "This document contains an XML form (XFA). Removing its fields would leave "
            "the XFA packet describing a form the document no longer has, so form_fields "
            "cannot be sanitized here. Flatten the form with another tool first."
        )

    output_path = Path(output)
    removed = {cid: 0 for cid in CATEGORY_IDS}

    options = {"form_fields_mode": form_fields_mode, "hidden_text_ocr": bool(hidden_text_ocr)}
    with open_pdf(file) as pdf:
        from engine.incremental import signature_policy_of_pdf
        from engine.docmdp import refuse_unreadable_policy
        if signature_policy_of_pdf(pdf).get("error"):
            refuse_unreadable_policy()
        # Report order is also apply order, and two pairs depend on it: hidden
        # layers are dropped before hidden text is re-analyzed, so the layer's
        # words are not looked for twice, and a flatten stamps its appearances
        # into the page before that analysis reads it.
        for category in sorted(chosen, key=CATEGORY_IDS.index):
            if category in FREE_FROM_SAVE:
                removed[category] = counts[category]
                continue
            removed[category] = REMOVERS[category](pdf, before, options)

        # Every output is staged and audited again before it lands: a report
        # that says a category is gone is checked against the written file,
        # and a file that still holds it never replaces anything. The audit
        # runs while the source is still open, because a staged copy of a
        # password-opened document borrows its credential only until then.
        # The Pdf is closed inside the block: the destination cannot be
        # replaced while it is held open.
        with staged_write(output_path) as staged:
            save_pdf(pdf, staged)
            _refuse_residue(staged, chosen, bool(hidden_text_ocr))
            pdf.close()

    return {
        "output": str(output_path),
        "selected": chosen,
        "form_fields_mode": form_fields_mode,
        "hidden_text_ocr": bool(hidden_text_ocr),
        "categories": [
            {"id": cid, "removed": removed[cid], "selected": cid in chosen}
            for cid in CATEGORY_IDS
        ],
        "signatures_invalidated": before["signatures"]["count"] > 0,
    }
