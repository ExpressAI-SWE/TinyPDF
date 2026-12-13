use super::{
    App, MainWindow, PageSlot, PageTile, Raster, SidebarItem, SidebarMode, Tab, feedback::overlay,
};
use crate::{
    layout::Placement,
    pdf::Renderer,
    reading::{Mode, Zoom},
    worker::TILE,
};
use slint::{ComponentHandle, Image, Model, VecModel};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use super::MAX_TILES;

fn view_ready(
    plan: &[Raster],
    coverage: &[Raster],
    pages: &[PageSlot],
    tiles: &[PageTile],
) -> bool {
    tiles.len() == plan.len()
        && plan.iter().zip(tiles).all(|(key, tile)| {
            tile.bitmap != Image::default()
                || coverage.iter().zip(pages).any(|(page, slot)| {
                    page.page == key.page && (slot.failed || slot.coverage != Image::default())
                })
        })
}

fn predict_distance(delta: f32, elapsed: Duration, cost: Duration, height: f32) -> f32 {
    if elapsed.is_zero() {
        return 0.;
    }
    (delta.abs() * cost.as_secs_f32() / elapsed.as_secs_f32()).min(height.max(0.) * 2.)
}

fn predicted_pages(
    first: usize,
    last: usize,
    count: usize,
    forward: bool,
    depth: usize,
) -> impl Iterator<Item = usize> {
    (1..=depth)
        .map(move |step| (forward, step))
        .chain([(!forward, 1)])
        .filter_map(move |(forward, step)| {
            if forward {
                last.checked_add(step)
            } else {
                first.checked_sub(step)
            }
        })
        .filter(move |page| *page < count)
}

const MAX_TILE_AXIS: u32 = 512 * 1024;
// A discrete wheel notch should span several screen refreshes. Small
// precision-trackpad deltas are already interpolated by the input device.
const WHEEL_DURATION: Duration = Duration::from_millis(112);

pub(super) struct WheelMotion {
    start: f32,
    target: f32,
    time: Instant,
}

// Accumulate wheel notches in the current direction only. A reversal
// should move from the displayed position, not chase the previous target.
fn wheel_target(start: f32, previous: Option<f32>, delta: f32, max: f32) -> f32 {
    let base = previous
        .filter(|target| (*target - start) * delta > 0.)
        .unwrap_or(start);
    (base + delta).clamp(0., max)
}

impl App {
    pub(super) fn relayout(&mut self, ui: &MainWindow) {
        self.stop_wheel_motion();
        if let Some(index) = self.active {
            let tab = &self.tabs[index];
            self.layout.rebuild(&tab.sizes, &tab.reading, self.viewport);
            self.scroll.0 = tab
                .horizontal
                .unwrap_or((self.layout.width - self.viewport.0) / 2.)
                .clamp(0., (self.layout.width - self.viewport.0).max(0.));
            self.scroll.1 =
                self.layout
                    .position(tab.reading.page, tab.reading.fraction, self.viewport.1);
            let percent = 100. * self.layout.scale * (72. / 96.);
            ui.set_zoom_percent(percent);
            ui.set_zoom_label(format!("{percent:.0}%").into());
        }
        self.refresh(ui, true);
    }

    pub(super) fn go_to(&mut self, ui: &MainWindow, page: usize) {
        self.stop_wheel_motion();
        let Some(index) = self.active else { return };
        let tab = &mut self.tabs[index];
        if tab.sizes.is_empty() {
            return;
        }
        let page = page.min(tab.sizes.len() - 1);
        if page != tab.reading.page {
            self.scroll_forward = page > tab.reading.page;
        }
        let rebuild = tab.reading.mode != Mode::Continuous && page != tab.reading.page;
        tab.reading.page = page;
        tab.reading.fraction = 0.;
        ui.set_page_number((page + 1) as i32);
        if rebuild {
            self.relayout(ui);
        } else {
            self.scroll.1 = self.layout.position(page, 0., self.viewport.1);
            self.refresh(ui, true);
        }
        self.save_later();
    }

    pub(super) fn zoom(&mut self, ui: &MainWindow, zoom: Zoom) {
        let Some(index) = self.active else { return };
        let tab = &mut self.tabs[index];
        if tab.reading.zoom == zoom {
            return;
        }
        tab.reading.zoom = zoom;
        tab.horizontal = None;
        self.relayout(ui);
        self.save_later();
    }

