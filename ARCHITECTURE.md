# TinyPDF architecture

TinyPDF keeps the existing Cargo workspace and native desktop application. The
desktop crate coordinates reader sessions. The PDF crate owns the document and
native handles. Feature crates provide linked downloads, Windows reading tools,
and Windows printing.

| Area | Owner and interface |
| --- | --- |
| Core PDF | `crates/pdf/src/lib.rs` defines document geometry, selection, outline, annotations, and `PdfError`. The crate exposes `Pdfium` and `Document` through this facade. |
| PDFium | `crates/pdf/src/pdfium.rs` loads PDFium, owns native handles and file sources, and provides document operations including text, metadata, forms, printing, and Save As. Bindings and raw handles are private to the adapter and its child modules. |
| Renderer | `crates/pdf/src/rasterizer.rs` chooses the configured raster backend. `RasterRequest` describes a region and callers supply the output buffer. Alternate backends use the same document session, and the reader keeps its existing fallback to PDFium. |
| Reader | `src/worker.rs` owns the document thread, tab sessions, the command queue, and render scheduling. The UI submits `Command` values and receives `Event` values through an injected callback. `src/reading.rs` owns reading state and its normalization; `src/layout.rs` computes page placement from that state. |
| Annotations | `src/worker/annotations.rs` interprets gestures and manages annotation edits and undo history. It uses `Document` annotation methods in `crates/pdf/src/pdfium/annotations.rs` for native reads, mutations, and appearance generation. |
| PDF tools | `tinypdf-links` owns linked PDF downloads. `tinypdf-read-tools` provides Windows OCR and speech. `tinypdf-printing` handles Windows printing through the existing application adapter and `tinypdf-module-abi`. |
| Editor | The optional `tinypdf-editor` crate owns page object snapshots, object selection, commands, and undo/redo. It uses the PDF facade for inspection, coordinates, and saving a new copy. The editor module ABI accepts object snapshots from its host. |
| Platform services | `src/platform.rs` handles OS window integration. `src/storage.rs` owns the settings format and disk I/O. `src/clipboard.rs` and `src/modules.rs` handle clipboard access and Windows printing integration, respectively. |
| Native UI | `ui/` declares Slint components. `src/app.rs` and its control, view, feedback, and cache modules own UI state, dispatch commands, and marshal worker events onto the Slint event loop. |

The app composes UI, reader, and platform services. The reader calls the PDF
facade and feature adapters. The PDF adapter and raster backends share private
native implementation details within one crate and one document session.
Reading layout depends on the reading state model. Settings persistence consumes
that same model and retains the existing JSON schema. The worker carries Slint
shared pixel buffers as a transport type so the UI can adopt completed tiles
without introducing a full-frame copy.

## Reader rendering and ownership

`reader_view::refresh_viewport` builds a visible detail plan and a parallel list
of complete-page coverage keys. Tab IDs, renderer, rotation, page revision,
dimensions, region and representation distinguish cached results. A 640-pixel
long edge lets coverage survive viewport and scale changes. Page edits advance
the revision even on undo. Old revisions cannot supply fallback pixels.

If the physical page fits one 1024² RGBA allocation, one call renders it even
when the long edge exceeds 1024. Larger pages use clipped regions. Split views
request missing coverage first. Slint paints coverage below transparent empty
regions. A covered fit-page view publishes the sharp regions together once
they are all cached. Zoomed views can update individual visible regions.
Selection and search overlays remain independent. When a complete detail
raster is available at an older scale, a resize can borrow it as coverage.
The UI budgets up to 4 MiB of these temporary references across visible pages
and drops them once the required regions are ready.

If a navigation target lacks pixels, the reader updates a separate pair of
Slint models. Only a complete view or explicit page error can replace the
displayed pair. The previous same-document frame stays at its original offset
and page interactions pause until publication. Changing tabs, switching the
renderer or modifying a displayed page disqualifies that frame. A cold open
keeps the loading state until the first coherent view. The extra model can
retain one prior viewport of shared images while the next one is built.

