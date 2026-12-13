mod annotations;
pub(crate) mod budget;
mod editing;

use editing::{Edit, TextTarget};

#[cfg(windows)]
use tinypdf_read_tools::{recognize, speak};

use crate::pdf::{
    Document, OutlineEntry, PageCoordinates, PdfError, Pdfium, Point, RasterRequest, Rasterizer,
    Rect, RenderRegion, Renderer,
};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
};

pub type TabId = u64;
pub const TILE: u32 = 1024;
pub const MAX_TILES: usize = 96;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Raster {
    pub tab: TabId,
    pub renderer: Renderer,
    pub page: usize,
    pub rotation: u8,
    pub revision: u64,
    pub full_width: u32,
    pub full_height: u32,
    pub x: u32,
    pub y: u32,
    pub preview: bool,
    pub thumbnail: bool,
}

impl Raster {
    pub fn bytes(self) -> usize {
        let region = self.region();
        region.width as usize * region.height as usize * 4
    }

    // A thin landscape page can fit in one tile's byte allowance.
    pub fn fits_one_buffer(width: u32, height: u32) -> bool {
        u64::from(width) * u64::from(height) <= u64::from(TILE).pow(2)
    }

    pub fn region(self) -> RenderRegion {
        let whole =
            self.x == 0 && self.y == 0 && Self::fits_one_buffer(self.full_width, self.full_height);
        RenderRegion {
            x: self.x,
            y: self.y,
            width: if whole {
                self.full_width
            } else {
                (self.full_width - self.x).min(TILE)
            },
            height: if whole {
                self.full_height
            } else {
                (self.full_height - self.y).min(TILE)
            },
            full_width: self.full_width,
            full_height: self.full_height,
        }
    }
}

pub enum Command {
    Open(
        TabId,
        PathBuf,
        Option<String>,
        Option<Arc<crate::links::DownloadedPdf>>,
    ),
    Close(TabId),
    Outline(TabId),
    Metadata(TabId),
    Search(TabId, u64, String),
    Gesture(TabId, usize, u8, Gesture),
    Copy(TabId),
    PageText(TabId, usize),
    #[cfg(windows)]
    Speak(TabId, usize),
    #[cfg(windows)]
    StopSpeech,
    Recognize(TabId, usize, u8, Option<(Point, Point)>),
    Undo(TabId, bool),
    EditorSelect(TabId, usize, u8, Point, u64),
    EditorReplace(TabId, u64, String),
    EditorDelete(TabId, u64),
    EditorInsert(TabId, usize, u8, Point, String),
    CompressCopy(TabId, PathBuf),
    EditorRotatePage(TabId, usize, bool),
    EditorExtractPage(TabId, usize, PathBuf),
    EditorUndo(TabId, bool),
    Save(TabId, PathBuf),
    #[cfg(windows)]
    PreparePrint(TabId, u64),
    #[cfg(windows)]
    PrintPreview(TabId, u64, u32, u8),
    #[cfg(windows)]
    Print(TabId, u64, crate::modules::PrintJob),
    Stop,
}

#[derive(Clone)]
pub struct Gesture {
    pub tool: String,
    pub points: Vec<Point>,
    pub color: [u8; 4],
    pub thickness: f32,
    pub text: String,
}

pub struct Match {
    pub page: usize,
    pub position: Point,
    pub parts: Vec<Rect>,
}

pub struct EditorSelection {
    pub page: usize,
    pub bounds: Rect,
    pub text: String,
}