    pub(super) fn document_wheel(&mut self, ui: &MainWindow, x: f32, y: f32, zoom: bool) {
        let animate = !zoom
            && x == 0.
            && (60. ..=240.).contains(&y.abs())
            && self.active.is_some_and(|index| {
                self.tabs[index].opened() && self.tabs[index].reading.mode == Mode::Continuous
            })
            && self
                .settings
                .smooth_scroll
                .unwrap_or_else(crate::platform::animate_scroll);
        if !animate {
            self.wheel(ui, x, y, zoom);
            return;
        }
        let start = self.scroll.1;
        let target = wheel_target(
            start,
            self.wheel_motion.as_ref().map(|m| m.target),
            -y,
            (self.layout.height - self.viewport.1).max(0.),
        );
        if target == start {
            self.stop_wheel_motion();
            return;
        }
        // Respond to the input now, rather than waiting for the timer's first tick.
        // Only advance a fraction of the new input, never the accumulated backlog.
        let initial = start + (target - start).clamp(-y.abs(), y.abs()) / 6.;
        self.wheel_motion = Some(WheelMotion {
            start: initial,
            target,
            time: Instant::now(),
        });
        self.scroll_forward = initial > start;
        self.scroll.1 = initial;
        if let Some(index) = self.active {
            self.scroll_changed(ui, index);
        }
        if !self.wheel_timer.running() {
            self.wheel_timer.start(
                slint::TimerMode::Repeated,
                Duration::from_millis(12),
                || {
                    super::with_ui(|app, ui| app.advance_wheel(ui));
                },
            );
        }
    }

    fn advance_wheel(&mut self, ui: &MainWindow) {
        let (Some(index), Some(motion)) = (self.active, &self.wheel_motion) else {
            self.stop_wheel_motion();
            return;
        };
        let progress = (motion.time.elapsed().as_secs_f32() / WHEEL_DURATION.as_secs_f32()).min(1.);
        let top = if progress == 1. {
            motion.target
        } else {
            motion.start + (motion.target - motion.start) * (1. - (1. - progress).powi(2))
        };
        if top != self.scroll.1 {
            self.scroll_forward = top > self.scroll.1;
            self.scroll.1 = top;
            self.scroll_changed(ui, index);
        }
        if progress == 1. {
            self.stop_wheel_motion();
        }
    }

    pub(super) fn stop_wheel_motion(&mut self) {
        self.wheel_motion = None;
        self.wheel_timer.stop();
    }

    pub(super) fn wheel(&mut self, ui: &MainWindow, x: f32, y: f32, zoom: bool) {
        self.stop_wheel_motion();
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let Some(index) = self.active else { return };
        if zoom {
            let scale = (self.layout.scale * (72. / 96.) * (y / 540.).exp()).clamp(0.1, 8.);
            self.zoom(ui, Zoom::Fixed(scale));
            return;
        }
        let old_scroll = self.scroll;
        self.scroll.0 =
            (self.scroll.0 - x).clamp(0., (self.layout.width - self.viewport.0).max(0.));
        self.scroll.1 =
            (self.scroll.1 - y).clamp(0., (self.layout.height - self.viewport.1).max(0.));
        if old_scroll == self.scroll {
            if y.abs() > 20.
                && self.tabs[index].reading.mode != Mode::Continuous
                && (if y > 0. {
                    self.scroll.1 <= 0.
                } else {
                    self.scroll.1 >= (self.layout.height - self.viewport.1).max(0.)
                })
            {
                self.step(ui, if y > 0. { -1 } else { 1 });
            }
        } else {
            if self.scroll.1 != old_scroll.1 {
                self.scroll_forward = self.scroll.1 > old_scroll.1;
            }
            self.scroll_changed(ui, index);
        }
    }

    pub(super) fn scroll_to(&mut self, ui: &MainWindow, fraction: f32) {
        self.stop_wheel_motion();
        if let Some(index) = self.active
            && fraction.is_finite()
        {
            let top = fraction.clamp(0., 1.) * (self.layout.height - self.viewport.1).max(0.);
            if top != self.scroll.1 {
                self.scroll_forward = top > self.scroll.1;
                self.scroll.1 = top;
                self.scroll_changed(ui, index);
            }
        }
    }

    pub(super) fn center_on(&mut self, ui: &MainWindow, page: usize, position: crate::pdf::Point) {
        self.stop_wheel_motion();
        let Some(index) = self.active else { return };
        let Some(item) = self
            .layout
            .visible(self.scroll.1, self.viewport.1)
            .iter()
            .find(|item| item.page == page)
        else {
            return;
        };
        self.scroll.0 = (item.x + item.width * position.x - self.viewport.0 * 0.5)
            .clamp(0., (self.layout.width - self.viewport.0).max(0.));
        self.scroll.1 = (item.y + item.height * position.y - self.viewport.1 * 0.36)
            .clamp(0., (self.layout.height - self.viewport.1).max(0.));
        let reading = &mut self.tabs[index].reading;
        reading.fraction = ((self.scroll.1 + 16. - item.y) / item.height).clamp(0., 1.);
        self.tabs[index].horizontal = Some(self.scroll.0);
        self.refresh(ui, true);
    }

