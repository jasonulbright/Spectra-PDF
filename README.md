# Spectra PDF

[![CI](https://github.com/jasonulbright/Spectra-PDF/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/jasonulbright/Spectra-PDF/actions/workflows/ci.yml)
[![Release workflow](https://img.shields.io/github/actions/workflow/status/jasonulbright/Spectra-PDF/release.yml?label=release%20workflow)](https://github.com/jasonulbright/Spectra-PDF/actions/workflows/release.yml)
[![Release recovery](https://img.shields.io/github/actions/workflow/status/jasonulbright/Spectra-PDF/release-redo.yml?label=release%20recovery)](https://github.com/jasonulbright/Spectra-PDF/actions/workflows/release-redo.yml)
[![Latest release](https://img.shields.io/github/v/release/jasonulbright/Spectra-PDF?label=release)](https://github.com/jasonulbright/Spectra-PDF/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/jasonulbright/Spectra-PDF/total?label=downloads)](https://github.com/jasonulbright/Spectra-PDF/releases)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-0078D4)](#requirements)
[![License](https://img.shields.io/github/license/jasonulbright/Spectra-PDF)](LICENSE)

A modern, open-source PDF workbench for Windows and Linux. Tauri v2 + React, with an embedded Python engine. No ads, no telemetry, no upsells. On Windows it ships as an installer or as a portable zip you extract and run, with a WebView2 prerequisite (ships with Windows 10/11). On x86-64 Linux it ships as an AppImage, a `.deb` and an `.rpm`, with a WebKitGTK 4.1 prerequisite (the `.deb` and `.rpm` install it). The Windows installer and the portable zip include Ghostscript; the `.deb` and the `.rpm` install the distribution's Ghostscript package; the AppImage carries its own.

The app goes to the network on its own for updates only. By default it checks for a new release when it starts. On Windows it also downloads the release and verifies its signature. You can turn off the check and the automatic install separately, and an administrator can turn off both for the machine. Every other network action is one you start and confirm: opening a document from a web address, capturing a web page, submitting a form through its own Submit button behind a consent dialog, and signing through a signing service you configure. Everything else — OCR, spell check, signature trust, export, print production — runs entirely on your machine.

![Spectra PDF](docs/images/screenshot_dark_clean.png)

## What it is

A full-featured PDF workbench with a familiar user interface: a menu bar, customizable toolbar, and document tabs over a continuous reading view; a navigation pane on the left; twenty-six task-oriented tools that open in a resizable pane on the right — your document never leaves the screen; and a status bar carrying page, zoom, and any pending work. The keymap is verified against the industry-standard editor's published shortcut table, so your muscle memory just works. The interface, its messages and its saved reports are translated into 28 languages. Every whole-file operation also ships as a CLI subcommand with identical results.

New to the app? **Help > User Guide** opens a built-in guide with numbered steps for every task. The same text is in [docs/USER-GUIDE.md](docs/USER-GUIDE.md).

![The built-in User Guide, open on the redaction chapter](docs/images/shot_user_guide.png)

### Reading & navigating
- **Reading view** — continuous, virtualized scroll; smooth with 1,000-page documents. Real text selection and copy (select text to highlight, underline, strike out, or link it), zoom presets (`Ctrl+0/1/2`), go-to-page (`Ctrl+Shift+N`), Rotate View (`Ctrl+Shift+Plus/Minus` — the page turns, the file doesn't), Hand/Select with Space as a temporary hand, marquee zoom, two-page spreads with a cover option, Reading Mode (`Ctrl+H`), and full-screen Presentation (`F5`). Rulers, a grid, draggable guides and snapping are there when you are placing something precisely. With the Select tool, a document's links can be clicked or tabbed to: a page or named destination in the same document jumps there; a web address (http, https or mailto only) is shown in full and opens in your browser or is copied, as you choose; a linked PDF opens in this app after you confirm
- **A workbench that never hides your document** — tools open in a resizable side pane beside the page (toggle it from the toolbar or `Shift+F4`; it narrows to an index of tool names and widens for the tool you pick), a status bar carries page/zoom/view controls and any pending work, every open file is a tab, and the toolbar is customizable (per-button show/hide). A context-sensitive Properties Bar (`Ctrl+E`) shows the selected annotation's details

![Tool pane and Properties Bar open beside a document that stays fully visible](docs/images/shot_workbench.png)
- **Organize view** — every open file as a strip of live page thumbnails; drag pages within and across documents, multi-select, whole-document merge, drop files to import their pages at that spot. All of it staged in memory, committed atomically, undoable
- **A second window** (Window ▸ New Window, or Move to New Window) — a second workspace, for a second screen. A document is owned by one window at a time: opening it in another is refused by name, with an offer to bring the window that holds it to the front. Each window keeps its own tabs, undo history and view; closing one closes only its own documents

![A document held by another window, its reopening refused by name with an offer to show that window](docs/images/shot_second_window.png)
- **Navigation pane** (`F4`) — Pages (thumbnails with drag-reorder), Bookmarks (with editing), Articles, Attachments, Layers, Tags, Search, Signatures
- **Find & Search** — a universal search box in the toolbar that answers with both **tools and document text** in one list (type a tool's name to launch it, or a phrase to jump to the page), plus floating find (`Ctrl+F`, `F3`/`Ctrl+G` stepping) and a workspace-wide Search panel (`Ctrl+Shift+F`) with regex, case and whole-word modes and an on-disk scope. Scanned pages become searchable (and selectable) via OCR — and a page with no text layer at all can still be selected and highlighted as text: the first selection gesture recognizes that page's words locally, in memory, without changing the file, in the document's own declared language or one you pick in Settings (a preference turns it off; writing a real text layer stays the explicit Scan & OCR feature)

![One search box answering a query with both tool hits and document text hits](docs/images/shot_find_search.png)
- **Read Out Loud** (View ▸ Read Out Loud, `Ctrl+Shift+V`) — speaks the page or reads to the end of the document with the voices installed on your computer, highlighting the paragraph, sentence and word as it goes; a tagged document is read in the order its author declared, and page furniture is skipped

![Read Out Loud speaking a tagged page, highlighting the paragraph, sentence and word](docs/images/shot_read_aloud.png)
- **Batch OCR** (Tools ▸ Batch OCR Folder…) — point it at a folder and get a mirrored copy of the whole tree with every scanned PDF made searchable; already-searchable files copy through unchanged and problem files are reported. Your originals stay untouched unless you pick the explicit replace-in-place mode, which stages each result beside the original, verifies it reads back, and only then swaps it over. Fully offline, like all OCR here

![Batch OCR mirroring a folder tree, reporting every file's outcome including one it could not read](docs/images/shot_batch_ocr.png)

![Organize view](docs/images/screenshot_organize.png)

### The twenty-six tools

- **Organize Pages** — reorder, rotate, delete, split, extract — and merge pages between open files by dragging

![Organize view with several pages multi-selected for reorder](docs/images/shot_organize_select.png)
- **Comment** — highlights, sticky notes, text boxes, callouts, freehand ink with an eraser, a **freehand highlighter** that marks any part of a page — scans and images included — with a translucent stroke that blends like a real marker in every viewer, shapes (rectangle, ellipse, line, arrow, polygon, polyline, cloud) and stamps, with notes and recoloring on each; existing PDF annotations import as editable; one list of every comment in the document — jump to it, edit its note, recolor or delete it, or clear them all. Comments export and import as XFDF, carrying reply threads and groups. Each tool has a lock: locked, it stays armed after every placement, so marking a hundred places costs one click

![Comment tool: highlight, ink, text box and shape markup with the comment list](docs/images/shot_comment.png)

![Freehand highlighter marking words on a scanned page](docs/images/shot_scan_highlight.png)
- **Comment summary** (from the Comment panel, or `comments-summary`) — writes a printable PDF of the comments: comments on their own, or the pages with their comments beside them, beneath them, or on their own sheets. Connector lines join each entry to the place it marks. Filter by author, type, review state, page range or "has text"; sort by page, author, date or type. Every summary ends with a reconciliation — how many comments the document holds, how many were written, filtered, or could not be modeled
- **Edit** — select an image, a paragraph, or a line of text on the page: move, resize, rotate, crop, dim, replace, extract or delete images and place new ones; rewrite text in place in the document's own font with live validation, kerned like a typesetter; edit whole paragraphs with true rewrap, split and merge, restyle size, color, family, bold and italic — plus real OpenType small caps and stylistic alternates — for a whole paragraph or a selected range; move, resize, recolor, re-width or delete drawn vector shapes, even inside groups; add brand-new text boxes. Right-to-left scripts — Arabic, Hebrew, Persian, Urdu — reflow and author like any other, with cursive letters joined correctly; Chinese, Japanese and Korean too, including **vertical text** that reads down the box and fills its columns across (Japanese and Chinese right to left, Mongolian left to right), with an upright horizontal block for a year or a page number. Vertical text is set in the bundled vertical face, and the controls that cannot apply to a column — small caps, stylistic alternates, box rotation — say so rather than doing nothing. **Spell check** underlines unrecognized words as you type and checks the whole document — page text, comments and form field values — against 36 bundled dictionaries that work with no connection — Finnish among them, whose words are generated rather than listed and so are checked by a bundled morphological analyzer — with your own added words honored everywhere

![Edit tool rewriting a line of text in the document's own font](docs/images/shot_edit_text.png)
- **Fill & Sign** — AcroForm fill on the page, including forms that **calculate**: a field's total updates as you type, and a field's display format (number, currency, percentage, date, time, postcode, telephone, or a mask of your own) shows on the page while the file stores the plain value. Field actions run — go to a page, reset the form, show or hide fields, import form data, build a submission — and an action this app does not perform is named rather than half-simulated. **Submitting** a form actually sends it, but only after a consent dialog shows the full destination and the exact values that will go: one click sends, Cancel sends nothing, a plain unencrypted destination is called out, a redirect elsewhere aborts with both addresses named, and nothing received is ever executed. **Field scripts** — the custom calculations, validations and formats a form's author wrote — run only if you turn on the "Run field scripts" preference (off by default, and an enterprise policy key can forbid it machine-wide). They run in an isolated interpreter with no network, no file system and nothing outside the form; anything beyond that surface does nothing and is named in the Forms panel, a script that hangs is stopped and reported, and headless runs never execute one. **Static XML (XFA) forms** fill and save correctly, writing both the standard fields and the form's XML data so the result reads the same everywhere; a dynamic XML form opens read-only and says so by name rather than producing a wrong result. Digital signatures: verify against your own trust anchors, the Windows certificate store, or downloadable trust lists from multiple sources (each off until you turn it on, each a snapshot read offline — nothing is fetched while you work), with per-authority restrictions honored, so a timestamp-only authority can never vouch for a signer; sign with PFX/PEM, a PKCS#11 hardware token, a certificate in the Windows store (the key never leaves Windows), or a signing service you configure, where the key stays at the service, the app never sees a PIN or password, only the document's digest is ever sent, and what comes back is verified against the credential's own certificate before anything is written. All of it works with PAdES baseline-through-LTA profiles, timestamping, sign-into-field, certification signatures, field locking, and counter-signing. A visible stamp can carry a logo or background image, the text lines you choose (name, date, reason, location, or your own), a text-beside or text-over layout, and a **personal signature** as its face, with a live preview drawn by the same code that writes the real one. **Personal Signatures** is its own manager: draw one with the pointer, type a name in one of three bundled handwriting styles, or import a photographed signature with optional white-background removal. Place one on any page — drawn signatures land as vector ink, typed ones embed their font — and they undo like every other edit. They are stored on this computer only and are written into a document only when you place them

![Fill & Sign completing a form whose total field calculates as you type](docs/images/shot_forms_fill.png)

![Signatures panel reporting a digital signature as cryptographically valid](docs/images/shot_signing.png)
- **Prepare Form** — detect the fields on a flat form and review them before they are created, or draw new fields on the page; set each field's format, accepted range, default value, character limit, comb layout, calculation (sum, product, average, min, max, or an arithmetic expression over field names) and actions. Calculations are ordered so every total runs after the fields it reads, and a circular or unknown reference is refused by naming the chain that proves it. A field carrying its own script is listed with its trigger, whether or not you have allowed scripts to run. View and edit the document's JavaScript. Adding fields to an XML form document is refused by name rather than quietly discarding the form's XML layer

![Prepare Form reviewing detected fields on a flat form before creating them](docs/images/shot_prepare_form.png)
- **Redact** — mark by hand (drag over text and each selected line gets one tidy box; draw a box over a picture or a scan), or search every occurrence of a term, a word list or a built-in pattern (phone, email, card number, SSN, date, IBAN, NHS number, SIN, URL) and mark them all; applying strips the content from the file, not just from view. **Remove Hidden Information** audits what a document carries — metadata, embedded files, bookmarks, comments, form fields, JavaScript, hidden layers, invisible text, prior revisions, unreferenced objects, links and actions, thumbnails, structure — and removes the categories you name. A folder-wide search-and-redact is under Tools

![Redact tool: dragging over text marks each selected line with one box as tall as the line](docs/images/shot_redact_text.png)

![Search & Redact marking every occurrence of a term across the document](docs/images/shot_search_redact.png)
- **Measure** — distance, perimeter, and area on the page, with a real-world scale ratio ("1 in = 2 ft") you can calibrate against a known length; finished measurements stay on the page as markups you can delete like any comment

![Measure tool reading a distance on a scaled floor plan](docs/images/shot_measure.png)
- **Count & Takeoff** — count items on a drawing by group, read the tallies, place a legend on the page, or export the takeoff as CSV

![Count & Takeoff tallying door symbols on a drawing by group](docs/images/shot_takeoff.png)
- **Guided Actions** — save sequences of steps and run them on a document with one click. The steps are create a PDF, one PDF per folder, compress, optimize, grayscale, PDF/A, bring up to a print profile, header/footer, watermark, strip metadata, remove hidden information, search & redact, OCR, enhance scans, links from web addresses, bookmarks from structure, prepare forms, export to a document format, export pages as images, and encrypt to a new file. Steps built on a marked feature carry that requirement, and a saved action naming one reports it when the plan is built rather than part-way through a run. Any setting can be asked for at run time — passwords always are, and are never stored

![Guided Actions editor assembling a saved sequence of steps](docs/images/shot_guided_actions.png)
- **Scan & OCR** — acquire pages straight from a scanner (flatbed, feeder or duplex), deskew, despeckle, whiten and re-orient them, then make them searchable in 47 languages, fully offline.

![Scan & OCR panel measuring a scanned page before making it searchable](docs/images/shot_ocr.png)
- **Recognize music** — Recognize printed music to MusicXML (requires Audiveris, installed separately).
- **Compare** — text and visual diff.

![Compare Files showing a text diff between two revisions of a document](docs/images/shot_compare.png)
- **Protect** — AES-256 encrypt/decrypt with owner-permission controls, and certificate encryption to named recipients (no shared password)

![Protect tool setting encryption passwords and reader permissions](docs/images/shot_protect.png)
- **Optimize** — compress, grayscale, linearize, PDF/A, PDF version, and **MRC** for scans: the page separates into a text stencil, an ink color and a paper background, so the type stays at the scan's own resolution while the background compresses hard. Three presets, and an option to recognize each compressed page and revert any whose text did not survive

![Optimize auditing where a document's bytes go, by category](docs/images/shot_optimize.png)
- **Repair** — three tiers, up to per-page salvage
- **Watermark** — text, an image, or a page of another PDF stamped as vector artwork

![Watermark tool placing a text watermark behind page content](docs/images/shot_watermark.png)
- **Header & Footer** — six positions, page-number and auto-incrementing Bates tokens

![Header & Footer tool with its six positions and Bates numbering](docs/images/shot_headerfooter.png)
- **Crop & Page Boxes** — crop/bleed/trim/art, and **Remove white margins** crops each page to its own content (a scan is measured from its ink), measured first and applied second

![Crop & Page Boxes with a crop rectangle drawn on the page](docs/images/shot_crop.png)
- **Snapshot** — drag a rectangle over any part of a page and that region goes to the clipboard as a picture, at a fixed resolution, or saves as a PNG
- **Page Labels** — front matter as i, ii, iii; prefixed appendices, and the page box navigates by them

![Page Labels numbering front matter independently of page order](docs/images/shot_pagelabels.png)
- **Attachments** — embed, extract, remove

![Attachments panel listing a file embedded in the document](docs/images/shot_attachments.png)
- **Portfolio** — open a portfolio and work its files; create one from any files on disk, or convert the open document; add, open, save out, update, and remove member files
- **Layers** — show/hide optional content. Layers declared as **processing steps** (cutting, creasing, varnish, white, and the rest) are recognized and labeled, and a malformed declaration is called out rather than passed over

![Layers panel toggling optional content, including processing steps](docs/images/shot_layers.png)
- **Accessibility** — 56 checks across seven areas (Document, Page Content, Forms, Alternate Text, Tables, Lists, Headings), each sourced to a clause of the accessibility standard itself, with color contrast measured against what is actually painted under each line of text. A check with nothing to check reports "not applicable" rather than a pass; a check that could not read part of the document says so rather than claiming one; a check no machine can settle asks for review. A judgment that genuinely cannot be settled from the file alone — artifact versus content, semantic appropriateness, reading order — is reported for review with its evidence rather than guessed either way. Clicking a finding takes you to it. Twenty-one of the checks repair from the report — sixteen need nothing from you, and the rest need one value only you can supply (the document's language and title, a field's description, a figure's alternate text, a table's summary, and whether a run of untagged content is content or decoration), and **nothing is ever invented for you**. The report exports as a web page or plain text, and states in its own footer that it is not a conformance certificate. Structure-tag editor and reading-order panel included; an untagged document can be tagged heuristically as a starting point

![Accessibility Check reporting its 56 checks over a document](docs/images/shot_accessibility.png)
- **Print Production** — **Output Preview** rasters the page through the separation device: individual plates, overprint, ink density, a total-ink alarm, and a **soft proof** through a named press profile — the document's own output intent, a bundled press profile, or an ICC file you pick. Simulate Paper White shows the paper's tint instead of screen white (and forces Simulate Black Ink, since it already holds black at its own value). A profile the preview cannot use is named and the page stays unproofed. Processing-steps content is left out of the composite, the plates and the total-ink figure by default — the excluded inks are named — and a toggle brings it back when you want it. The **object inspector** reads a point you click: what is painted there, its color space, its ink values taken from the plates, and a placed image's effective resolution at the size it appears — stacked objects are listed topmost first, and bare paper says so. Also ink manager, printer marks, hairline finding and fixing, transparency flattener with preview, outline conversion, in-RIP trap presets, DSC PostScript export, color conversion to CMYK, and **preflight**: 38 checks across seven categories measured against one of nine shipped profiles (sheetfed offset, heatset web, newsprint, digital, large format, PDF/X-1a, PDF/X-3, PDF/X-4, office), with 20 repairs offered on the rows that need them and run in a fixed order. Profiles can be duplicated, edited, exported and imported; editing a shipped one saves a copy. A profile can require processing-steps declarations or flag a step set to print. Where a check could not read part of the document it reports that separately rather than passing. Conversion and preflight results state what the saved file actually declares, read back from the file itself, and say by name where a report does not verify a standard's full requirements

![Output Preview separating a press sheet into plates with an ink density readout](docs/images/shot_output_preview.png)

![The object inspector naming what is painted under a clicked point, with its color space and ink values](docs/images/shot_object_inspector.png)
- **Links** — draw a link region anywhere on a page, or create one from selected text or from every web and email address in the text. Target it at a page in this document (at a view you choose), a named destination the document declares, another file and a page inside it, or a web address. Style its border — width, solid/dashed/underlined, color — and its click effect. Links are invisible by default. While reading, a web address a link names is shown in full and opened in your browser only when you choose to. A PDF a link names opens in this app once you confirm; any other file, or one on a network share, is named and never run, and a link to a program is reported by name and never written

![Links tool creating link regions from the web addresses in the text](docs/images/shot_links.png)
- **Export** — text extraction, and export to Word, RTF, ODT, HTML, XHTML, plain text, **spreadsheet (.xlsx)** and **presentation (.pptx)**; page images as PNG/JPEG/TIFF. Detected tables can be reviewed on the page before they become a spreadsheet

![Export tool extracting text and reviewing detected tables](docs/images/shot_export.png)

![Tools](docs/images/screenshot_tools.png)

### Documents & files
- **Create PDF** (File ▸ Create) — from files on disk (images, Office and text documents, HTML, PDFs, and PostScript), from a blank page, **from the clipboard** (a picture at its own resolution, formatted text with its tables and colors, or plain text), **from a web page**, or **from a scanner**. Sources are one list you can reorder and combine

![Create PDF combining an image, documents and a blank page in one reorderable source list](docs/images/shot_create_pdf.png)
- **Open from web address** (File ▸ Open from web address) — type or paste a URL and the document downloads and opens like any file. Saving one always asks where; it never silently overwrites. A recent entry from the web reopens the dialog pre-filled rather than re-downloading behind your back, and nothing inside a document can start a download by itself
- **Web capture** — a capture window opens where you can watch the page load; nothing is fetched in the background and closing the window cancels the run. The dialog states the site and the page limit before it loads anything. Capture the page alone or follow its links one or two levels deep, on the same site only; reaching your limit is reported rather than looking complete. Each captured page becomes a bookmark named after the page's own title

![The web capture dialog naming the site and the page limit before anything is fetched](docs/images/shot_web_capture.png)
- **Print** (`Ctrl+P`) — printer picker, page range, copies, fit/actual/custom scale, duplex, paper, orientation, color, odd/even, reverse, collation, comments-and-forms handling, and N-up, booklet or poster layouts, to any Windows printer
- **A virtual printer** — optionally install a "Spectra PDF" printer that appears in every application's print dialog; printing to it lands the pages here as a fresh PDF. Each Windows account gets its own printer, which only that account can print to. It uses an in-box Windows driver, ships no driver of its own and installs no service. Windows holds each job in the printer's queue, which shows as paused, and the app reads its own jobs from there; nothing listens on a network port. Jobs are received only while the app is running; a job printed while it is closed waits in the queue. Installing or removing it needs one visible administrator prompt, because printers are machine-wide objects
- **Create PDF from PostScript** — convert `.ps`/`.eps` to PDF with quality presets (Smallest / eBook / Print / Press), the classic distilling job
- **Watched folders** (Tools ▸ Watched Folders…) — drop a PDF into an intake folder and a saved guided action runs over it: results mirror into a destination and the original files into a processed folder. Polling, with a file counted as arrived only once its size holds steady across two ticks, so a half-copied file never triggers a run
- **Scheduled batch runs** (Tools ▸ Scheduled Batch Runs…) — create, list, enable, disable, run now and delete. Windows Task Scheduler runs them, so a schedule survives logoff and reboot without this app needing to be open
- **Folder tools** — Batch OCR, Export a Folder, Preflight a Folder, Search & Redact a Folder, Prepare Forms in a Folder, One PDF per Folder. Each reads by path and writes into a mirror tree; none of them touches your open documents
- **Email** (File ▸ Email…) — hand the current document to your mail client as an attachment
- **Document Properties** (`Ctrl+D`), categorized **Preferences** (`Ctrl+K`)
- Insert pages from a file (`Ctrl+Shift+I`) or blank (`Ctrl+Shift+T`), delete (`Ctrl+Shift+D`), rotate (`Ctrl+Shift+R`), split, extract
- `.pdfx` support — [Alexandros Gounis's open format](https://github.com/AlexandrosGounis/pdfx): several documents saved as one ordinary, fully-compatible PDF that reopens as separate strips. (Unrelated to PDF/X, the print-exchange standard, which is under Print Production.)
- Multi-level undo/redo across staged page edits and applied operations; one file is one document no matter how its path is spelled
- **Signed documents edit by incremental append** where the change allows it: annotating, filling and adding pages land as the original bytes verbatim plus one revision, so existing signatures keep verifying. A change that goes further falls back to an ordinary rewrite, and says so before it does

### Desktop citizenship
On Linux: an **AppImage** (the portable form), a `.deb` and an `.rpm`, each with a desktop entry that opens PDF files. On Windows: an NSIS installer with silent modes and enterprise policy — or a **portable zip**: extract and run, with settings, dictionaries, session state and logs kept beside the app instead of in the user profile (its first run presents the bundled color-profile license, and declining leaves everything working except the profile-dependent features, each disabled by name). File associations, Explorer context menu, system tray, start-with-Windows, automatic updates on Windows (the check and the install can each be turned off; on Linux the app shows a notification only), light/dark/high-contrast/system themes carrying the Windows accent + Mica, 28 interface languages, WCAG 2.1 AA (an axe-core audit of every surface in all three themes runs in the test battery, alongside a keyboard-operability suite and a theme-consistency audit), full keyboard navigation (single-key tool accelerators available, off by default).

## Command Line

When invoked with a subcommand, Spectra PDF runs headless — no window, same engine. `spectrapdf --help` lists every subcommand and `spectrapdf <subcommand> --help` its options; `spectrapdf.exe /?` opens a short summary dialog for people who reached it from Explorer.

The examples below show one form of each subcommand; most carry more options than are shown.

```bash
# Compress — quality presets, or MRC for scanned paper
spectrapdf compress input.pdf -o compressed.pdf --quality ebook
spectrapdf compress scan.pdf -o small.pdf --quality mrc --mrc-preset balanced --mrc-verify-text

# Merge / split / rotate / delete
spectrapdf merge a.pdf b.pdf c.pdf -o merged.pdf
spectrapdf split input.pdf -o output_dir/ --ranges "1-3,5-7"
spectrapdf split manual.pdf -o chapters/ --mode bookmarks   # also: --mode every-n --every-n 10
spectrapdf split big.pdf -o parts/ --mode size --max-mb 5
spectrapdf rotate input.pdf -o rotated.pdf --angle 90 --pages 1,3,5
spectrapdf delete input.pdf -o trimmed.pdf --pages 3,7

# Create a PDF from any accepted source: images, Office/text/HTML, PostScript, PDFs
spectrapdf create-pdf scan.jpg notes.docx cover.pdf -o combined.pdf --page-size a4
spectrapdf create-pdf-folders C:\jobs\ -d C:\assembled\   # one PDF per folder of images

# Print — to any installed Windows printer
spectrapdf printers                       # list printers (JSON, with the default)
spectrapdf printers --capabilities "Brother HL-L2400D"   # papers/duplex/color as JSON
spectrapdf print input.pdf --printer "Brother HL-L2400D" --pages 1-3 --copies 2 --fit fit
# full option surface: --subset odd|even --reverse --no-collate --duplex long|short|simplex
#   --paper <id> --orientation portrait|landscape --color gray --comments document|stamps
#   --as-image --image-dpi 300 --layout nup|booklet|poster (each with its own flags; see --help)
spectrapdf print big-drawing.pdf --printer "Brother HL-L2400D" --layout poster --poster-scale 200 --poster-cut-marks

# Scanners
spectrapdf scanners                                       # list devices (JSON)
spectrapdf scanners --capabilities "<device id>"          # sources and settable properties
spectrapdf scan --device "<device id>" --dpi 300 --source feeder -o scanned.pdf

# Apply an edited copy's annotate/fill/add-page changes onto a SIGNED original
# as one incremental append — its signatures keep verifying
spectrapdf incremental-save signed.pdf edited-copy.pdf -o signed-updated.pdf

# Create PDF from PostScript/EPS (distill)
spectrapdf distill input.ps -o output.pdf --preset printer

# Encrypt / decrypt — by password, or to recipient certificates
spectrapdf encrypt input.pdf -o encrypted.pdf --password secret
spectrapdf decrypt encrypted.pdf -o decrypted.pdf --password secret
spectrapdf encrypt-certs input.pdf -o sealed.pdf --cert alice.cer --cert bob.cer --no-print
spectrapdf decrypt-cert sealed.pdf -o open.pdf --pfx alice.pfx --password pass

# PDF/A, optimize, grayscale, version
spectrapdf pdfa input.pdf -o archive.pdf --level 2b
spectrapdf audit-space input.pdf          # where the bytes went, by category (JSON)
spectrapdf optimize input.pdf -o optimized.pdf --linearize --strip-metadata --compress-streams
spectrapdf grayscale input.pdf -o grayscale.pdf
spectrapdf pdf-version input.pdf -o out.pdf --version 1.7

# Text, metadata, hidden information
spectrapdf extract-text input.pdf --pages 1,2,3
spectrapdf metadata input.pdf --title "New Title" -o updated.pdf
spectrapdf metadata input.pdf --strip -o stripped.pdf
spectrapdf audit input.pdf                                    # what the file carries (JSON)
spectrapdf sanitize input.pdf cleaned.pdf --all-removable     # remove named categories

# Forms — list fields (JSON), fill, reset, import/export form data, detect and create
spectrapdf forms input.pdf
spectrapdf forms input.pdf -o filled.pdf --set name=Ada --set subscribe=true --flatten
spectrapdf forms input.pdf -o reset.pdf --reset
spectrapdf forms input.pdf -o filled.pdf --import-data values.xfdf
spectrapdf forms input.pdf --export-data out.fdf --data-format fdf
spectrapdf detect-fields flat-form.pdf                        # where fields could go (JSON)
spectrapdf prepare-forms flat-form.pdf -o interactive.pdf --kinds text,checkbox

# Bookmarks and articles
spectrapdf outline input.pdf
spectrapdf outline input.pdf -o out.pdf --from-json bookmarks.json
spectrapdf outline-from-structure tagged.pdf -o out.pdf --levels 3
spectrapdf articles input.pdf                                 # article threads (JSON)

# Signatures
spectrapdf verify-signatures signed.pdf
spectrapdf verify-signatures signed.pdf --trust-root my-ca.pem
spectrapdf verify-signatures signed.pdf --system-trust --eutl-trust --msctl-trust
spectrapdf sign input.pdf -o signed.pdf --pfx signer.pfx --password pass
spectrapdf sign --list-store-certs                 # Windows certificate store (JSON)
spectrapdf sign input.pdf -o signed.pdf --store-cert <thumbprint>   # key stays in Windows
# Visible stamp: --stamp-image logo.png --stamp-fields name,date,reason
#   --stamp-layout beside --stamp-label "Approved"
# PAdES: --pades is a flag (B-B). Add --tsa-url for B-T, --embed-revocation for B-LT,
#   --lta for B-LTA. --certify and --lock are independent of the profile.
spectrapdf sign input.pdf -o signed.pdf --pfx signer.pfx --password pass \
  --pades --tsa-url http://timestamp.example/tsa --embed-revocation --lta
spectrapdf generate-signer -o me.pfx --cn "My Name" --password pass
# Remote signing service — only the digest is sent; the document stays here.
# Bring your own OAuth registration; no provider relationship ships with this app.
spectrapdf sign --csc-url https://signer.example --csc-client-id <id> --list-csc-credentials
spectrapdf sign input.pdf -o signed.pdf --csc-url https://signer.example \
  --csc-client-id <id> --csc-credential <credential-id>

# Compare, redact, watermark, repair tiers
spectrapdf compare a.pdf b.pdf
spectrapdf redact input.pdf -o redacted.pdf --page 1 --rect 100,100,300,150
spectrapdf search-regions input.pdf --query "Account" --pattern credit_card   # rectangles (JSON)
spectrapdf search-redact input.pdf -o redacted.pdf --pattern ssn --pattern email
spectrapdf search-redact input.pdf -o marked.pdf --query "DRAFT" --marks-only
spectrapdf watermark input.pdf -o marked.pdf --text "CONFIDENTIAL"
spectrapdf watermark input.pdf -o marked.pdf --image logo.png --position bottom-right --scale 0.4
spectrapdf repair broken.pdf -o repaired.pdf
spectrapdf rebuild broken.pdf -o rebuilt.pdf
spectrapdf recover broken.pdf -o recovered.pdf
spectrapdf check input.pdf

# OCR and scan cleanup
spectrapdf ocr-file scan.pdf -o searchable.pdf --language eng --enhance
spectrapdf enhance-scan scan.pdf -o clean.pdf          # deskew, despeckle, whiten, re-orient
spectrapdf enhance-scan scan.pdf --analyze             # what it would do (JSON)
spectrapdf batch-ocr C:\scans\ -d C:\searchable\ --lang eng+fra
spectrapdf autotag untagged.pdf -o tagged.pdf          # heuristic structure tree

# Export — Office/web formats, spreadsheets, slides, page images, whole folders
spectrapdf export input.pdf -o output.docx --format docx
spectrapdf export input.pdf -o tables.xlsx --format xlsx --sheet-per table
spectrapdf export input.pdf -o slides.pptx --format pptx --slide-size 16:9
spectrapdf export-folder C:\pdfs\ -d C:\word\ --format docx
spectrapdf export-images input.pdf -o page.png --format png --dpi 300 --pages 1-5

# Pages — headers/footers/Bates, page boxes, page-number labels
spectrapdf header-footer input.pdf -o numbered.pdf --bc "Page {page} of {pages}"
spectrapdf header-footer input.pdf -o stamped.pdf --br "BATES-{bates}" --bates-start 1000
spectrapdf page-box input.pdf -o cropped.pdf --box crop --top 36 --bottom 36 --left 36 --right 36
spectrapdf page-box input.pdf -o trimmed.pdf --auto --margin 9   # crop to each page's content
spectrapdf page-labels input.pdf -o labeled.pdf --range "1:r" --range "5:D"

# Comments — list, review, summarize, delete
spectrapdf comments-list input.pdf
spectrapdf comments-review input.pdf --sort author --state Accepted   # full review model (JSON)
spectrapdf comments-summary input.pdf -o summary.pdf --mode document_and_comments \
  --placement beside --sort page --author "R. Hale"
spectrapdf comments-delete-all input.pdf -o clean.pdf
spectrapdf xfdf-export input.pdf -o comments.xfdf   # annotations to XFDF
spectrapdf xfdf-import input.pdf --xfdf comments.xfdf -o annotated.pdf
spectrapdf count-summary plans.pdf -o takeoff.csv                # count marks → CSV takeoff

# Attachments, portfolios, layers, links
spectrapdf attach-list input.pdf
spectrapdf attach-add input.pdf -o out.pdf --source data.xlsx
spectrapdf attach-extract input.pdf --name data.xlsx -o data.xlsx
spectrapdf attach-remove input.pdf -o out.pdf --name data.xlsx
spectrapdf portfolio-info bundle.pdf
spectrapdf portfolio-create report.pdf data.xlsx -o bundle.pdf --title "Q2 pack"
spectrapdf portfolio-make report.pdf -o bundle.pdf
spectrapdf portfolio-update bundle.pdf -o out.pdf --name data.xlsx --source new.xlsx
spectrapdf layer-list plans.pdf
spectrapdf layer-set plans.pdf -o out.pdf --index 2          # hide layer 2
spectrapdf layer-set plans.pdf -o out.pdf --index 2 --show   # show it again
spectrapdf link-list input.pdf
spectrapdf link-add input.pdf -o out.pdf --page 1 --rect 100 700 300 715 --url https://example.com
spectrapdf link-set input.pdf -o out.pdf --page 1 --index 0 --url https://example.org
spectrapdf link-delete input.pdf -o out.pdf --page 1 --index 0
spectrapdf link-from-urls input.pdf -o linked.pdf

# Accessibility — check, repair, and edit the structure tags
spectrapdf accessibility input.pdf
spectrapdf accessibility input.pdf --category tables
# Only the repairs that need no authored value have a headless arm. Alt text, a
# table summary, a language and a field description are asked for in the app.
spectrapdf accessibility-fix input.pdf -o fixed.pdf --fix tagged --fix tab_order
spectrapdf tags-list input.pdf
spectrapdf tags-set input.pdf -o out.pdf --path 0,0 --type H1 --alt "Chart of quarterly totals"
spectrapdf tags-add input.pdf -o out.pdf --parent 0 --type P
spectrapdf tags-move input.pdf -o out.pdf --path 0,2 --direction up
spectrapdf tags-delete input.pdf -o out.pdf --path 0,2

# Print preflight — profiles, checks, repairs, and a folder sweep
spectrapdf preflight-profiles                                 # shipped profiles + check list
spectrapdf preflight input.pdf --profile sheetfed_offset
spectrapdf preflight input.pdf --profile-path house-rule.json
spectrapdf preflight-fix input.pdf -o press.pdf --profile pdfx_4 --fix embed_missing_fonts
spectrapdf preflight-sweep C:\intake\ -d C:\checked\ --fix --profile newsprint

# Print production — color conversion, marks, hairlines, transparency, trapping
spectrapdf convert-cmyk input.pdf -o cmyk.pdf --render-intent relative
spectrapdf convert-pdfx input.pdf -o press.pdf --version 4 --condition "FOGRA39" --identifier FOGRA39
spectrapdf printer-marks-list input.pdf                       # boxes, trim source, marks present
spectrapdf printer-marks input.pdf -o marked.pdf              # the page grows to hold them
spectrapdf printer-marks input.pdf -o marked.pdf --marks crop,registration --style japanese --weight 0.5
spectrapdf printer-marks-remove marked.pdf -o plain.pdf       # restores the recorded page boxes
spectrapdf hairlines-list input.pdf --threshold 0.25          # strokes too thin to print
spectrapdf hairlines-fix input.pdf -o thicker.pdf --threshold 0.25 --replacement 0.25
spectrapdf flatten-list input.pdf --balance 0.5               # what would rasterize, and where
spectrapdf flatten input.pdf -o flat.pdf --balance 0.5 --dpi 300
spectrapdf outlines-list input.pdf                            # what outlining would do, and refuse
spectrapdf trap-fields                                        # the in-RIP trapping vocabulary
spectrapdf trap-list input.pdf                                # presets carried + Trapped value
spectrapdf trap-assign input.pdf -o out.pdf --name "House" --first 1 --last 8 --trapped Unknown
spectrapdf export-postscript input.pdf -o out.ps --level 3

# Document-level JavaScript — read it, or replace the whole set
spectrapdf document-js-list input.pdf
spectrapdf document-js-set input.pdf -o out.pdf --from-json scripts.json
echo [] | spectrapdf document-js-set input.pdf -o clean.pdf --from-json -   # remove all

# Guided actions and batch — run a saved step sequence, or one op over a folder
spectrapdf run-action C:\intake\ -d C:\out\ --action house-rules.json
spectrapdf batch C:\pdfs\ -o C:\out\ compress --quality ebook
```

Results are JSON on stdout. Progress and errors go to stderr. Exit codes: 0 = success, 1 = operation error, 2 = bad args.

Two subcommands are deliberately more aggressive headlessly than in the app, because a command line has no review step: `search-redact` removes every hit it finds (pass `--marks-only` to write reviewable `/Redact` annotations instead), and `prepare-forms` creates every field it detects (narrow it with `--kinds`).

## Enterprise Deployment

```bash
# Silent install (per-machine, automatic updates disabled)
# /acceptEULA confirms acceptance of the bundled color-profile license.
"Spectra PDF_X.Y.Z_x64-setup.exe" /S /acceptEULA

# Silent uninstall (keeps user data for redeployment)
"C:\Program Files\Spectra PDF\uninstall.exe" /S

# Silent uninstall (removes all user data)
"C:\Program Files\Spectra PDF\uninstall.exe" /S /removeuserdata
```

A portable zip is published alongside the installer for deployments that cannot install: extract it to a share or a stick and run it, with all per-user state beside the app. It carries the same bundled runtimes and the same feature set.

On Windows, updates are automatic. The app checks for a new release when it starts and downloads it in the background. Before the app uses the download, it verifies the signature against a public key that is built into the app. The app installs the update when you exit it, or immediately when you select Restart now. An installed copy installs the update through a scheduled task that runs as SYSTEM. If the task is not available, Windows asks for administrator approval one time. A portable copy replaces its own files and goes back to the previous files if the new version does not start. Preferences has two settings: Check for updates automatically, and Install updates automatically. If you turn off the automatic install, the app shows an Install update button. `HKLM\SOFTWARE\Spectra PDF\DisableAutoUpdate = 1` turns off the check, the download and the install on the machine; the silent installer sets this value. On Linux, the app shows a notification for a new release and does not download it. The installer adds the File Explorer commands Convert to PDF and Combine into one PDF for all users. A portable copy adds them only when the user turns them on in Preferences. `HKLM\SOFTWARE\Spectra PDF\DisableExplorerMenu = 1` hides both commands on every copy. An upgrade keeps these policy values. On Linux the same policies live in `/etc/spectrapdf/policies.json`, a JSON object such as `{"DisableAutoUpdate": 1, "DisableFieldScripts": 1}`. The file and its folder must be owned by root and writable by no other account; otherwise the app ignores the file. Everything the app needs is inside the installer — the Python runtime, Ghostscript, the LibreOffice export runtime, the native OCR engine and its offline language data, the JBIG2 encoder, the edit fonts, the color profiles, and the spelling dictionaries — so there is no second deployment step and no machine needs its own copy of any of them. Third-party license notices are installed alongside the app and open from Settings ▸ Updates & Licenses. Interactive installation presents the bundled color-profile license and requires acceptance. Silent (`/S`) and passive (`/P`) deployment must include `/acceptEULA`; otherwise the installer exits with code 2 before copying the application. The installer's own `/?` dialog documents all switches.


Before an automatic installed update replaces files, setup checks the machine update policy and whether the exact target copy is still running. Other copies, including portable copies in other folders, can stay open. Release 176 and later defer a busy target or failed process check until the next update attempt. Shipped release 175 cannot read that deferral result if a new process starts in the narrow interval after its own check; in that case, it safely refuses to replace files but may require the user to click Install update to retry.

## Requirements

**End users**: WebView2 (included with Windows 10/11 via Edge). The interactive installer downloads the bootstrapper if missing.

**Linux end users**: x86-64. The `.deb` and the `.rpm` need glibc 2.35 or newer (Ubuntu 22.04 or newer, Debian 12 or newer, Fedora 36 or newer) and use the system WebKitGTK 4.1 and GTK 3. The AppImage carries its own C library, WebKitGTK and GTK and does not use the host's:

- The `.deb` and the `.rpm` install WebKitGTK 4.1 and GTK 3 as dependencies:

  ```bash
  sudo apt install ./spectrapdf_<version>_amd64.deb
  sudo dnf install ./spectrapdf-<version>-1.x86_64.rpm
  ```

- The AppImage needs nothing installed besides FUSE. It carries WebKitGTK, GTK, the C library, Ghostscript and the time zone database. Run `chmod +x spectrapdf_<version>_amd64.AppImage` and start the file. The AppImage uses FUSE 3 (`fusermount3`). Without FUSE, start it with `--appimage-extract-and-run`. It needs a writable `/tmp`.
- To verify any download, put it beside `SHA256SUMS.txt` from the same release and run `sha256sum -c SHA256SUMS.txt --ignore-missing`.
- The Ghostscript features listed below need Ghostscript 10.0 or newer. The AppImage carries a copy and uses it unless another Ghostscript is named in the settings or in `SPECTRAPDF_GS_PATH`. For the `.deb` and the `.rpm`, the `ghostscript` package of Debian 12 (10.0.0), Ubuntu 24.04 (10.02.1) and Fedora 38 or later (10.02.1 on Fedora 38) meets this. Ubuntu 22.04 (9.55.0), Debian 11 (9.53.3), Fedora 36 and Fedora 37 (9.56.1) ship older versions, which Spectra refuses. On those releases, download the Linux x86-64 build from the [official Ghostscript download page](https://ghostscript.com/releases/gsdnld.html) and set the `SPECTRAPDF_GS_PATH` environment variable to the full path of its program before you start Spectra.
- These features are Windows-only and have no entry in the Linux interface: signing with a certificate from the Windows certificate store, the File Explorer commands, and the translucent window backdrop with the Windows accent color. Scheduled actions need a systemd user session, and the tray icon needs a desktop that shows a tray.

These features use Ghostscript **10.0 or newer**: scan cleanup and OCR rendering (including batch OCR and the OCR arm of Find); scan-based automatic form detection; visual Compare; printing; PostScript/EPS input and distilling; compression, grayscale, PDF/A, MRC and repair tier 2; PDF/X and CMYK conversion; Output Preview, Ink Manager, soft proofing, raster preflight measurements and repairs, transparency flattening, trapping and object-inspector ink readings; page-image export; the rendered page graphics in slide export; and content-aware crop's fallback for an image the embedded decoder cannot read. The Windows installer and the portable zip include Ghostscript in Spectra's own install folder; nothing is installed system-wide and nothing is downloaded during installation. The `.deb` and the `.rpm` install the distribution's `ghostscript` package. A Ghostscript named in Preferences ▸ Engine or in `SPECTRAPDF_GS_PATH` is used instead of the included one. Features and sub-features outside that list do not use Ghostscript.

> **Code signing:** Official Windows release builds published on the [releases page](https://github.com/jasonulbright/Spectra-PDF/releases) are Authenticode code-signed. An installer you build locally with `npm run package:unsigned` is not signed.
>
> To verify the Linux `.rpm`, import its public key ([keys/spectrapdf-rpm-signing.pub.asc](keys/spectrapdf-rpm-signing.pub.asc)), then check the package:
>
> ```bash
> sudo rpm --import https://raw.githubusercontent.com/jasonulbright/Spectra-PDF/main/keys/spectrapdf-rpm-signing.pub.asc
> rpm -K spectrapdf-<version>-1.x86_64.rpm
> ```

**Developers**:

| Requirement | Version |
|-------------|---------|
| Node.js | The newest release of the major version in `.node-version` |
| Rust | Stable toolchain; packaging also needs the `aarch64-pc-windows-msvc` target (`rustup target add aarch64-pc-windows-msvc`) |
| Visual Studio C++ build tools | Packaging only: in the Visual Studio Installer, *MSVC C++ ARM64/ARM64EC build tools (Latest)* under *Desktop development with C++* supplies the ARM64 linker |
| Windows SDK | Packaging only: `makeappx.exe` packs the File Explorer command packages |
| Ghostscript | 10.0+. On Windows, `npm run prepackage` vendors it. On Linux, install the distribution's `ghostscript` package. The capability-present half of the test suite uses it |

Python 3.15 is embedded automatically — no system install needed.

## Quick Start (Development)

```bash
# Install Node.js dependencies
npm install

# Vendor every bundled runtime (first time only). Each one is a
# tauri.conf.json resource and must EXIST before a build or `npm run dev`
# will succeed, so this is not optional — provisioning only Python leaves
# the build failing on a missing resource directory.
npm run prepackage

# Start development (Tauri dev server — launches Vite + Rust backend)
npm run dev
```

`npm run prepackage` runs twelve provisioning steps in order: embedded Python,
Ghostscript, the ICC color profiles, the edit fonts, LibreOffice, native
Tesseract, the JBIG2 encoder, the spelling dictionaries, the Finnish
morphological analyzer, the File Explorer command folder, the OCR language
models, and the pdf.js assets. The File Explorer command handler itself is built, signed and packed
during the bundle step of `cargo tauri build`. To run one on its own, see
**Individual steps** below.

## Build

```bash
# Local build — bundles every runtime, builds the Rust backend, produces the
# NSIS installer. No signing key needed.
npm run package:unsigned
```

`npm run package` (without `:unsigned`) builds the exact release shape, which
additionally produces the **signed updater artifacts** (`latest.json` + `.sig`)
— that step needs `TAURI_SIGNING_PRIVATE_KEY` in the environment, and the key
lives only in the release workflow's repository secrets. Without it the build
assembles the installer and then **fails at the updater-signing step**, so for
a local installer use `package:unsigned`: the installer is identical, it just
skips the updater artifacts, which only the publish workflow
(`.github/workflows/release.yml`) has any use for.

Either package script runs, in order: `scripts/setup-python-embed.ps1` (downloads embedded Python 3.15 + pip-installs the hash-pinned engine deps), `scripts/bundle-ghostscript.ps1` (the pinned, SHA-256-verified upstream Ghostscript, unpacked without running its installer — the build refuses if the tree carries an unlisted binary or the notice row is missing), `scripts/bundle-icc.ps1` (stages the 22 ICC color profiles committed under `vendor/icc`, each sha256-verified against `scripts/icc-profiles.tsv` on the way out and again on disk — no network, and the build refuses if a profile lacks its notice row), `scripts/sync-edit-fonts.ps1` (the hash-pinned edit faces and their OFL license texts — Liberation, Libertinus, Noto Sans CJK SC, IBM Plex Sans Arabic, Noto Sans Hebrew and Noto Sans Mongolian), `scripts/bundle-libreoffice.ps1` (the pinned, checksum-verified export runtime — copies a local install if you have one, else downloads it), `scripts/bundle-tesseract.ps1` (the pinned, SHA-256-verified native OCR engine, plus every redistribution notice for the ~50 libraries it links — the build REFUSES if any shipped binary lacks one), `scripts/bundle-jbig2enc.ps1` (the pinned upstream JBIG2 encoder the MRC pass needs, under the same notice gate), `scripts/bundle-dictionaries.ps1` (the 35 hash-pinned Hunspell spelling dictionaries and their notices), `scripts/bundle-voikko.ps1` (the hash-pinned Finnish morphological analyzer and its notices — it writes into the same dictionaries tree, which `bundle-dictionaries.ps1` rebuilds wholesale, so it must run after it), `scripts/build-shell-menu.ps1 -Prepare` (creates the File Explorer command folder), `scripts/sync-ocr-assets.mjs` (the 47 pinned OCR language models) and `scripts/sync-pdfjs-assets.mjs` — all into `resources/` — then `cargo tauri build` (compiles Rust, bundles the WebView2 frontend, runs `scripts/build-shell-menu.ps1` to build the x64 and ARM64 File Explorer command handlers and their packages, produces the NSIS installer). Nine of those produce a `tauri.conf.json` resource directory (`python`, `ghostscript`, `icc`, `fonts`, `libreoffice`, `tesseract`, `jbig2enc`, `dictionaries`, `shell`), and **every one must exist before a build can succeed** — Tauri validates resource paths even with `--no-bundle`.

Output: `src-tauri/target/release/bundle/nsis/Spectra PDF_X.Y.Z_x64-setup.exe`

**Individual steps** (if needed):

| Command | What it does |
|---------|-------------|
| `npm run prepackage` | Vendors every bundled runtime — embedded Python, ICC color profiles, edit fonts, LibreOffice, native Tesseract, jbig2enc, spelling dictionaries, OCR models, pdf.js assets (no compile) |
| `npm run build:renderer` | Vite production build of the React frontend |
| `npm run build` | `cargo tauri build` — Rust compile + NSIS installer (assumes prepackage already ran) |
| `npm run package` | All of the above in sequence, release shape — needs `TAURI_SIGNING_PRIVATE_KEY` for the updater artifacts |
| `npm run package:unsigned` | Same, minus the updater artifacts — the local-build path, no key needed |

## Architecture

```
+-------------------+      invoke()      +------------------+      JSON-RPC       +-------------------+
|   React UI        | <----------------> |   Rust Backend   | <--(stdin/stdout)--> |   Python Engine   |
|   (WebView2)      |                    |   (Tauri v2)     |                      |   (pikepdf + GS)  |
+-------------------+                    +------------------+                      +-------------------+
        |                                        |                                         |
        v                                        v                                         v
  WebView2 (Edge)                          Tauri commands                           Embedded Python 3.15
  - Menu bar / toolbar / tabs              - File dialogs + path canon              - 190+ operation handlers
  - Reading view (virtualized)             - Printer/scanner enumeration            - pikepdf (structural)
  - Organize board (page strips)           - Sidecar management                     - pdfminer.six (text)
  - Navigation pane                        - System tray                            - pyHanko (signatures)
  - Tool dock (26 tools) + status bar      - Single instance + window claims        - Tesseract (upstream: OCR)
  - Command registry + keymap              - Automatic updates                      - Ghostscript (upstream:
  - pdf.js render + text layer             - Registry policy check                    compress, PDF/A, print,
                                           - Scheduler / watched folders              distill, separations)
                                           - Virtual printer listener
```

Documents are owned by one window at a time; a second window is a second workspace, and ownership is held in Rust so a renderer that goes away cannot leave a document claimed.

**Frontend**: Tauri v2 (WebView2), React 19, TailwindCSS, pdf.js, pdf-lib
**Backend**: Rust (Tauri commands) + Python 3.15 (embedded), pikepdf, pdfminer.six, pyHanko, Tesseract (upstream, Apache-2.0), and Ghostscript (upstream, separate process)
**IPC**: Tauri `invoke()` (JS→Rust), JSON-RPC 2.0 over stdin/stdout (Rust→Python)

### What powers each feature

Every capability is built on open source, each component doing the job it
is best known for. AGPL tools stay at arm's length — separate processes,
never linked — so the app's own code remains MIT. Full texts and exact
versions: [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md).

| Feature | Powered by | License |
|---------|------------|---------|
| Page rendering, selectable text, search display | pdf.js | Apache-2.0 |
| Page assembly & `.pdfx`, annotation authoring, form fill & field creation | pdf-lib | MIT |
| Structural operations (merge, split, rotate, delete), redaction, in-place text & paragraph editing, watermarks, encryption, repair tiers 1/3 | pikepdf / QPDF | MPL-2.0 / Apache-2.0 |
| Text extraction, font metrics & encodings for the text editor | pdfminer.six | MIT |
| Digital signatures — signing and verification | pyHanko + cryptography | MIT / Apache-2.0+BSD |
| Signer identity vouched for by a public trust program | Bundled trust-list snapshots from multiple sources (read offline; nothing downloaded while you work) | see notices |
| Signing where the key stays at a service | Cloud Signature Consortium API | open specification |
| OCR — single documents and batch folder mirroring | Native Tesseract (bundled, separate process) | Apache-2.0 |
| Compress, grayscale, PDF/A, PDF/X, separations & soft proof, print rasterization, page-image export, repair tier 2, **Create PDF from PostScript (distilling)** | Ghostscript (bundled on Windows and in the AppImage; the distribution's package for the .deb and .rpm; separate process) | AGPL-3.0 |
| JBIG2 text stencils for MRC scan compression | jbig2enc (vendored upstream, separate process) | Apache-2.0 |
| Export to Word / RTF / ODT / HTML / XHTML | LibreOffice (bundled, separate process) | MPL-2.0 |
| Export to spreadsheet / presentation / plain text | The Python engine itself | MIT |
| Compatible-font fallback and OpenType features for text editing | Liberation + Libertinus faces, fontTools | SIL OFL 1.1 / MIT |
| Chinese, Japanese and Korean text editing and authoring, including vertical columns | Noto Sans CJK SC | SIL OFL 1.1 |
| Right-to-left text — Arabic, Hebrew, Persian, Urdu | IBM Plex Sans Arabic + Noto Sans Hebrew | SIL OFL 1.1 |
| Vertical Mongolian text | Noto Sans Mongolian | SIL OFL 1.1 |
| Spell check — 36 bundled dictionaries | spylls (pure-Python Hunspell) + LibreOffice dictionaries; libvoikko + voikko-fi for Finnish | MIT / see notices |
| Cursive letter joining (shaping) for right-to-left scripts | HarfBuzz via uharfbuzz | Apache-2.0 (HarfBuzz: MIT-0) |
| Window shell, native dialogs, IPC, updater | Tauri v2 + Rust crates | MIT / Apache-2.0 |

## Project Structure

```
spectrapdf/
├── src-tauri/                 # Tauri v2 Rust backend
│   ├── src/
│   │   ├── lib.rs             # App setup, tray, single-instance, events
│   │   ├── cli.rs             # CLI arg parsing, headless engine, batch mode
│   │   ├── commands.rs        # IPC command handlers (dialogs, paths, printers…)
│   │   ├── app_windows.rs     # Multi-window state + document ownership claims
│   │   ├── engine.rs          # Python sidecar lifecycle + response routing
│   │   ├── printers.rs        # winspool printer enumeration + capabilities
│   │   ├── scanner.rs         # WIA scanner enumeration and acquisition
│   │   ├── print_to_pdf.rs    # The virtual printer + its job receiver
│   │   ├── web_capture.rs     # Web-page capture window
│   │   ├── clipboard_read.rs  # Clipboard sources for Create PDF
│   │   ├── scheduler.rs       # Scheduled batch runs (Windows Task Scheduler)
│   │   ├── watchers.rs        # Watched folders (intake → out → done)
│   │   ├── send_to.rs         # Hand the document to a mail client
│   │   └── snapshot.rs        # Region capture to the clipboard
│   ├── tauri.conf.json        # Tauri config, NSIS, resources, plugins
│   └── nsis-hooks.nsh         # Context menu, registry, enterprise policy
├── src/
│   ├── renderer/              # React frontend (rendered by WebView2)
│   │   ├── App.tsx            # Root — dialogs, funnels, state wiring
│   │   ├── commands/          # Command registry, menus, keymap, tools model
│   │   ├── state/             # AppState reducer, selectors, types
│   │   ├── components/        # Chrome (MenuBar/MainToolbar/TabStrip…),
│   │   │   ├── canvas/        #   the reading view + organize board
│   │   │   └── navpane/       #   the navigation pane panels
│   │   ├── panels/            # One tool panel per operation (shown in the right dock)
│   │   ├── locales/           # 28 UI catalogs + the engine-message table
│   │   ├── search/, ocr/      # Find/Search engine, OCR language model UI
│   │   ├── hooks/, lib/       # Engine bridge, commit gate, pdf builders
│   │   └── testHarness.ts     # e2e hooks (compiled in only with VITE_E2E)
│   └── engine/                # Python PDF engine (one file per operation)
├── e2e-tests/                 # WDIO specs against the built binary
├── tests/                     # vitest (renderer) + pytest (engine)
├── vendor/                    # Committed third-party artifacts: the pinned
│                              #   Python wheels and the ICC color profiles
├── resources/                 # Vendored runtimes: embedded Python, LibreOffice,
│                              #   Tesseract, jbig2enc, edit fonts, color
│                              #   profiles, spelling dictionaries (built by
│                              #   scripts; never committed)
└── scripts/                   # setup-python-embed.ps1, bundle-icc.ps1,
                               #   bundle-libreoffice.ps1, bundle-tesseract.ps1,
                               #   bundle-jbig2enc.ps1, bundle-dictionaries.ps1,
                               #   sync-edit-fonts.ps1, sync-ocr-assets.mjs,
                               #   sync-pdfjs-assets.mjs, gen-rust-licenses.ps1
```

## License

MIT (application code). Bundled third-party components and their licenses are listed in [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md).
