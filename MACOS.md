# TinyPDF 1.0.1-mac.1

Apple Silicon preview for macOS 13 or newer. TinyPDF uses the existing Slint software renderer and a bundled ARM64 PDFium library. No additional runtime installation is required.

## Installation and trust

For a Developer ID signed, notarized release, open the disk image, drag TinyPDF to Applications and open it there. Choose Open With in Finder to open a PDF without changing the system default. The adjacent checksum file contains the SHA-256 of the disk image.

An ad-hoc build is for internal validation only. macOS can block a downloaded copy. A successful local launch on a CI runner does not prove Gatekeeper approval.

## Feature comparison

| Capability | Windows | Apple Silicon |
| --- | --- | --- |
| Rendering, tabs, zoom, search, outline and selection | PDFium and Slint | Same worker, renderer and controls |
| Annotations, undo, redo and saving | PDFium worker | Same implementation |
| Session and recent files | Local AppData | Library/Application Support/TinyPDF |
| Print | Windows print dialog, GDI and raster fallback | AppKit print panel, one raster page at a time, up to 300 dpi or 150 dpi with restricted quality, capped at 4200 pixels per side |
| Full-page and area OCR | Windows OCR | On-device Vision with line bounds, using the current view rotation |
| Read page aloud and stop | SAPI | AVSpeechSynthesizer with installed system voices |
| Open files | Explorer, arguments, drag and drop | Finder open events, arguments, drag and drop |
| Shortcuts and clipboard | Ctrl and arboard | Command and arboard |
| Dark mode, fullscreen and display scaling | Slint and Windows caption colors | Slint, AppKit appearance and Retina support |

Use Command+O to open, Command+F to search, Command+C to copy, Command+S to save and Command+P to print. OCR and speech are in the More menu. OCR returns text for copying and does not insert a searchable text layer. Printing preserves the displayed rotation and scales to fit, with no vector output on macOS.

## Build and release

The Desktop workflow runs on pushes to feat/macos-port and via manual dispatch. It checks the actual architecture, runs formatting, Clippy, tests and locked builds, and packages both platforms. The Mac job requires Xcode command line tools, PowerShell 7 and Rust on the builder. The application has no dependency on those tools. The PDFium download is pinned in scripts/prepare-pdfium.ps1.

The disk image script checks Mach-O dependencies, signs nested code first, verifies the bundle, mounts the disk image, copies out the app, benchmarks a generated 501-page PDF, then requires rendered tiles for two documents in the same process. The native harness exercises AppKit PDF output and speech start and stop. These tests do not measure sound quality, physical printer output, interactive panel behavior or every display configuration.

For distribution configure all five GitHub Actions secrets together.

| Secret | Required value |
| --- | --- |
| APPLE_P12 | Base64 Developer ID Application PKCS#12 certificate and private key |
| APPLE_PASSWORD | PKCS#12 export password |
| APPLE_TEAM | Apple Developer team ID |
| APPLE_ID | Apple account used for notarization |
| APPLE_APP_PASSWORD | App-specific password |

No special entitlements are needed. The signing path enables the hardened runtime, signs the library, executable and bundle with the same identity, notarizes and staples both app and DMG, then checks Gatekeeper. Missing all secrets produces an ad-hoc build. Partial credentials fail the job.

Keep the GitHub prerelease in draft until the signed workflow succeeds and the downloaded app passes a clean Mac installation check. Replace the draft image and checksum together from the same successful signed job. Record the commit, run link and tested limitations in the release notes. Keep main separate.
