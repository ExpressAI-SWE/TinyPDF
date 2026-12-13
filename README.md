# TinyPDF

TinyPDF is a native desktop PDF reader built with Rust, Slint and PDFium. It renders locally using Slint’s software backend and needs no GPU graphics API.

## Build and run on Windows x64

Use PowerShell 7, the Rust MSVC toolchain, and the Visual Studio C++ build tools. Cargo verifies and stages the pinned PDFium DLL on Windows. The first build downloads the archive when it is missing. For an offline build, place the pinned `pdfium-win-x64.tgz` in `target/pdfium-download/` and make the locked Rust dependencies available locally.

```powershell
cargo build --release --locked
& ./target/release/tinypdf.exe "C:/path/to/document.pdf"
cargo test --locked
```

Use **+** or **Ctrl+T** to open a home tab. Open or drop a PDF there to fill it. **Ctrl+Tab** and **Ctrl+Shift+Tab** switch tabs. Each PDF keeps its own reading position. Use the toolbar arrows or enter a page number to navigate. Use **View** for page modes and fit options. Save and Save As are at the top of **More**.

On Windows, choose **Print** in the workspace header or press **Ctrl+P**. The TinyPDF panel shows a preview of each PDF page, the installed printers, a page range, and the copy count. Leave **Pages** blank to print the whole document. **Microsoft Print to PDF** opens a file chooser for the output path.

Use **Open PDF link** or **Ctrl+L** to open a direct HTTP or HTTPS link. TinyPDF downloads up to 128 MiB in the background. Local PDFs work offline. Use **Save As** to keep a permanent copy of a downloaded PDF.

On Windows, install TinyPDF and open **Settings > Windows Default apps** in TinyPDF. Search for TinyPDF in Windows Settings and select it for `.pdf`. Windows keeps your existing selection until you change it.

Open **Settings** to change the interface theme, choose whether to restore tabs, and set the default layout and fit for PDFs TinyPDF has not seen before. Previously opened files use their saved positions and view settings. **Smooth wheel scrolling** cycles through on, off and system. On is the default for discrete notches in continuous mode. Small trackpad movements remain direct. **Memory saver** reduces the detail cache reserve from 4–8 MiB to 2 MiB and skips nearby-page prefetch. Visible pages still render at their usual resolution and may use more memory than the reserve. Split pages can show a complete preview while detail loads. A separate 2–4 MiB preview cache also prepares adjacent pages during navigation.

**More → Compress PDF copy** rewrites PDF streams without downsampling images or flattening pages. Choose an unused filename. TinyPDF keeps the original open and only publishes a smaller copy. Signed PDFs and PDFs without copy or modification permission are excluded. Already compressed scans may not shrink.

**Edit** on Windows opens the text editor. Select a supported text object to replace or delete it, or choose **Add text** and click an insertion point. **Edit → Page** rotates the PDF page in either direction or extracts it to a new file. Use **Undo**, **Redo** and **Save As** to review and preserve changes. Rotation in the More menu only changes the view. Scanned lettering is an image and cannot be replaced as PDF text.

**Settings → PDF renderer** switches the open reader immediately and saves your choice for future sessions. PDFium is the default. **pdfium-render** and **PDFium-rs (Firecrawl)** use alternate Rust bindings to the same bundled PDFium engine. **Hayro** and **pdf2** use Rust rasterizers, with a status message when TinyPDF falls back to PDFium for forms, edited pages, oversized inputs, or reported rendering failures. The version of pdf2 compatible with TinyPDF's current toolchain is experimental and can fall back for unsupported content. TinyPDF uses PDFium for document opening, search, selection, annotations, OCR, and printing in every mode.

Use **More > View page text** to open selectable native PDF text in a text field. On Windows, **Read page aloud** uses the installed Windows voice for the current page, and **Stop reading** stops playback. Select native PDF text and press **Ctrl+C**. On Windows, open **More** and choose **Extract page text (OCR)** or **Select area for OCR**. Area OCR uses a drag rectangle. OCR uses an installed Windows recognition language and runs on your device.

## Package

`./scripts/package.ps1` builds the host target and writes a portable archive to `dist/`. Use `-Binary` to package an existing release executable. Windows packages include the matching `tinypdf_editor.dll` and `tinypdf_printing.dll` alongside the reader and PDFium. The packager uses the DLL beside the supplied executable or the file supplied with `-PrintingModule`. Sign the executable and DLL before packaging if distributing signed binaries. Extract the portable archive before starting TinyPDF. Use a fresh output directory for each build.

```powershell
$releaseDir = './dist/tinypdf-win-x64-local'
./scripts/package.ps1 -Target x86_64-pc-windows-msvc -Binary ./target/release/tinypdf.exe `
  -MakeNsi 'C:/path/to/makensis.exe' -OutputDirectory $releaseDir