    fn scroll_changed(&mut self, ui: &MainWindow, index: usize) {
        let tab = &mut self.tabs[index];
        tab.horizontal = Some(self.scroll.0);
        if tab.reading.mode == Mode::Continuous {
            if let Some((page, fraction)) = self.layout.anchor(self.scroll.1) {
                if tab.reading.page != page {
                    tab.reading.page = page;
                    ui.set_page_number((page + 1) as i32);
                }
                tab.reading.fraction = fraction;
            }
        } else if let Some(item) = self
            .layout
            .pages
            .iter()
            .find(|item| item.page == tab.reading.page)
        {
            tab.reading.fraction = ((self.scroll.1 + 16. - item.y) / item.height).clamp(0., 1.);
        }
        // Move content and schedule newly exposed pixels in the same UI turn.
        // Full-page rasters already cover every position within their page.
        let visible = self.layout.visible(self.scroll.1, self.viewport.1);
        let same_direction = self
            .motion_sample
            .is_some_and(|(_, y)| (self.scroll.1 > y) == self.scroll_forward);
        if !self.staging
            && same_direction
            && tab.reading.mode == Mode::Continuous
            && self.plan.len() == visible.len()
            && self.plan.iter().zip(visible).all(|(key, item)| {
                key.page == item.page
                    && Raster::fits_one_buffer(key.full_width, key.full_height)
                    && item.x < self.scroll.0 + self.viewport.0
                    && item.x + item.width > self.scroll.0
                    && item.y < self.scroll.1 + self.viewport.1
                    && item.y + item.height > self.scroll.1
            })
        {
            self.sync_scroll(ui);
        } else {
            self.refresh_viewport(ui, true, true);
        }
        self.save_later();
    }

    pub(super) fn step(&mut self, ui: &MainWindow, delta: isize) {
        if let Some(index) = self.active {
            let reading = &self.tabs[index].reading;
            let page = if reading.mode == Mode::Spread {
                reading.page / 2 * 2
            } else {
                reading.page
            };
            let delta = if reading.mode == Mode::Spread {
                delta * 2
            } else {
                delta
            };
            let target = page.saturating_add_signed(delta);
            if target < self.tabs[index].sizes.len() {
                self.go_to(ui, target);
            }
        }
    }

    pub(super) fn rebuild_rail(&mut self, ui: &MainWindow) {
        let Some(index) = self.active else { return };
        let tab = &self.tabs[index];
        if !self.settings.sidebar {
            self.rail = Rc::default();
            ui.set_sidebar_items(self.rail.clone().into());
            return;
        }
        let items = match self.sidebar_mode {
            SidebarMode::Thumbnails => (0..tab.sizes.len())
                .map(|page| SidebarItem {
                    label: format!("Page {}", page + 1).into(),
                    page: page as i32,
                    thumbnail: Image::default(),
                })
                .collect::<Vec<_>>(),
            SidebarMode::Outline => tab
                .outline
                .iter()
                .flatten()
                .filter_map(|entry| {
                    entry.page.map(|page| SidebarItem {
                        label: format!(
                            "{}{}",
                            "  ".repeat(entry.depth.min(8) as usize),
                            entry.title
                        )
                        .into(),
                        page: page as i32,
                        thumbnail: Image::default(),
                    })
                })
                .collect(),
            SidebarMode::Bookmarks => tab
                .reading
                .bookmarks
                .iter()
                .map(|&page| SidebarItem {
                    label: format!("Page {}", page + 1).into(),
                    page: page as i32,
                    thumbnail: Image::default(),
                })
                .collect(),
        };
        self.rail = Rc::new(VecModel::from(items));
        ui.set_sidebar_items(self.rail.clone().into());
    }

    pub(super) fn sidebar_visible(&mut self, ui: &MainWindow, start: usize, end: usize) {
        let range = start..end.max(start).min(start + 24);
        if self.rail_range == range {
            return;
        }
        for old in self.rail_range.clone().filter(|old| !range.contains(old)) {
            if let Some(mut row) = self.rail.row_data(old)
                && row.thumbnail != Image::default()
            {
                row.thumbnail = Image::default();
                self.rail.set_row_data(old, row);
            }
        }
        self.rail_range = range;
        self.refresh(ui, true);
    }

