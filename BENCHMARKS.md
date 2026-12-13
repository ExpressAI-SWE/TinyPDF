# Windows x64 benchmark

## Paced continuous scrolling before the 1.0.0 version bump

The Windows desktop had system animations off. In dark mode the previous
reader (579CF6C6) showed one median movement per wheel notch. The updated
reader (3E32BE84) showed eight at fit width, 150% and 200%. Each run used
30 notches at 160–240 ms intervals with pauses and reversals on six pages of
colored vector rules and text. Sampling a 32 × 360 screen strip gave median
movement intervals of 16.7–16.9 ms. The longest interval was 37.6 ms.
Animations used more reader CPU, e.g. 1.34 vs 0.53 seconds at 200% zoom.
At 200% the end working set dropped from 51.66 to 50.58 MiB. The 50% RAM
reduction target remains unmet.

An extended 110-notch run at 200% produced 1,350 screen samples, no observed
achromatic transition and no uncovered published model samples. This cannot
exclude missed flicker outside the sample strip or between captures. A
separate directed wheel test on the 119 MB scan at 150% reached page three
with zero uncovered published samples and a 90.15 MiB peak working set.
Use `--theme dark --reading-scroll --long-scroll --zoom-percent 200` with
the Windows stress script. The color check requires a colored test page.

## Progressive reader benchmark protocol

Build with `cargo build --release --locked -p tinypdf`. Keep a copy of the
executable and its PDFium DLL together before changing the source. The desktop
comparison uses three fresh profiles per document, a two-second warmup and
one second of stationary sampling. Use the same Windows account, display
settings and documents for both builds. File cache state is uncontrolled.

```powershell
./scripts/bench-windows.ps1 -Executable target/release/tinypdf.exe -Pdf target/benchmark-501-pages.pdf -Runs 3 -WarmupSeconds 2 -IdleSeconds 1
python scripts/stress-windows.py target/release/tinypdf.exe target/render-slides-v1.pdf --turns 7
$env:TINYPDF_RENDER_TRACE = '1'
python scripts/stress-windows.py target/release/tinypdf.exe target/benchmark-501-pages.pdf --cycles 4 --burst 25 2>target/render-stress-trace.log
python scripts/render-trace.py target/render-stress-trace.log
Remove-Item Env:TINYPDF_RENDER_TRACE
```

The slide command needs eight pages with distinct central content, a foreground
desktop and the existing Windows stress dependencies. It uses single-page mode
in a window up to 1024 × 720 and hashes a 600 × 250 screen region. Each sample
is timed from the arrow key to the first captured match with the settled region.
Sampling includes screen capture overhead. The return to page one must match.
Do not compare a traced process with an untraced one for throughput.

`first_tile_ms` measures the first published detail tile. The optional trace
reports document opening, plan-to-job delay, raster time, elapsed time in
cancelled raster jobs, worker-to-UI delivery and model coverage. Model times start near
the end of app construction. Missing logical pixel seconds integrate uncovered
area between model samples. Those samples include startup, resize and data
events, and are not presented frames. Trace cache totals exclude transient
buffers, native allocations and window surfaces. Windows process peaks include
opening. `SampledPeakWorkingSetBytes` is limited to the stationary interval.

### December 13, 2026 measurements

Windows x64, working tree based on `8882369` with pre-existing edits. The
restored baseline includes worker integration for page rotation and extraction.
Both builds used PDFium 159.0.8152.0 and the same locked release profile.
SHA-256 fingerprints identify the tested local artifacts.

| Artifact | SHA-256 |
| --- | --- |
| Baseline in target/render-baseline-v1 | B998C6B2A6B9421E49F2F55A3760938367B72CD9ACB7079C39AA127AAAA67986 |
| Candidate in target/release | 579CF6C61606F9AEC608C059EC14054DE4F9AA2BB4EE4B8261DF860131366783 |
| pdfium.dll | BA884CC5C6F2C3CD7C2ECCA9DCE36C2E341F78EB586ABD691A2BBC017AA9871E |
| Local synthetic image slides | A0DB67783EC8EC5163DE34C5D44F36D2A2CE1C7352328EB553E8E34557058D4E |