$portable = Join-Path $releaseDir 'TinyPDF-win-x64.zip'
./scripts/package-msi.ps1 -PortableZip $portable -WixBin 'C:/path/to/wix-3.14.1'
./scripts/package-msix.ps1 -PortableZip $portable -MakeAppx 'C:/path/to/makeappx.exe' -Standalone
```

Both `TinyPDF-Setup.exe` and `TinyPDF.msi` install per user and run offline. NSIS 3.13 adds a Start Menu shortcut, offers a desktop shortcut, and registers TinyPDF under **Open with**. Use `/S` for unattended NSIS installation. Close TinyPDF before upgrading. The MSI creates a **TinyPDF (MSI)** Start Menu shortcut. Use `msiexec.exe /i TinyPDF.msi /qn /norestart` for unattended MSI installation. Use the entry in **Installed apps** to remove either package.

The Windows SDK builds the standalone `TinyPDF.msix`. Omit `-Standalone` to build the x64 bundle. Supply `-Publisher`, `-SignTool`, and `-CertificateThumbprint` to sign with a trusted certificate whose subject exactly matches the package publisher. The package signature covers the DLL in the payload. Verify the signature with `signtool verify /pa TinyPDF.msix`, then use App Installer or `Add-AppxPackage -Path ./TinyPDF.msix`. Keep the identity and publisher consistent for upgrades. [Microsoft MSIX signing guide](https://learn.microsoft.com/windows/msix/package/sign-msix-package-guide)

The scripts report SHA-256 hashes for the packages they build. See the [release report](RELEASE.md) for validation results and remaining release gates.

`-Target` accepts Windows MSVC, Linux GNU, and macOS Rust targets for x64 and ARM64. Build each target with its native toolchain. Linux archives contain a portable executable. macOS archives contain an ad-hoc signed app bundle when packaged on macOS. Native behavior on each target requires testing on that platform.

TinyPDF displays Slint attribution in its About screen. Review dependency notices before distributing packages. [Slint licensing options](https://slint.dev/terms-and-conditions)

The packaging scripts use checksum-verified PDFium 159.0.8152.0. [Pinned PDFium release](https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8152)

## Native modules

See [TinyPDF architecture](ARCHITECTURE.md) for module responsibilities and dependencies.

The Rust workspace keeps the document model and raster backends in `tinypdf-pdf`, linked PDF downloads in `tinypdf-links`, and Windows OCR and speech in `tinypdf-read-tools`. OCR and speech start on request. The PDFium backends rasterize the active document directly. Hayro and pdf2 read from the same open file, and the document worker continues to own edits and Save As.

Windows printer discovery and spooling live in `tinypdf-printing`. The reader's module manager loads it when the print panel first requests printers. It checks the exact ABI version and resolves every required export before invoking a feature entry point. A failed load leaves the manager ready to retry. A successful load stays mapped until the process exits so outstanding jobs can finish on the document worker. The reader can open and render PDFs if the printing DLL is missing or damaged.

The manager uses a fixed filename beside the executable and restricts dependency resolution to Windows system directories. The executable directory is the trust boundary. Keep the portable installation in a directory controlled by the person running it. The loader uses the package's trusted files and ABI check. Signature verification belongs to the package or distribution workflow. [Windows DLL search rules](https://learn.microsoft.com/en-us/windows/win32/dlls/dynamic-link-library-search-order)

The `tinypdf-module-abi` crate defines the C interface. Printer names are copied into the reader during enumeration. The reader lends the document, job settings, and UTF-16 strings for the synchronous spool call. Rendering callbacks borrow the printer device and raster buffer. The DLL creates and destroys those resources on the document worker. Error text goes into caller-provided UTF-8 buffers. Both sides contain panics at the boundary, and the print job aborts before resources are released if a page fails.

Windows editing uses the on-demand `tinypdf-editor` module for object selection. Build both components with `cargo build --release --locked -p tinypdf -p tinypdf-editor`. Use the same pattern for conversion, advanced document manipulation, and any expanded OCR engine. Before adding a DLL, compare the same implementation linked statically and dynamically. Compare launch, working set, private memory, commit, first-use latency, and total runtime payload. Favor the measured option for the reader's workload. Keep PDFium and other shared document state under one owner.

## Measure on Windows

See [Windows benchmark results](BENCHMARKS.md) for the tested workloads and measurement limits.

Run the benchmark from a desktop PowerShell session with access to Windows process metrics. The script uses an isolated profile for every run. Omit `-Pdf` to measure the empty reader.

```powershell
./scripts/new-benchmark-pdf.ps1 -Output ./target/benchmark-501.pdf
./scripts/bench-windows.ps1 -Executable ./target/release/tinypdf.exe -Pdf ./target/benchmark-501.pdf
./scripts/bench-pdfium.ps1 -Executable ./target/release/tinypdf.exe -Pdf ./target/benchmark-501.pdf
./scripts/bench-windows.ps1 -Browser -Executable "C:/path/to/browser.exe" -Pdf ./target/benchmark-501.pdf
```

Run each executable against the same local PDF and repeat on the same machine. Window startup runs from process launch to the first main window handle. TinyPDF also records elapsed time from its Rust entry point to publishing the first PDF tile to the interface. The stationary sample begins after the warmup and can still include document loading. Memory and CPU include the process tree. Working set counts shared pages in every process that uses them. GPU dedicated and shared memory come from Windows counters when available. The generated 501-page fixture exercises page count and text. The public USGS Circular 1296 download is a 112,181,765-byte real-world workload. [USGS Circular 1296](https://pubs.usgs.gov/circ/2006/1296/)

## Automated release checks

The [Windows checks workflow](.github/workflows/windows.yml) runs formatting, locked tests and the dependency audit. Push, scheduled and manual runs also test optimized builds, run 30 fresh native reader processes on short and long documents, build the three Windows packages with checksum-verified tools, and install and remove each format in isolation. Test signing is confined to a disposable MSIX copy on the hosted runner. Candidate artifacts and checksums are attached to successful Windows runs.

The [interactive stability workflow](.github/workflows/desktop.yml) requires a dedicated Windows x64 runner labelled `tinypdf-desktop`, a logged-in desktop, Rust, and Python with `Pillow`, `pywin32` and `pywinauto`. It repeats the document and link recovery suite and sends 6,000 wheel events. Run it from `main` with the desktop unlocked. Windows installer and desktop results inform the manual beta promotion decision.