    pub(super) fn refresh(&mut self, ui: &MainWindow, schedule: bool) {
        self.refresh_viewport(ui, schedule, false);
    }

    pub(super) fn try_present(&mut self, ui: &MainWindow) {
        if self.staging
            && view_ready(
                &self.plan,
                &self.coverage,
                &self.pages.iter().collect::<Vec<_>>(),
                &self.tiles.iter().collect::<Vec<_>>(),
            )
        {
            self.publish_view(ui);
        }
    }

    pub(super) fn publish_view(&mut self, ui: &MainWindow) {
        if self.staging {
            ui.set_pages(self.pages.clone().into());
            ui.set_tiles(self.tiles.clone().into());
            ui.set_view_pending(false);
            ui.set_waiting_first(false);
            self.staging = false;
        }
        self.presented.clone_from(&self.coverage);
        self.sync_scroll(ui);
    }

    fn sync_scroll(&self, ui: &MainWindow) {
        ui.set_document_scroll_x(self.scroll.0);
        ui.set_document_scroll_y(self.scroll.1);
        ui.set_scroll_visible_fraction((self.viewport.1 / self.layout.height.max(1.)).min(1.));
        ui.set_scroll_progress(self.scroll.1 / (self.layout.height - self.viewport.1).max(1.));
    }