Stationary medians across three fresh processes each. Memory figures are MiB.
GPU counters returned no matching samples. The 50% RAM goal was missed on all
three documents. Peak reductions on the large PDFs were below 1%. The text
reader's private footprint is already close to twice the empty process commit.
The measurements do not isolate PDFium native allocations from Slint surfaces.

| File | Build | First detail ms | Working set | Private resident | Private commit | Process peak working set |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Text, 501 pages | Baseline | 99.4 | 38.33 | 13.13 | 14.39 | 38.33 |
| Text, 501 pages | Candidate | 91.7 | 35.26 | 13.05 | 14.33 | 36.40 |
| Scan, 119 MB | Baseline | 171.4 | 58.64 | 36.66 | 37.68 | 67.36 |
| Scan, 119 MB | Candidate | 143.6 | 50.32 | 28.30 | 29.26 | 67.32 |
| USGS, 112 MB | Baseline | 229.3 | 49.11 | 26.41 | 27.52 | 51.04 |
| USGS, 112 MB | Candidate | 254.3 | 37.40 | 14.65 | 15.62 | 50.71 |

USGS first detail regressed by 25 ms in this sample. The baseline range was
170–246.5 ms and candidate range 223.7–306.5 ms. Run order and desktop load
were uncontrolled. A separate three-document launch passed 72 wheel events
and a pixel-identical return on the active text tab. It did not force all
inactive tabs to rasterize.

Seven consecutive page turns on eight 1920 × 1080 image slides with a
noise background, changing colored panels and slide numbers. Both builds
restored the reference region on Home.

| Metric | Baseline | Candidate |
| --- | ---: | ---: |
| Median settled central region (ms) | 84.9 | 50.8 |
| Slowest observed turn (ms) | 95.7 | 83.0 |
| Reader CPU (seconds) | 0.281 | 0.313 |
| End working set (MiB) | 54.88 | 42.09 |
| Peak working set (MiB) | 57.46 | 52.09 |
| End private commit (MiB) | 32.30 | 19.47 |
| Peak private commit (MiB) | 34.89 | 29.52 |

One paired run is directional evidence. The screen test includes key injection
and capture overhead and cannot establish a frame rate. Prediction trades
background work for lower observed latency. Five turns and Home also passed on
a six-page vector grid fixture with transparency, changing aspect ratios and
a 7200 × 4800 point page.

The traced 501-page text stress run used 20 cycles of 25 wheel events in each
direction. It reached page 384, reversed 39 times and restored the reference
in 123.8 ms after page one was observed. The 1,000 events took 12.84 s and
6.84 reader CPU seconds. End and peak working sets were 45.36 and 47.42 MiB.
For 2,557 jobs the p50/p95/p99 times in ms were 1.15/3.32/4.60 queue,
0.26/0.55/0.90 raster and 0.22/1.82/2.94 UI delivery. There was transient
uncovered area during the run. This is not evidence of zero missed frames.

After a resize to a requested 3840 × 2160 window, the slide trace showed
coverage throughout resize and three subsequent turns, each transitioning
from zero to eight final regions together. Before the initial render there was
no coverage. Peak accounted caches were 28.23 MiB against a 105.18 MiB process
peak. These peaks need not coincide. Native allocations and software surfaces
are not attributed individually. This desktop test does not validate a real
smartboard, the school PDF, GPU utilization or physical presentation latency.

## Scroll repaint and scan tile prefetch

On December 2, 2026, the previous portable build and the updated release build each ran the Windows desktop checks in both comparison orders. At 100% zoom on the 119,288,725-byte scan, each run scrolled across the first page's raster tile boundary three times in fresh processes. The check measured the time from the final wheel event until the newly exposed screen region matched its settled pixels.

| Desktop check | Previous build | Updated build |
| --- | ---: | ---: |
| Next tile at 100% zoom, median per run | 62–79 ms | 39–40 ms |
| Ten sequential scan page turns, median per run | 156–212 ms | 156 ms |
| Jump to an uncached page in the 112 MB USGS PDF | 280–341 ms | 308–313 ms |
| Reader CPU time during 320 rapid wheel events | 1.30–1.45 s | 1.08–1.31 s |