Continuous scrolling updates the offset and raster plan together. When all
visible pages still fit individual buffers, movement inside the same page set
only updates the offset. A wheel reversal discards the remaining old motion.
The Settings toggle can follow the OS or explicitly enable or disable smoothing.

One PDFium owner thread accepts the latest ordered plan. The visible prefix
precedes directional predictions, neighboring rows and thumbnails. While a
covered page is being refined, a new visible coverage request can interrupt it
at a PDFium pause point. Predictions follow page movement in single and spread
layouts. Continuous scrolling estimates travel during a raster using sampled
velocity and smoothed raster duration, capped at two viewport heights. Uniform
single pages can use spare detail space for exact whole-page predictions.

`worker/budget.rs` sets separate limits for detail (4 MiB for compact continuous views, 8 MiB otherwise, 2 MiB in
memory saver, expanded to fit up to 96 visible regions), previews (2 MiB for compact continuous views, 4 MiB otherwise),
thumbnails (2 MiB) and worker-to-UI raster transit (8 MiB and eight leases).
A lease is acquired before allocating and dropped on cancellation, failure or
UI consumption. One notification drains a FIFO batch of up to 32 worker events.
Slint adopts shared buffers on the UI thread. UI references may outlive cache
entries. PDFium internal allocations, print previews, overlays and software
window surfaces are outside these raster budgets. The worker releases the
native raster page at idle, retaining it across adjacent jobs in a burst.

## PDF utilities

The document worker serializes compression with edits and saves. PDFium writes
a full copy to the existing temporary-file path. Compression checks permissions
and signatures, then compares the flushed output size against the source stamp.
Only a smaller copy is published without replacement. It does not clear the
dirty flag or redirect future saves. Page rotation uses the same reversible
angle swap for either direction.

## Error handling

PDF operations use `Result<_, PdfError>`. The error distinguishes input errors,
PDF operations, library loading, I/O, missing or invalid passwords, and
cancellation. I/O errors retain their underlying cause. The worker forwards
typed PDF errors for open, tiles, fallback, search, page text, Save As, and print
preview. UI handlers provide operation-specific messages and discard stale
results using the existing tab, request, or raster identifiers. Raster
cancellation stays in scheduling control flow. Tool and platform adapters
currently return service-specific messages when the caller needs display text.

## Optional editor

The Rust `EditorDocument` borrows an existing PDF facade document on its
owning thread. PDFium resolves the optional object inspection symbols on
first use. Each `EditorSession` owns a single page snapshot and its selection
history. Object indices are snapshot-local. A new snapshot is required after
a content change. Hit testing uses bounding boxes in reverse paint order.
`Viewport` wraps the same crop-aware, rotation-aware page geometry used by
the reader and maps it to the full page rectangle in screen coordinates.

ABI v1 uses fixed-width types and opaque handles. The DLL copies snapshots
from the host and frees its sessions when the host closes them. The [C
header](crates/editor/include/tinypdf_editor.h) defines the caller contract.
On Windows, build it with `cargo build -p tinypdf-editor --locked`. The
`--editor-capabilities` diagnostic resolves the sibling DLL through the
existing optional-module loader and checks the ABI version and symbols.
Normal reader startup requires no editor DLL. Reader packages still follow
their existing configuration. The native UI has no object editing controls
at this stage.

The PDF facade streams and flushes a copy through its existing PDFium save
path. The editor publishes it only at a new destination, using a no-replace
move on Windows and a hard link on Unix. The latter requires a filesystem
that supports hard links. Session selection is transient and exists only in
memory.

PDFium exposes individual page objects. This foundation inspects top-level
text, vector paths, images, shadings, and Form XObjects. Form contents and
clip-aware hit testing are outside the snapshot. Future content commands
must account for native object lifetimes and explicitly regenerate changed
page content before reload or save. Text replacement also has to account
for font encodings, glyph coverage, and the fact that PDFium operates on
positioned objects instead of paragraphs. ABI v1 supports selection and
selection history. Content mutation and text reflow are deferred. See the
[PDFium editing header](https://pdfium.googlesource.com/pdfium/+/refs/heads/main/public/fpdf_edit.h).