    fn refresh_viewport(&mut self, ui: &MainWindow, schedule: bool, scrolling: bool) {
        let Some(index) = self.active else { return };
        let tab = &self.tabs[index];
        let renderer = self.settings.renderer;
        let scale = ui.window().scale_factor();
        // Page and tile positions are in document space. Moving the viewport
        // changes two bindings without replacing stationary image model rows.
        let mut old_slots = self.pages.iter().peekable();
        let mut slots = Vec::new();
        let mut plan = Vec::new();
        let mut tiles = Vec::new();
        let visible = if tab.opened() {
            self.layout.visible(self.scroll.1, self.viewport.1)
        } else {
            &[]
        };
        let now = Instant::now();
        let ahead = if scrolling {
            self.motion_sample
                .replace((now, self.scroll.1))
                .map_or(0., |(then, y)| {
                    predict_distance(
                        self.scroll.1 - y,
                        now.duration_since(then),
                        self.raster_cost,
                        self.viewport.1,
                    )
                })
        } else {
            self.motion_sample = Some((now, self.scroll.1));
            0.
        };
        let mut coverage = Vec::new();
        let mut view_bytes = 0;
        for item in visible {
            let x = item.x - self.scroll.0;
            let y = item.y - self.scroll.1;
            if x >= self.viewport.0
                || x + item.width <= 0.
                || y >= self.viewport.1
                || y + item.height <= 0.
            {
                continue;
            }
            let page = item.page as i32;
            while old_slots.peek().is_some_and(|slot| slot.page < page) {
                old_slots.next();
            }
            // Selection and search events refresh their overlays separately.
            // During a scroll, reuse the same image while that page is visible.
            let previous = old_slots.peek().filter(|slot| slot.page == page);
            if plan.len() >= MAX_TILES {
                break;
            }
            let preview = preview_key(tab, renderer, item.page);
            coverage.push(preview);
            slots.push(PageSlot {
                coverage: self.previews.get(preview).unwrap_or_default(),
                failed: false,
                page,
                x: item.x,
                y: item.y,
                width: item.width,
                height: item.height,
                overlay: match previous {
                    Some(slot) if scrolling => slot.overlay.clone(),
                    _ => overlay(tab, *item, self.drag.as_ref()),
                },
            });
            let (width, height) =
                raster_size(item.width * scale, item.height * scale, MAX_TILE_AXIS);
            let per_x = width as f32 / item.width;
            let per_y = height as f32 / item.height;
            if Raster::fits_one_buffer(width, height) && plan.len() < MAX_TILES {
                let key = page_tile(tab, renderer, item.page, (width, height), 0, 0);
                view_bytes += key.bytes();
                plan.push(key);
                tiles.push(PageTile {
                    x: item.x,
                    y: item.y,
                    width: item.width,
                    height: item.height,
                    bitmap: Image::default(),
                });
                continue;
            }
            let left = ((-x * per_x).max(0.) as u32 / TILE) * TILE;
            let top = ((-y * per_y).max(0.) as u32 / TILE) * TILE;
            let right = ((self.viewport.0 - x) * per_x).ceil().min(width as f32) as u32;
            let bottom = ((self.viewport.1 - y) * per_y).ceil().min(height as f32) as u32;
            for row in (top..bottom).step_by(TILE as usize) {
                for col in (left..right).step_by(TILE as usize) {
                    if plan.len() >= MAX_TILES {
                        break;
                    }
                    let key = page_tile(tab, renderer, item.page, (width, height), col, row);
                    let region = key.region();
                    view_bytes += region.width as usize * region.height as usize * 4;
                    plan.push(key);
                    tiles.push(PageTile {
                        x: item.x + col as f32 / per_x,
                        y: item.y + row as f32 / per_y,
                        width: region.width as f32 / per_x,
                        height: region.height as f32 / per_y,
                        bitmap: Image::default(),
                    });
                }
                if plan.len() >= MAX_TILES {
                    break;
                }
            }
        }
        // Always fit the visible tiles, with a small reuse budget on smaller windows.
        let compact = tab.reading.mode == Mode::Continuous
            && !self.fullscreen
            && plan
                .iter()
                .all(|r| Raster::fits_one_buffer(r.full_width, r.full_height));
        let reserve = if self.settings.memory_saver {
            2 * 1024 * 1024
        } else if compact {
            // Keep a small working set when nearby pages can be predicted exactly.
            4 * 1024 * 1024
        } else {
            super::RASTER_CACHE_BYTES
        };
        let cache_limit = view_bytes.max(reserve);
        let mut fallback_room = super::PREVIEW_BYTES;
        self.failed.retain(|key, _| {
            coverage.contains(key)
                || plan.contains(key)
                || (key.thumbnail && self.rail_range.contains(&key.page))
        });
        let mut requested = Vec::new();
        for (slot, key) in slots.iter_mut().zip(&coverage) {
            let regions = plan.iter().filter(|r| r.page == key.page);
            let split = regions.clone().nth(1).is_some();
            let missing = regions.clone().any(|r| !self.cache.contains(*r));
            if !missing {
                slot.coverage = Image::default();
            } else if slot.coverage == Image::default()
                && let Some((image, bytes)) = self.cache.whole_page(Raster {
                    preview: false,
                    ..*key
                })
                && bytes <= fallback_room
            {
                fallback_room -= bytes;
                slot.coverage = image;
            }
            slot.failed = regions.clone().any(|r| self.failed.get(r) == Some(&2));
            // A fast scroll may reveal only a narrow strip of a large page.
            // Prefer complete coverage if the predicted movement spans a viewport.
            let moving_fast = ahead >= self.viewport.1.max(1.);
            if (split
                || (moving_fast
                    && regions
                        .clone()
                        .any(|r| !Raster::fits_one_buffer(r.full_width, r.full_height))))
                && slot.coverage == Image::default()
                && self.failed.get(key).copied().unwrap_or(0) < 2
                && missing
            {
                requested.push(*key);
            }
        }
        self.cache.set_limit(cache_limit, &plan);
        self.coverage = coverage;
        for (&key, tile) in plan.iter().zip(&mut tiles) {
            if let Some(image) = self.cache.get(key) {
                tile.bitmap = image;
            } else {
                // Never display pixels from before a deletion or rotation.
                if self.failed.get(&key).copied().unwrap_or(0) < 2 {
                    requested.push(key);
                }
            }
        }
        // Commit the initial refinement together on fit-page slides. During
        // panning, keep already sharp pixels while the leading edge fills in.
        for slot in &slots {
            if slot.coverage != Image::default()
                && !slot.failed
                && slot.width <= self.viewport.0
                && slot.height <= self.viewport.1
                && requested
                    .iter()
                    .any(|key| !key.preview && key.page == slot.page as usize)
            {
                for (tile, _) in tiles
                    .iter_mut()
                    .zip(&plan)
                    .filter(|(_, k)| k.page == slot.page as usize)
                {
                    tile.bitmap = Image::default();
                }
            }
        }
        // Keep Slint bound to the last coherent frame until every exposed region
        // has real coverage. Superseded plans reuse the same staging models.
        let pending = !view_ready(&plan, &self.coverage, &slots, &tiles);
        if pending {
            if !self.staging {
                self.pages = Rc::new(VecModel::default());
                self.tiles = Rc::new(VecModel::default());
                self.staging = true;
            }
            let retain = !self.presented.is_empty()
                && self.presented.iter().all(|key| {
                    key.tab == tab.id
                        && key.renderer == renderer
                        && key.revision == tab.revision.get(&key.page).copied().unwrap_or_default()
                });
            if !retain {
                self.presented.clear();
                ui.set_pages(Default::default());
                ui.set_tiles(Default::default());
            }
            ui.set_view_pending(true);
            ui.set_waiting_first(!retain);
        }
        if self.tiles.row_count() == tiles.len() {
            for (index, tile) in tiles.into_iter().enumerate() {
                if self.tiles.row_data(index).as_ref() != Some(&tile) {
                    self.tiles.set_row_data(index, tile);
                }
            }
        } else {
            self.tiles.set_vec(tiles);
        }
        let same_pages = self.pages.row_count() == slots.len();
        if same_pages {
            for (index, slot) in slots.into_iter().enumerate() {
                if self.pages.row_data(index).as_ref() != Some(&slot) {
                    self.pages.set_row_data(index, slot);
                }
            }
        } else {
            self.pages.set_vec(slots);
        }
        let visible_jobs = requested.len();
        // Predict complete adjacent pages even when final tiles fill the entire budget.
        let mut prefetch_bytes = cache_limit - view_bytes;
        let preview_limit = if compact {
            2 * 1024 * 1024
        } else {
            super::PREVIEW_BYTES
        };
        self.previews.set_limit(preview_limit, &self.coverage);
        let mut preview_room = preview_limit
            .saturating_sub(self.coverage.iter().map(|key| key.bytes()).sum::<usize>());
        if !self.settings.memory_saver && !self.coverage.is_empty() {
            let first = self.coverage.first().unwrap().page;
            let last = self.coverage.last().unwrap().page;
            let slides = self.fullscreen || tab.reading.mode != Mode::Continuous;
            let depth = if slides {
                2
            } else {
                1 + (ahead / self.viewport.1.max(1.)).floor() as usize
            };
            for page in predicted_pages(first, last, tab.sizes.len(), self.scroll_forward, depth) {
                // Continuous layout shares a scale even for mixed-size pages.
                let exact_size = match tab.reading.mode {
                    Mode::Continuous => self.layout.pages.get(page).map(|item| {
                        raster_size(item.width * scale, item.height * scale, MAX_TILE_AXIS)
                    }),
                    Mode::Single if tab.sizes[page] == tab.sizes[first] => {
                        plan.first().map(|key| (key.full_width, key.full_height))
                    }
                    _ => None,
                };
                if let Some(size) = exact_size
                    && Raster::fits_one_buffer(size.0, size.1)
                {
                    let exact = page_tile(tab, renderer, page, size, 0, 0);
                    if exact.bytes() <= prefetch_bytes {
                        prefetch_bytes -= exact.bytes();
                        if !self.cache.contains(exact) {
                            requested.push(exact);
                        }
                        continue;
                    }
                    if self.cache.contains(exact) {
                        continue;
                    }
                }
                let key = preview_key(tab, renderer, page);
                if key.bytes() > preview_room {
                    break;
                }
                preview_room -= key.bytes();
                if !self.previews.contains(key) {
                    requested.push(key);
                }
            }
        }
        // Extend look-ahead while scrolling through an already painted view.
        // After a page jump, one row per direction keeps speculative decodes
        // from stacking up while the reader is waiting for the new viewport.
        let extend_prefetch = ahead > 0. && visible_jobs == 0;
        if !self.settings.memory_saver && tab.opened() && tab.reading.mode == Mode::Continuous {
            for (forward, leading_direction) in
                [(self.scroll_forward, true), (!self.scroll_forward, false)]
            {
                let (top, height) = (self.scroll.1, self.viewport.1);
                let leading = if forward { top } else { top - height };
                let nearby = self.layout.visible(leading, height * 2.);
                'pages: for offset in 0..nearby.len().min(MAX_TILES) {
                    let item = if forward {
                        &nearby[offset]
                    } else {
                        &nearby[nearby.len() - 1 - offset]
                    };
                    // Distant pages use compact coverage. Reserve full detail for the current page.
                    if !self.coverage.iter().any(|key| key.page == item.page) {
                        continue;
                    }
                    let size = raster_size(item.width * scale, item.height * scale, MAX_TILE_AXIS);
                    if Raster::fits_one_buffer(size.0, size.1) {
                        continue;
                    }
                    let Some((columns, row)) =
                        offscreen_row(item, size, self.scroll, self.viewport, forward)
                    else {
                        continue;
                    };
                    let step = if forward { TILE as i32 } else { -(TILE as i32) };
                    for ordinal in 0..MAX_TILES as i32 {
                        let row = row as i32 + step * ordinal;
                        if row < 0 || row as u32 >= size.1 {
                            break;
                        }
                        let edge = item.y + row as f32 * item.height / size.1 as f32;
                        let end = edge + TILE as f32 * item.height / size.1 as f32;
                        if ordinal > 0 && (edge >= top + height + ahead || end <= top - ahead) {
                            break;
                        }
                        for col in columns.clone().step_by(TILE as usize) {
                            if requested.len() >= MAX_TILES || prefetch_bytes == 0 {
                                break 'pages;
                            }
                            let key = page_tile(tab, renderer, item.page, size, col, row as u32);
                            let region = key.region();
                            let bytes = (region.width * region.height * 4) as usize;
                            if bytes <= prefetch_bytes {
                                prefetch_bytes -= bytes;
                                if !self.cache.contains(key) && !requested.contains(&key) {
                                    requested.push(key);
                                }
                            }
                        }
                        if !leading_direction || !extend_prefetch {
                            break 'pages;
                        }
                    }
                }
            }
        }
        if self.settings.sidebar && !self.fullscreen && self.sidebar_mode == SidebarMode::Thumbnails
        {
            for page in self.rail_range.clone() {
                let Some(&(mut width, mut height)) = tab.sizes.get(page) else {
                    break;
                };
                if !tab.reading.rotation.is_multiple_of(2) {
                    std::mem::swap(&mut width, &mut height);
                }
                let ratio = (110. / width).min(130. / height) * scale.min(2.);
                let (width, height) = raster_size(width * ratio, height * ratio, TILE);
                let key = Raster {
                    tab: tab.id,
                    renderer,
                    page,
                    rotation: tab.reading.rotation,
                    revision: *tab.revision.get(&page).unwrap_or(&0),
                    full_width: width,
                    full_height: height,
                    x: 0,
                    y: 0,
                    preview: false,
                    thumbnail: true,
                };
                if let Some(image) = self.thumbnails.get(key) {
                    if let Some(mut item) = self.rail.row_data(page)
                        && item.thumbnail != image
                    {
                        item.thumbnail = image;
                        self.rail.set_row_data(page, item);
                    }
                } else if self.failed.get(&key).copied().unwrap_or(0) < 2 {
                    requested.push(key);
                }
            }
        }
        let id = tab.id;
        self.plan = plan;
        if !pending {
            self.publish_view(ui);
        }
        self.trace_view();
        if schedule
            && (self.render_tab != id
                || requested != self.requested
                || self.render_visible != visible_jobs)
        {
            self.render_tab = id;
            self.render_visible = visible_jobs;
            self.requested = requested.clone();
            self.worker.render(id, requested, visible_jobs);
        }
    }

    pub(super) fn refresh_overlay(&self, page: usize) {
        let Some(tab) = self.active.and_then(|index| self.tabs.get(index)) else {
            return;
        };
        let Some(item) = self
            .layout
            .visible(self.scroll.1, self.viewport.1)
            .iter()
            .find(|item| item.page == page)
        else {
            return;
        };
        if let Some((index, mut slot)) = self
            .pages
            .iter()
            .enumerate()
            .find(|(_, slot)| slot.page as usize == page)
        {
            slot.overlay = overlay(tab, *item, self.drag.as_ref());
            self.pages.set_row_data(index, slot);
        }
    }
}