Both builds returned to a pixel-identical reference page after each rapid-scroll run. The updated build shifts existing page and tile positions using a shared viewport offset and prefetches the closest offscreen tile row within the existing raster cache budget. The strongest improvement was at tile boundaries. Sequential page turns varied with run order, and the cold jump showed no consistent improvement. These checks measure screen updates and CPU time. They do not measure displayed frame rate.

## In-app print preview and native printer module

Three alternating runs per build used the same 501-page text PDF and fresh profiles on December 2, 2026. The benchmark compared the same in-app printing implementation linked statically and loaded as a DLL. The file-system cache was uncontrolled.

| Median metric | Static printing | On-demand DLL |
| --- | ---: | ---: |
| Empty window startup | 31.0 ms | 31.9 ms |
| Reading window startup | 26.0 ms | 34.0 ms |
| First PDF tile | 47.9 ms | 52.8 ms |
| First print call, including printer enumeration | 22.24 ms | 23.99 ms |
| Empty working set | 28.26 MiB | 27.91 MiB |
| Empty private working set | 8.23 MiB | 8.13 MiB |
| Empty private commit | 9.14 MiB | 9.02 MiB |
| Reading working set | 38.38 MiB | 38.02 MiB |
| Reading private working set | 16.25 MiB | 16.12 MiB |
| Reading private commit | 17.61 MiB | 17.45 MiB |
| Runtime files | 22,590,976 bytes | 22,819,328 bytes |

The DLL build saved about 0.35 MiB of working set during ordinary use and had no mapped print module in any startup or reading sample. It added 223 KiB to the runtime files and roughly 1.75 ms to the median printer-enumeration probe. The default Windows build uses the DLL for its smaller resident footprint and independent failure handling. The static comparison build remains available. The three fresh DLL-build launch samples for each workload were below 45 ms. Reboot-cold startup remains unmeasured.

The DLL build's median stationary CPU was 0% of one core in both workloads. Windows returned no matching GPU utilization counter. The 5 MiB idle and 25 MiB reading working-set targets remain unmet. Presented frame rate was outside the scope of these measurements.

The final portable build populated the in-app preview and printer list in 213 ms in one desktop check. The same build printed pages 2–3 through Microsoft Print to PDF. TinyPDF reopened and rendered the two-page output. The packaged runtime files total 22,820,864 bytes and the portable ZIP is 11,267,855 bytes.

To repeat a same-source comparison, build with `cargo build --release --locked` and copy the executable, PDFium, and printing DLL to a dedicated directory. Then build with `cargo build --release --locked --features static-print` and copy the executable and PDFium to another directory. Run `scripts/bench-native-modules.ps1` with both executable paths and the same local PDF. Pass `-BaselineExecutable` to include an older reader.

## Initial printing module comparison

On December 2, 2026, five fresh processes per variant ran each workload on the same Windows x64 desktop. Each process used a fresh profile, a one-second warmup, and a two-second stationary sample. The same three-page local fixture ran in every reading sample. The static and DLL variants were built from the same module implementation before the toolbar redesign. The original reader used an abort-on-panic release profile. Both refactored variants used unwinding so each side could contain panics at the native ABI.

| Variant | Empty window (median) | Reading window (median) | First PDF tile (median) | First print call (median) | Executable and runtime libraries |
| --- | ---: | ---: | ---: | ---: | ---: |
| Original reader | 61.3 ms | 70.0 ms | 135.7 ms | — | 19,706,368 bytes |
| Refactored, static printing | 44.0 ms | 33.2 ms | 48.1 ms | 0.018 ms | 22,219,776 bytes |
| Refactored, printing DLL | 36.2 ms | 46.5 ms | 75.6 ms | 1.64 ms | 22,443,520 bytes |