pub enum Event {
    Opened(TabId, usize, (f32, f32)),
    OpenFailed(TabId, PdfError),
    Status(String),
    Dimensions(TabId, usize, Vec<(f32, f32)>),
    Tile(
        Raster,
        SharedPixelBuffer<Rgba8Pixel>,
        std::time::Duration,
        budget::Lease,
    ),
    TileFailed(Raster, PdfError),
    RasterFallback(Raster, PdfError),
    Outline(TabId, Vec<OutlineEntry>),
    Metadata(TabId, Vec<(String, String)>),
    Matches(TabId, u64, Vec<Match>, bool),
    SearchFailed(TabId, u64, PdfError),
    Selected(TabId, usize, Vec<Rect>),
    Recognized(TabId, Result<String, String>),
    PageText(TabId, Result<String, PdfError>),
    Coordinates(TabId, usize, u8, PageCoordinates),
    Edited(TabId, usize, bool),
    EditorSelection(TabId, u64, Option<EditorSelection>),
    EditorGeometry(TabId, usize),
    Compressed(TabId, PathBuf, Result<(u64, u64), PdfError>),
    EditorExtracted(TabId, PathBuf),
    EditorStatus(TabId, Result<(), PdfError>),
    TextChanged(TabId),
    Saved(TabId, PathBuf),
    SaveFailed(TabId, PdfError),
    Clipboard(String),
    AnnotationText(TabId, String),
    ActionDone(TabId),
    #[cfg(windows)]
    Printers(u64, Result<Vec<String>, String>),
    #[cfg(windows)]
    PrintPreview(u64, u32, Result<SharedPixelBuffer<Rgba8Pixel>, PdfError>),
    #[cfg(windows)]
    PrintFinished(u64, Result<(), String>),
}

#[derive(Default)]
struct Requests {
    commands: VecDeque<Command>,
    plan: Option<RenderPlan>,
}

struct RenderPlan {
    tab: TabId,
    generation: u64,
    queued: std::time::Instant,
    jobs: Vec<Raster>,
    visible: usize,
}

impl RenderPlan {
    fn permits_in_progress(&self, key: Raster) -> bool {
        let candidates = if self.visible == 0 {
            &self.jobs[..]
        } else {
            &self.jobs[..self.visible]
        };
        // A new gap takes precedence over sharpening a page already covered.
        if self.visible > 0 && candidates.first().is_some_and(|r| r.preview) && !key.preview {
            return false;
        }
        candidates.contains(&key)
    }

    fn complete(&mut self, key: Raster) -> bool {
        let Some(index) = self.jobs.iter().position(|job| *job == key) else {
            return false;
        };
        self.jobs.remove(index);
        self.visible -= usize::from(index < self.visible);
        true
    }
}

#[cfg(test)]
mod render_plan_tests {
    use super::*;

    #[test]
    fn landscape_pages_fit_without_exceeding_a_tile_allocation() {
        assert!(Raster::fits_one_buffer(1280, 720));
        assert!(!Raster::fits_one_buffer(1920, 1080));
        assert!(!Raster::fits_one_buffer(524288, 524288));
    }

    #[test]
    fn viewport_changes_promote_visible_tiles_and_cancel_obsolete_work() {
        let first = Raster {
            tab: 1,
            renderer: Renderer::Pdfium,
            page: 0,
            rotation: 0,
            revision: 0,
            full_width: 10,
            full_height: 10,
            x: 0,
            y: 0,
            preview: false,
            thumbnail: false,
        };
        let second = Raster { page: 1, ..first };
        let thumbnail = Raster {
            thumbnail: true,
            ..first
        };
        for generation in 0..2_000 {
            let (visible, prefetch) = if generation % 2 == 0 {
                (first, second)
            } else {
                (second, first)
            };
            let mut plan = RenderPlan {
                tab: 1,
                generation,
                queued: std::time::Instant::now(),
                jobs: vec![visible, prefetch, thumbnail],
                visible: 1,
            };
            let preview = Raster {
                preview: true,
                ..visible
            };
            plan.jobs.insert(0, preview);
            plan.visible += 1;
            assert!(!plan.permits_in_progress(visible));
            assert!(plan.permits_in_progress(preview));
            assert!(plan.complete(preview));
            assert!(plan.permits_in_progress(visible));
            assert!(!plan.permits_in_progress(prefetch));
            assert!(!plan.permits_in_progress(thumbnail));
            assert!(!plan.complete(Raster {
                revision: 1,
                ..visible
            }));
            assert!(!plan.complete(Raster { tab: 2, ..visible }));
            assert!(plan.complete(visible));
            assert!(plan.permits_in_progress(prefetch));
            assert!(plan.complete(prefetch));
            assert!(!plan.permits_in_progress(prefetch));
            assert!(plan.permits_in_progress(thumbnail));
        }
    }
}