// Fixed long edge keeps the key valid across window, DPI and zoom changes.
fn preview_key(tab: &Tab, renderer: Renderer, page: usize) -> Raster {
    let (mut w, mut h) = tab.sizes[page];
    if !tab.reading.rotation.is_multiple_of(2) {
        std::mem::swap(&mut w, &mut h);
    }
    let scale = 640.0 / w.max(h);
    Raster {
        preview: true,
        ..page_tile(
            tab,
            renderer,
            page,
            raster_size(w * scale, h * scale, 640),
            0,
            0,
        )
    }
}

fn page_tile(
    tab: &Tab,
    renderer: Renderer,
    page: usize,
    (full_width, full_height): (u32, u32),
    x: u32,
    y: u32,
) -> Raster {
    Raster {
        tab: tab.id,
        renderer,
        page,
        rotation: tab.reading.rotation,
        revision: *tab.revision.get(&page).unwrap_or(&0),
        full_width,
        full_height,
        x,
        y,
        preview: false,
        thumbnail: false,
    }
}

fn offscreen_row(
    item: &Placement,
    (width, height): (u32, u32),
    (left, top): (f32, f32),
    (viewport_width, viewport_height): (f32, f32),
    forward: bool,
) -> Option<(std::ops::Range<u32>, u32)> {
    if left >= item.x + item.width || left + viewport_width <= item.x {
        return None;
    }
    let scale_x = width as f32 / item.width;
    let first_col = ((left - item.x).max(0.) * scale_x) as u32 / TILE * TILE;
    let last_col = ((left + viewport_width - item.x) * scale_x)
        .ceil()
        .min(width as f32) as u32;
    let scale_y = height as f32 / item.height;
    // Round in the same direction as the visible tile plan to avoid asking
    // for a just-visible row again due to fractional screen coordinates.
    let row = if forward {
        let bottom = ((top + viewport_height - item.y) * scale_y).ceil() as u32;
        bottom.div_ceil(TILE) * TILE
    } else {
        let upper = ((top - item.y) * scale_y) as u32;
        if upper >= height {
            (height - 1) / TILE * TILE
        } else {
            (upper / TILE).checked_sub(1)? * TILE
        }
    };
    (first_col < last_col && row < height).then_some((first_col..last_col, row))
}