| Variant | Empty working set | Empty private resident | Empty private commit | Reading working set | Reading private resident | Reading private commit |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original reader | 27.68 MiB | 8.17 MiB | 9.02 MiB | 36.84 MiB | 15.46 MiB | 16.77 MiB |
| Refactored, static printing | 27.83 MiB | 8.13 MiB | 8.96 MiB | 37.24 MiB | 15.50 MiB | 16.82 MiB |
| Refactored, printing DLL | 27.70 MiB | 8.09 MiB | 8.93 MiB | 34.77 MiB | 13.05 MiB | 14.01 MiB |

Windows reported no matching GPU process counters. The DLL build's median stationary CPU was 0% of one core when empty and 0.72% with the PDF open. The DLL was absent from every startup and reading process module list. The DLL build's launch samples ranged from 29.5 to 188.2 ms. These are fresh processes with uncontrolled filesystem caches. One original baseline launch before the comparison took 570.4 ms.

The initial first-print probe measured module loading, ABI validation, and entry into the print code with an empty document. It excluded the then-current Windows dialog and spooler. Dynamic samples ranged from 1.44 to 1,691.70 ms. The DLL option cost 223,744 bytes of runtime payload versus static printing. The idle memory difference was small, and sample variation limits how much of the reading difference can be attributed to the DLL.

The 5 MiB idle and 25 MiB reading targets remain unmet when measured by total working set. The reading workload was below 25 MiB in both private resident memory and private commit. The run did not measure reboot-cold startup, GPU utilization, or presented frame rate.

## Memory after switching away from a scan

In two runs per build on November 19, 2026, TinyPDF visited all 13 pages of the same 119,288,725-byte image PDF, switched to the 501-page text fixture, and sampled process-private memory about one second later. Both builds used matching window sizes and default settings. Median private memory with the scan in the background fell from 22.9 MiB to 14.3 MiB. The change recycles native caches for eligible unedited documents after the new tab has rendered.

## Software renderer comparison

On November 19, 2026, the previous WGPU build and the current software build each opened the same generated 501-page PDF three times on this Windows host. Each run used a fresh profile and the build's default window size. The median figures below use a five-second warmup and approximately three seconds of stationary sampling.

| Metric | Previous WGPU build | Current software build |
| --- | ---: | ---: |
| Window startup | 94.1 ms | 47.7 ms |
| First PDF tile published | 2,047 ms | 83.7 ms |
| Working set | 175.3 MiB | 35.9 MiB |
| Private memory | 103.7 MiB | 14.9 MiB |
| Idle CPU (% of one core) | 0.50 | 0.00 |
| Windows shared GPU memory counter | 193.3 MiB | No process counter instance |

Windows also reported no dedicated GPU memory counter instance for the software build. The table covers a stationary window with one document. In a separate single run per build with two tabs, matching window sizes, and 30 wheel events at 100 ms intervals, scroll CPU was 5.1% of one core for WGPU and 3.6% for software. Other documents and memory attributed to the desktop compositor require separate measurements.

## Previous WGPU benchmark

Measurements from November 18, 2026 on Windows 11 build 26300 with an Intel Core i5-1155G7 and Intel Iris Xe. Chrome was version 157.0.8103.80 and Brave was 157.1.99.57.

### Stationary process measurements

Each row is the median of three fresh process launches with temporary profiles. The sample starts five seconds after the main window appears and lasts approximately three seconds. Startup measures process launch to a main window handle. TinyPDF separately measures time from its Rust entry point to publishing the first visible PDF tile. A short, stationary sample can still contain document loading and browser background activity.

Working set sums the resident pages attributed to each process in the reader's process tree, including repeated accounting of shared pages. Private memory reports private committed bytes. Windows GPU process counters reported zero dedicated bytes for these runs. Shared GPU memory is listed separately because it can overlap other accounting domains.

