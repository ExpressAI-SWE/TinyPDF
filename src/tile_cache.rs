use crate::worker::{Raster, TabId};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::collections::VecDeque;

pub(super) struct TileCache {
    entries: VecDeque<(Raster, Image, usize)>,
    bytes: usize,
    limit: usize,
}

impl TileCache {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            limit,
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    pub(super) fn remove_tab(&mut self, tab: TabId) {
        let mut released = 0;
        self.entries.retain(|(key, _, bytes)| {
            if key.tab == tab {
                released += bytes;
                return false;
            }
            true
        });
        self.bytes -= released;
    }

    pub(super) fn set_limit(&mut self, bytes: usize, visible: &[Raster]) {
        self.limit = bytes;
        self.make_room(0, visible);
    }

    fn make_room(&mut self, bytes: usize, visible: &[Raster]) {
        while self.bytes + bytes > self.limit {
            let Some(index) = self
                .entries
                .iter()
                .position(|(key, _, _)| !visible.contains(key))
            else {
                break;
            };
            self.bytes -= self.entries.remove(index).unwrap().2;
        }
    }

    pub(super) fn contains(&self, key: Raster) -> bool {
        self.entries.iter().any(|(item, _, _)| *item == key)
    }

    pub(super) fn get(&mut self, key: Raster) -> Option<Image> {
        let index = self.entries.iter().position(|(item, _, _)| *item == key)?;
        let entry = self.entries.remove(index)?;
        let image = entry.1.clone();
        self.entries.push_back(entry);
        Some(image)
    }

    // Only a complete raster from the same immutable page state can cover a resize.
    pub(super) fn whole_page(&self, key: Raster) -> Option<(Image, usize)> {
        self.entries.iter().rev().find_map(|(old, image, bytes)| {
            (old.x == 0
                && old.y == 0
                && !old.thumbnail
                && !old.preview
                && Raster::fits_one_buffer(old.full_width, old.full_height)
                && Raster {
                    full_width: key.full_width,
                    full_height: key.full_height,
                    ..*old
                } == key)
                .then(|| (image.clone(), *bytes))
        })
    }

    pub(super) fn insert(
        &mut self,
        key: Raster,
        pixels: SharedPixelBuffer<Rgba8Pixel>,
        visible: &[Raster],
    ) {
        let bytes = (pixels.width() * pixels.height() * 4) as usize;
        if bytes > self.limit || self.contains(key) {
            return;
        }
        self.make_room(bytes, visible);
        if self.bytes + bytes > self.limit {
            return;
        }
        self.entries
            .push_back((key, Image::from_rgba8(pixels), bytes));
        self.bytes += bytes;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_content_never_survives_a_revision_or_rotation() {
        let tile = Raster {
            tab: 1,
            renderer: crate::pdf::Renderer::Pdfium,
            page: 0,
            rotation: 0,
            revision: 1,
            full_width: 1,
            full_height: 1,
            x: 0,
            y: 0,
            preview: false,
            thumbnail: false,
        };
        let mut cache = TileCache::new(4);
        cache.insert(tile, SharedPixelBuffer::new(1, 1), &[]);
        assert!(cache.get(tile).is_some());
        assert!(
            cache
                .whole_page(Raster {
                    full_width: 2048,
                    ..tile
                })
                .is_some()
        );
        assert!(
            cache
                .whole_page(Raster {
                    revision: 2,
                    ..tile
                })
                .is_none()
        );
        assert!(cache.whole_page(Raster { tab: 2, ..tile }).is_none());
        assert!(
            cache
                .whole_page(Raster {
                    rotation: 1,
                    ..tile
                })
                .is_none()
        );
        assert!(
            cache
                .get(Raster {
                    revision: 2,
                    ..tile
                })
                .is_none()
        );
        assert!(
            cache
                .get(Raster {
                    rotation: 1,
                    ..tile
                })
                .is_none()
        );
        assert!(
            cache
                .get(Raster {
                    preview: true,
                    ..tile
                })
                .is_none()
        );
    }

    #[test]
    fn shrinking_and_inserting_protect_the_incoming_viewport() {
        let retained = Raster {
            tab: 1,
            renderer: crate::pdf::Renderer::Pdfium,
            page: 1,
            rotation: 0,
            revision: 0,
            full_width: 1,
            full_height: 1,
            x: 0,
            y: 0,
            preview: false,
            thumbnail: false,
        };
        let obsolete = Raster {
            page: 0,
            ..retained
        };
        let incoming = Raster {
            page: 2,
            ..retained
        };
        let mut cache = TileCache::new(12);
        for key in [retained, obsolete, incoming] {
            cache.insert(key, SharedPixelBuffer::new(1, 1), &[]);
        }
        let visible = [retained, incoming];
        cache.set_limit(8, &visible);
        assert!(cache.contains(retained));
        assert!(cache.contains(incoming));
        assert!(!cache.contains(obsolete));
        cache.insert(obsolete, SharedPixelBuffer::new(1, 1), &visible);
        assert_eq!(cache.bytes, 8);
        assert!(!cache.contains(obsolete));
        cache.insert(
            obsolete,
            SharedPixelBuffer::new(1, 1),
            &[obsolete, incoming],
        );
        assert!(cache.contains(obsolete));
        assert!(cache.contains(incoming));
        assert!(!cache.contains(retained));
    }

    #[test]
    fn revisited_tabs_share_one_budget_and_closed_tabs_release_their_tiles() {
        let first = Raster {
            tab: 1,
            renderer: crate::pdf::Renderer::Pdfium,
            page: 0,
            rotation: 0,
            revision: 0,
            full_width: 1,
            full_height: 1,
            x: 0,
            y: 0,
            preview: false,
            thumbnail: false,
        };
        let second = Raster { tab: 2, ..first };
        let third = Raster { tab: 3, ..first };
        let mut cache = TileCache::new(8);
        for key in [first, second] {
            cache.insert(key, SharedPixelBuffer::new(1, 1), &[key]);
        }
        assert!(cache.get(first).is_some());
        cache.insert(third, SharedPixelBuffer::new(1, 1), &[third]);
        assert!(!cache.contains(second));
        cache.remove_tab(first.tab);
        assert!(!cache.contains(first));
        assert!(cache.contains(third));
        assert_eq!(cache.bytes, 4);
    }
}