fn raster_size(width: f32, height: f32, max: u32) -> (u32, u32) {
    let factor = (max as f32 / width.max(height)).min(1.);
    (
        (width * factor).round().max(1.) as u32,
        (height * factor).round().max(1.) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_view_waits_for_every_page_or_explicit_failure() {
        let first = Raster {
            tab: 1,
            renderer: Renderer::Pdfium,
            page: 0,
            rotation: 0,
            revision: 0,
            full_width: 2000,
            full_height: 1000,
            x: 0,
            y: 0,
            preview: false,
            thumbnail: false,
        };
        let second = Raster { page: 1, ..first };
        let plan = [first, Raster { x: TILE, ..first }, second];
        let coverage = [
            Raster {
                preview: true,
                ..first
            },
            Raster {
                preview: true,
                ..second
            },
        ];
        let mut slots = [
            PageSlot::default(),
            PageSlot {
                page: 1,
                ..Default::default()
            },
        ];
        let mut tiles = vec![PageTile::default(); 3];
        let image = Image::from_rgba8(slint::SharedPixelBuffer::new(1, 1));
        tiles[0].bitmap = image.clone();
        assert!(!view_ready(&plan, &coverage, &slots, &tiles));
        slots[0].coverage = image.clone();
        assert!(!view_ready(&plan, &coverage, &slots, &tiles));
        slots[1].failed = true;
        assert!(view_ready(&plan, &coverage, &slots, &tiles));
        slots[1].failed = false;
        tiles[2].bitmap = image;
        assert!(view_ready(&plan, &coverage, &slots, &tiles));
    }

    #[test]
    fn wheel_reversal_discards_untravelled_distance() {
        assert_eq!(wheel_target(100., Some(250.), -50., 500.), 50.);
        assert_eq!(wheel_target(100., Some(250.), 50., 500.), 300.);
        assert_eq!(wheel_target(10., Some(100.), -50., 500.), 0.);
        assert_eq!(wheel_target(450., None, 100., 500.), 500.);
    }

    #[test]
    fn predictions_reverse_and_stay_in_bounds() {
        assert_eq!(
            predicted_pages(3, 4, 7, true, 2).collect::<Vec<_>>(),
            [5, 6, 2]
        );
        assert_eq!(
            predicted_pages(1, 2, 4, false, 2).collect::<Vec<_>>(),
            [0, 3]
        );
        assert_eq!(predicted_pages(0, 0, 1, true, 2).count(), 0);
        assert_eq!(
            predict_distance(
                -100.,
                Duration::from_millis(10),
                Duration::from_millis(50),
                400.
            ),
            500.
        );
        assert_eq!(
            predict_distance(
                5000.,
                Duration::from_millis(10),
                Duration::from_secs(1),
                400.
            ),
            800.
        );
    }

    #[test]
    fn prefetch_stays_outside_the_view_and_prefers_the_adjacent_row() {
        let page = Placement {
            page: 0,
            x: 16.,
            y: 16.,
            width: 1800.,
            height: 2400.,
        };
        let size = (1800, 2400);
        let viewport = (1600., 600.);
        assert_eq!(
            offscreen_row(&page, size, (0., 200.), viewport, true),
            Some((0..1584, TILE))
        );
        assert_eq!(
            offscreen_row(&page, size, (0., 200.), viewport, false),
            None
        );
        assert_eq!(
            offscreen_row(&page, size, (0., 1100.), viewport, false),
            Some((0..1584, 0))
        );
        assert_eq!(
            offscreen_row(&page, size, (0., 2500.), viewport, false),
            Some((0..1584, 2 * TILE))
        );
        assert_eq!(
            offscreen_row(&page, size, (1900., 100.), viewport, true),
            None
        );
    }
}