| Reader and workload | Window (ms) | First tile (ms) | Working set (MiB) | Sampled peak (MiB) | Private (MiB) | Shared GPU (MiB) | CPU (% of one core) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| TinyPDF default, empty | 111.8 | — | 160.0 | 160.4 | 90.7 | 185.0 | 0.00 |
| TinyPDF default, 501 pages | 58.2 | 2,389.9 | 167.8 | 167.8 | 96.9 | 185.2 | 0.00 |
| TinyPDF default, USGS | 68.1 | 2,217.9 | 166.9 | 169.1 | 97.9 | 196.4 | 0.98 |
| TinyPDF default, synthetic scan | 73.8 | 3,078.9 | 173.3 | 173.3 | 102.7 | 196.4 | 0.49 |
| Chrome, 501 pages | 466.9 | — | 822.4 | 822.4 | 421.4 | 39.8 | 0.49 |
| Brave, 501 pages | 663.0 | — | 666.1 | 666.1 | 351.8 | 41.0 | 16.68 |
| Chrome, USGS | 827.7 | — | 1,046.4 | 1,046.4 | 678.2 | 54.6 | 52.25 |
| Brave, USGS | 553.1 | — | 934.8 | 934.8 | 647.0 | 73.0 | 71.20 |

TinyPDF used one process in each sample. Its process working set was lower than both browsers on the matched documents, while shared GPU accounting was higher. The application remains above the provisional RAM targets. These warm launches establish window availability below one second on this host. The benchmark covered neither cold boots nor GPU evictions.

The generated 501-page text PDF is 186,906 bytes. The synthetic scan is 119,288,725 bytes. The USGS Circular 1296 PDF is 112,181,765 bytes. [USGS Circular 1296](https://pubs.usgs.gov/circ/2006/1296/)
## 0.2.0 hardening comparison

Measured on November 20, 2026 on Windows 11 build 26300, Intel Core i5-1155G7, with Rust 1.98.0 and the software renderer. Baseline was main at `cedbdd9`. The updated build was the 0.2.0 x64 installer payload. Each comparison below used one foreground run per build, a fresh profile, light theme, and the same 1024 × 720 window. Treat timing differences as observations from these runs.

The test sent 200 wheel events with seven reversals per workload, except the 501-page fixture, which received 400 events and 15 reversals. The starting and recovered page crops matched byte-for-byte in all eight compared runs. Recovery time measures from UI Automation observing page one again until the matching capture. It includes capture and polling overhead.

| Workload | Peak working set MiB, baseline → updated | Peak private commit MiB, baseline → updated | Private commit after stress MiB, baseline → updated | Scroll CPU seconds, baseline → updated |
|---|---:|---:|---:|---:|
| 3-page generated text, 1,408 bytes | 38.88 → 36.22 | 19.87 → 16.60 | 14.16 → 14.54 | 0.19 → 0.23 |
| 501-page generated text, 186,906 bytes | 40.85 → 40.91 | 19.05 → 20.70 | 17.18 → 16.27 | 2.28 → 1.89 |
| 13-page image scan, 119,288,725 bytes | 69.39 → 77.67 | 47.63 → 55.86 | 30.68 → 21.90 | 0.38 → 0.42 |
| USGS Circular 1296, 112,181,765 bytes | 85.82 → 83.11 | 63.44 → 60.72 | 37.71 → 33.38 | 2.06 → 1.98 |

The empty reader measured 7.43–7.53 MiB private commit across baseline runs and 7.45–7.50 MiB across updated runs. Empty-reader working set was approximately 27.7 MiB after warmup. The historical 30 MB scrolling peak did not reproduce as the total working set on these workloads. The scan run used less private commit after stress and more at its peak.

These counters cover the TinyPDF process, including Slint, the render worker, and PDFium. Working set includes resident private and shared pages. Private commit measures committed private memory. Peak counters cover the process lifetime. CPU time sums the reader's kernel and user time during wheel injection and checkpoint validation. The figures exclude the Python driver, desktop compositor, and separate GPU allocations. [Windows process memory counters](https://learn.microsoft.com/en-us/windows/win32/api/psapi/ns-psapi-process_memory_counters_ex2)

Run in an interactive desktop using Python with `Pillow`, `pywinauto`, and `pywin32` installed in a test environment. Use the same fixture, zoom, window size, and Windows display scale for both builds. Keep the reader in the foreground.

```powershell
./scripts/new-benchmark-pdf.ps1 -Output ./target/benchmark-501.pdf -Pages 501
python ./scripts/stress-windows.py ./target/release/tinypdf.exe ./target/benchmark-501.pdf
```