pub struct Worker {
    queue: Arc<Mutex<Requests>>,
    epoch: Arc<AtomicU64>,
    wake: SyncSender<()>,
}

impl Worker {
    pub fn start(deliver: impl Fn(Event) + Send + 'static) -> std::io::Result<Self> {
        let queue = Arc::new(Mutex::new(Requests::default()));
        let epoch = Arc::new(AtomicU64::new(0));
        let (wake, receiver) = sync_channel(1);
        let worker_queue = queue.clone();
        let worker_epoch = epoch.clone();
        std::thread::Builder::new()
            .name("TinyPDF document".into())
            .spawn(move || {
                let engine = std::cell::OnceCell::new();
                let mut documents: HashMap<TabId, OpenDocument<'_>> = HashMap::new();
                let mut active = 0;
                let mut inactive_to_trim = None;
                #[cfg(windows)]
                let mut speech = None;
                let mut visible_left = 0usize;
                let mut generation = 0;
                let budget = Arc::new(budget::Budget::default());
                let trace = std::env::var_os("TINYPDF_RENDER_TRACE").is_some();
                let mut queued = std::time::Instant::now();
                let mut rasters = VecDeque::new();
                let mut coordinates = VecDeque::new();
                let mut renderer_key = None;
                let mut rasterizer = Rasterizer::default();
                let mut reported_fallback = false;
                loop {
                    let command = {
                        let mut request = worker_queue
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if let Some(plan) = request.plan.take() {
                            if active != plan.tab {
                                inactive_to_trim = Some(active);
                                coordinates.clear();
                                renderer_key = None;
                                rasterizer = Rasterizer::default();
                            }
                            active = plan.tab;
                            generation = plan.generation;
                            queued = plan.queued;
                            visible_left = plan.visible;
                            rasters = plan.jobs.into();
                        }
                        if visible_left > 0 && matches!(request.commands.front(),
                            Some(Command::Metadata(_) | Command::Outline(_))) {
                            None
                        } else {
                            request.commands.pop_front()
                        }
                    };
                    if let Some(command) = command {
                        if matches!(command, Command::Stop) {
                            return;
                        }
                        #[cfg(windows)]
                        match command {
                            Command::Speak(tab, page) => {
                                if let Some(document) = documents.get(&tab) {
                                    let result = document
                                        .document
                                        .page_text(page as u32)
                                        .map_err(|error| error.to_string())
                                        .and_then(|text| speak(&mut speech, &text));
                                    deliver(Event::Status(
                                        result
                                            .err()
                                            .unwrap_or_else(|| "Started reading this page.".into()),
                                    ));
                                }
                                continue;
                            }
                            Command::StopSpeech => {
                                if let Some(voice) = &speech {
                                    let _ = voice.speak("");
                                }
                                continue;
                            }
                            _ => {}
                        }
                        if matches!(command, Command::EditorRotatePage(..) | Command::EditorUndo(..) | Command::Undo(..)) {
                            coordinates.clear();
                        }
                        process(command, &engine, &mut documents, &deliver);
                        continue;
                    }
                    if let Some(key) = rasters.pop_front() {
                        visible_left = visible_left.saturating_sub(1);
                        if worker_epoch.load(Ordering::Relaxed) != generation {
                            continue;
                        }
                        if let Some(tab) = documents.get(&key.tab) {
                            let needs_coordinates =
                                !key.thumbnail && !coordinates.contains(&(key.page, key.rotation));
                            let region = key.region();
                            let Some(mut lease) = budget.reserve(key) else { continue };
                            if worker_epoch.load(Ordering::Relaxed) != generation { continue; }
                            let mut pixels =
                                SharedPixelBuffer::<Rgba8Pixel>::new(region.width, region.height);
                            if renderer_key != Some((key.tab, key.renderer)) {
                                renderer_key = Some((key.tab, key.renderer));
                                rasterizer = Rasterizer::default();
                                reported_fallback = false;
                            }
                            let cancel = || {
                                if worker_epoch.load(Ordering::Relaxed) == generation {
                                    return false;
                                }
                                // Give newly visible work precedence over speculative work.
                                worker_queue
                                    .lock()
                                    .unwrap()
                                    .plan
                                    .as_ref()
                                    .is_none_or(|plan| !plan.permits_in_progress(key))
                            };
                            let request = RasterRequest {
                                page: key.page as u32,
                                region,
                                rotation: key.rotation,
                                coordinates: needs_coordinates,
                                edited: key.revision != 0,
                            };
                            let started = std::time::Instant::now();
                            let result = rasterizer.render(
                                &tab.document,
                                key.renderer,
                                request,
                                pixels.make_mut_bytes(),
                                cancel,
                            );
                            let mut fallback = None;
                            let result = match result {
                                Err(error)
                                    if key.renderer != Renderer::Pdfium
                                        && !matches!(error, PdfError::Cancelled) =>
                                {
                                    fallback = Some(error);
                                    rasterizer.render(
                                        &tab.document,
                                        Renderer::Pdfium,
                                        request,
                                        pixels.make_mut_bytes(),
                                        cancel,
                                    )
                                }
                                result => result,
                            };
                            let cost = started.elapsed();
                            if trace {
                                eprintln!("raster page={} preview={} bytes={} queue_us={} raster_us={} cancelled={}", key.page, key.preview, key.bytes(), started.duration_since(queued).as_micros(), cost.as_micros(), matches!(result, Err(PdfError::Cancelled)));
                            }
                            match result {
                                Ok(position) => {
                                    let wanted = worker_queue
                                        .lock()
                                        .unwrap()
                                        .plan
                                        .as_mut()
                                        .is_none_or(|plan| plan.complete(key));
                                    if wanted {
                                        lease.ready = std::time::Instant::now();
                                        deliver(Event::Tile(key, pixels, cost, lease));
                                        if !reported_fallback && let Some(error) = fallback {
                                            reported_fallback = true;
                                            deliver(Event::RasterFallback(key, error));
                                        }
                                        if let Some(position) = position {
                                            if coordinates.len() == 32 {
                                                coordinates.pop_front();
                                            }
                                            coordinates.push_back((key.page, key.rotation));
                                            deliver(Event::Coordinates(
                                                key.tab,
                                                key.page,
                                                key.rotation,
                                                position,
                                            ));
                                        }
                                    }
                                }
                                Err(PdfError::Cancelled) => {}
                                Err(error) => deliver(Event::TileFailed(key, error)),
                            }
                        }
                        continue;
                    }
                    // Recycle the previous pristine document after the new viewport is rendered.
                    if let Some(id) = inactive_to_trim.take()
                        && let Some(tab) = documents.get(&id)
                    {
                        tab.document.release_raster_page();
                        tab.document.recycle_stream_cache(4 * 1024 * 1024);
                    }
                    if let Some(tab) = documents.get_mut(&active) {
                        if let Some(search) = &mut tab.search {
                            let count = tab.document.page_count();
                            if search.page < count {
                                let page = search.page;
                                match tab.document.search_page_up_to(
                                    page,
                                    &search.query,
                                    20_000usize.saturating_sub(search.count),
                                ) {
                                    Ok(matches) => {
                                        let coordinates = if matches.is_empty() {
                                            None
                                        } else {
                                            tab.document.page_coordinates(page, 0).ok()
                                        };
                                        for parts in matches {
                                            if let Some(rect) = bounds(&parts) {
                                                search.pending.push(Match {
                                                    page: page as usize,
                                                    position: coordinates.map_or(
                                                        Point::default(),
                                                        |coords| {
                                                            coords.from_pdf(Point {
                                                                x: rect.left,
                                                                y: rect.top,
                                                            })
                                                        },
                                                    ),
                                                    parts,
                                                });
                                                search.count += 1;
                                                if search.count >= 20_000 {
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    Err(error) => {
                                        deliver(Event::SearchFailed(active, search.token, error));
                                        search.page = count;
                                    }
                                }
                                search.page = search.page.saturating_add(1);
                                let done = search.page >= count || search.count >= 20_000;
                                if done
                                    || search.pending.len() >= 64
                                    || (search.page <= 4 && !search.pending.is_empty())
                                {
                                    deliver(Event::Matches(
                                        active,
                                        search.token,
                                        std::mem::take(&mut search.pending),
                                        done,
                                    ));
                                }
                                if done {
                                    tab.search = None;
                                }
                                continue;
                            }
                        }
                        let count = tab.document.page_count() as usize;
                        if tab.next_size < count {
                            let page = tab.next_size;
                            tab.sizes.push(
                                tab.document
                                    .page_size(page as u32)
                                    .unwrap_or(tab.first_size),
                            );
                            tab.next_size += 1;
                            if tab.sizes.len() >= 48 || tab.next_size == count {
                                let first = tab.next_size - tab.sizes.len();
                                deliver(Event::Dimensions(
                                    active,
                                    first,
                                    std::mem::take(&mut tab.sizes),
                                ));
                            }
                            continue;
                        }
                    }
                    // Release decoded image resources once the burst is complete.
                    // Keep the parsed page across all adjacent regions in the burst.
                    if let Some(tab) = documents.get(&active) {
                        tab.document.release_raster_page();
                    }
                    if receiver.recv().is_err() {
                        return;
                    }
                }
            })?;
        Ok(Self { queue, epoch, wake })
    }

    pub fn send(&self, command: Command) {
        let mut requests = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Command::Search(tab, ..) = &command {
            requests
                .commands
                .retain(|queued| !matches!(queued, Command::Search(id, ..) if id == tab));
        }
        requests.commands.push_back(command);
        let _ = self.wake.try_send(());
    }

    pub fn render(&self, tab: TabId, mut jobs: Vec<Raster>, visible: usize) {
        // Keep first occurrence in priority order. Never let speculative jobs displace visible work.
        let mut seen = std::collections::HashSet::new();
        let mut unique_visible = 0;
        let mut index = 0;
        jobs.retain(|key| {
            let fresh = seen.insert(*key);
            unique_visible += usize::from(fresh && index < visible);
            index += 1;
            fresh
        });
        jobs.truncate(2 * MAX_TILES + 24);
        let visible = unique_visible.min(jobs.len());
        let mut requests = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let epoch = self.epoch.fetch_add(1, Ordering::Relaxed) + 1;
        requests.plan = Some(RenderPlan {
            tab,
            generation: epoch,
            queued: std::time::Instant::now(),
            jobs,
            visible,
        });
        let _ = self.wake.try_send(());
    }
}

struct Search {
    token: u64,
    query: String,
    page: u32,
    count: usize,
    pending: Vec<Match>,
}

struct OpenDocument<'a> {
    // Drop history with detached native objects before closing the document.
    undo: VecDeque<Edit>,
    redo: Vec<Edit>,
    document: Document<'a>,
    deliver: &'a dyn Fn(Event),
    _downloaded: Option<Arc<crate::links::DownloadedPdf>>,
    first_size: (f32, f32),
    next_size: usize,
    sizes: Vec<(f32, f32)>,
    search: Option<Search>,
    selection: String,
    text_target: Option<TextTarget>,
    sequence: u64,
    revision: u64,
    saved: u64,
}

fn process<'a>(
    command: Command,
    engine: &'a std::cell::OnceCell<Pdfium>,
    tabs: &mut HashMap<TabId, OpenDocument<'a>>,
    deliver: &'a dyn Fn(Event),
) {
    let id = match &command {
        Command::Open(id, ..)
        | Command::Close(id)
        | Command::Outline(id)
        | Command::Metadata(id)
        | Command::Search(id, ..)
        | Command::Gesture(id, ..)
        | Command::Copy(id)
        | Command::PageText(id, ..)
        | Command::Recognize(id, ..)
        | Command::Undo(id, ..)
        | Command::EditorSelect(id, ..)
        | Command::EditorReplace(id, ..)
        | Command::EditorDelete(id, ..)
        | Command::EditorInsert(id, ..)
        | Command::CompressCopy(id, ..)
        | Command::EditorRotatePage(id, ..)
        | Command::EditorExtractPage(id, ..)
        | Command::EditorUndo(id, ..)
        | Command::Save(id, ..) => *id,
        #[cfg(windows)]
        Command::PreparePrint(id, ..) | Command::PrintPreview(id, ..) | Command::Print(id, ..) => {
            *id
        }
        #[cfg(windows)]
        Command::Speak(..) | Command::StopSpeech => return,
        Command::Stop => return,
    };
    if let Command::Open(_, path, password, downloaded) = command {
        if engine.get().is_none() {
            match Pdfium::load() {
                Ok(pdfium) => {
                    let _ = engine.set(pdfium);
                }
                Err(error) => {
                    deliver(Event::OpenFailed(id, error));
                    return;
                }
            }
        }
        let opened = std::time::Instant::now();
        let result = engine
            .get()
            .expect("PDFium was just initialized")
            .open(&path, password.as_deref());
        match result {
            Ok(document) => {
                let count = document.page_count() as usize;
                let first_size = document.page_size(0).unwrap_or((612., 792.));
                tabs.insert(
                    id,
                    OpenDocument {
                        document,
                        deliver,
                        _downloaded: downloaded,
                        first_size,
                        next_size: 1,
                        sizes: Vec::new(),
                        search: None,
                        selection: String::new(),
                        undo: VecDeque::new(),
                        redo: Vec::new(),
                        text_target: None,
                        sequence: 0,
                        revision: 0,
                        saved: 0,
                    },
                );
                if std::env::var_os("TINYPDF_RENDER_TRACE").is_some() {
                    eprintln!("open_us={} pages={count}", opened.elapsed().as_micros());
                }
                deliver(Event::Opened(id, count, first_size));
            }
            Err(error) => deliver(Event::OpenFailed(id, error)),
        }
        return;
    }
    if matches!(command, Command::Close(_)) {
        tabs.remove(&id);
        return;
    }
    let Some(tab) = tabs.get_mut(&id) else { return };
    let action = matches!(
        command,
        Command::Gesture(..)
            | Command::Undo(..)
            | Command::EditorReplace(..)
            | Command::EditorDelete(..)
            | Command::EditorInsert(..)
            | Command::CompressCopy(..)
            | Command::EditorRotatePage(..)
            | Command::EditorExtractPage(..)
            | Command::EditorUndo(..)
    );
    let result = match command {
        Command::Outline(_) => {
            deliver(Event::Outline(id, tab.document.outline()));
            Ok(())
        }
        Command::Metadata(_) => {
            deliver(Event::Metadata(id, tab.document.metadata()));
            Ok(())
        }
        Command::Search(_, token, query) => {
            if query.is_empty() {
                tab.search = None;
            } else {
                tab.search = Some(Search {
                    token,
                    query,
                    page: 0,
                    count: 0,
                    pending: Vec::new(),
                });
            }
            Ok(())
        }
        Command::Gesture(_, page, rotation, gesture) => tab.gesture(id, page, rotation, gesture),
        Command::Recognize(_, page, rotation, region) => {
            deliver(Event::Recognized(
                id,
                recognize(&tab.document, page as u32, rotation, region),
            ));
            Ok(())
        }
        Command::PageText(_, page) => {
            deliver(Event::PageText(id, tab.document.page_text(page as u32)));
            Ok(())
        }
        Command::Copy(_) => {
            if !tab.selection.is_empty() {
                deliver(Event::Clipboard(tab.selection.clone()));
            }
            Ok(())
        }
        Command::Undo(_, redo) => tab.replay(id, redo),
        Command::EditorSelect(_, page, rotation, point, request) => {
            if let Err(error) = tab.select_text(id, page, rotation, point, request) {
                deliver(Event::EditorSelection(id, request, None));
                deliver(Event::EditorStatus(id, Err(error)));
            }
            Ok(())
        }
        Command::EditorReplace(_, request, text) => {
            let result = tab.replace_text(id, request, &text);
            deliver(Event::EditorStatus(id, result));
            Ok(())
        }
        Command::EditorDelete(_, request) => {
            let result = tab.delete_text(id, request);
            deliver(Event::EditorStatus(id, result));
            Ok(())
        }
        Command::EditorInsert(_, page, rotation, point, text) => {
            let result = tab.insert_text(id, page, rotation, point, &text);
            deliver(Event::EditorStatus(id, result));
            Ok(())
        }
        Command::CompressCopy(_, path) => {
            let result = tab.document.compress_copy(&path);
            deliver(Event::Compressed(id, path, result));
            Ok(())
        }
        Command::EditorRotatePage(_, page, clockwise) => {
            let result = tab.rotate_page(id, page, clockwise);
            deliver(Event::EditorStatus(id, result));
            Ok(())
        }
        Command::EditorExtractPage(_, page, path) => {
            let result = tab.document.extract_pages(&[page as u32], &path);
            let exported = result.is_ok();
            deliver(Event::EditorStatus(id, result));
            if exported {
                deliver(Event::EditorExtracted(id, path));
            }
            Ok(())
        }
        Command::EditorUndo(_, redo) => {
            let result = tab.replay(id, redo);
            deliver(Event::EditorStatus(id, result));
            Ok(())
        }
        Command::Save(_, path) => {
            match tab.document.save_as(&path) {
                Ok(()) => {
                    tab.saved = tab.revision;
                    deliver(Event::Saved(id, path));
                }
                Err(error) => deliver(Event::SaveFailed(id, error)),
            }
            Ok(())
        }
        #[cfg(windows)]
        Command::PreparePrint(_, token) => {
            let result = if tab.document.can_print() {
                crate::modules::printers()
            } else {
                Err("This PDF does not allow printing.".into())
            };
            deliver(Event::Printers(token, result));
            Ok(())
        }
        #[cfg(windows)]
        Command::PrintPreview(_, token, page, rotation) => {
            deliver(Event::PrintPreview(
                token,
                page,
                print_preview(&tab.document, page, rotation),
            ));
            Ok(())
        }
        #[cfg(windows)]
        Command::Print(_, token, job) => {
            deliver(Event::PrintFinished(token, job.print(&tab.document)));
            Ok(())
        }
        _ => Ok(()),
    };
    if let Err(error) = result {
        deliver(Event::Status(error.to_string()));
    }
    if action {
        deliver(Event::ActionDone(id));
    }
}

// The print panel requests just one bounded image at a time, using the same
// PDFium session, annotations, form widgets and rotation as the print job.
#[cfg(windows)]
fn print_preview(
    document: &Document<'_>,
    page: u32,
    rotation: u8,
) -> Result<SharedPixelBuffer<Rgba8Pixel>, PdfError> {
    if !document.can_print() {
        return Err(PdfError::Invalid("This PDF does not allow printing."));
    }
    let (mut width, mut height) = document.page_size(page)?;
    if rotation % 2 != 0 {
        std::mem::swap(&mut width, &mut height);
    }
    let scale = 900. / width.max(height);
    let width = (width * scale).round().clamp(1., 900.) as u32;
    let height = (height * scale).round().clamp(1., 900.) as u32;
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    document.render_rgba(
        page,
        width,
        height,
        rotation,
        pixels.make_mut_bytes(),
        || false,
    )?;
    Ok(pixels)
}

fn bounds(parts: &[Rect]) -> Option<Rect> {
    let first = *parts.first()?;
    Some(parts.iter().skip(1).fold(first, |bounds, rect| Rect {
        left: bounds.left.min(rect.left),
        top: bounds.top.max(rect.top),
        right: bounds.right.max(rect.right),
        bottom: bounds.bottom.min(rect.bottom),
    }))
}
#[cfg(not(windows))]
fn recognize(_: &Document<'_>, _: u32, _: u8, _: Option<(Point, Point)>) -> Result<String, String> {
    Err("Image text extraction is available on Windows.".into())
}
