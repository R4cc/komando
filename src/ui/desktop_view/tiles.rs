//! The remote screen as gpui images, one per tile of the picture (see `desktop::tiles`). A
//! change replaces and uploads only the tiles it touched; the rest stay on the GPU as they are.
//!
//! Tiles must meet without seams however the picture is scaled:
//! - Each tile's image has a one-pixel border from its neighbors, and is drawn clipped to the
//!   tile inside it, so sampling between pixels at its edge reads the neighbor's real pixels
//!   rather than whatever lies beside it in gpui's atlas.
//! - Neighbors share an edge computed once, on a 1/64 px grid so that gpui's sums and
//!   differences of it are exact: both round it to the same device pixel, with no gap or overlap.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{Bounds, Corners, Pixels, RenderImage, Window, point, px};

use crate::desktop::tiles::{Grid, Tile, TileUpdate};

/// The picture as drawn: one image per tile of `grid`, in order.
#[derive(Clone)]
pub(crate) struct TiledImage {
    pub grid: Grid,
    tiles: Vec<Arc<RenderImage>>,
    /// Changes with every tile replaced, so work started on one version can tell it is stale.
    pub id: u64,
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn image_of(tile: Tile) -> Arc<RenderImage> {
    let buffer = image::RgbaImage::from_raw(tile.width, tile.height, tile.pixels).expect("a tile's pixels fill it");
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(buffer)]))
}

impl TiledImage {
    /// Bring `image` up to date with `update`. Returns the images replaced, for the caller to
    /// remove from the GPU once the frame that replaced them is drawn.
    pub(crate) fn apply(image: &mut Option<TiledImage>, update: TileUpdate) -> Vec<Arc<RenderImage>> {
        match image {
            Some(image) if !update.all && image.grid == update.grid => {
                let mut replaced = Vec::with_capacity(update.tiles.len());
                for (index, tile) in update.tiles {
                    if let Some(slot) = image.tiles.get_mut(index) {
                        replaced.push(std::mem::replace(slot, image_of(tile)));
                    }
                }
                if !replaced.is_empty() {
                    image.id = next_id();
                }
                replaced
            }
            _ => {
                debug_assert!(update.all, "a first or resized picture comes whole");
                let tiles = update.tiles.into_iter().map(|(_, tile)| image_of(tile)).collect();
                let new = TiledImage { grid: update.grid, tiles, id: next_id() };
                image.replace(new).map(TiledImage::into_images).unwrap_or_default()
            }
        }
    }

    pub fn into_images(self) -> Vec<Arc<RenderImage>> {
        self.tiles
    }

    /// Draw the picture into `rect`, its outer corners rounded by `radius`. Tiles outside the
    /// visible area are left out, so they are not uploaded either.
    pub fn paint(&self, rect: Bounds<Pixels>, radius: Pixels, window: &mut Window) {
        let mask = window.content_mask().bounds;
        for placed in layout(self.grid, rect, radius) {
            if placed.bounds.intersects(&mask) {
                let tile = self.tiles[placed.index].clone();
                let _ = window.paint_image(placed.bounds, placed.image_bounds, placed.corners, tile, 0, false);
            }
        }
    }

    /// The whole picture in one buffer (BGRA), without the tiles' borders.
    pub fn assemble(&self) -> Option<image::RgbaImage> {
        let Grid { width, height, .. } = self.grid;
        let stride = width as usize * 4;
        let mut bgra = vec![0; stride * height as usize];
        for (index, tile) in self.tiles.iter().enumerate() {
            let [x, y, w, h] = self.grid.rect(index);
            let (bytes, tile_stride) = (tile.as_bytes(0)?, (w as usize + 2) * 4);
            for row in 0..h as usize {
                let from = &bytes[(row + 1) * tile_stride + 4..][..w as usize * 4];
                bgra[(y as usize + row) * stride + x as usize * 4..][..w as usize * 4].copy_from_slice(from);
            }
        }
        image::RgbaImage::from_raw(width, height, bgra)
    }
}

/// Where a tile is drawn: `bounds` is the tile, `image_bounds` its image with the border.
#[derive(Debug)]
struct Placed {
    index: usize,
    bounds: Bounds<Pixels>,
    image_bounds: Bounds<Pixels>,
    corners: Corners<Pixels>,
}

/// On the 1/64 px grid, where sums and differences of window coordinates stay exact in `f32`.
fn exact(at: f64) -> Pixels {
    px(((at * 64.).round() / 64.) as f32)
}

/// Where each tile of `grid` goes when the picture is drawn into `rect`.
fn layout(grid: Grid, rect: Bounds<Pixels>, radius: Pixels) -> impl Iterator<Item = Placed> {
    // The outer edges are the picture's own, so it lands where its frame and shadow are drawn;
    // the edges tiles share are put on the exact grid.
    let edges = |start: Pixels, length: Pixels, parts: u32, total: u32, at: &dyn Fn(u32) -> u32| -> Vec<Pixels> {
        let (from, span) = (f64::from(f32::from(start)), f64::from(f32::from(length)));
        let inner = (1..parts).map(|i| exact(from + span * f64::from(at(i)) / f64::from(total)));
        std::iter::once(start).chain(inner).chain(std::iter::once(start + length)).collect()
    };
    let xs = edges(rect.origin.x, rect.size.width, grid.cols, grid.width, &|col| grid.x(col));
    let ys = edges(rect.origin.y, rect.size.height, grid.rows, grid.height, &|row| grid.y(row));
    let (cols, rows) = (grid.cols as usize, grid.rows as usize);
    (0..grid.len()).map(move |index| {
        let (col, row) = (index % cols, index / cols);
        let [_, _, w, h] = grid.rect(index);
        let bounds = Bounds::from_corners(point(xs[col], ys[row]), point(xs[col + 1], ys[row + 1]));
        // One pixel of the tile, on screen, beyond each side.
        let (bx, by) = (bounds.size.width / w as f32, bounds.size.height / h as f32);
        let image_bounds = Bounds::from_corners(
            point(bounds.origin.x - bx, bounds.origin.y - by),
            point(bounds.origin.x + bounds.size.width + bx, bounds.origin.y + bounds.size.height + by),
        );
        let corner = |round: bool| if round { radius } else { px(0.) };
        let (top, bottom, left, right) = (row == 0, row + 1 == rows, col == 0, col + 1 == cols);
        let corners = Corners {
            top_left: corner(top && left),
            top_right: corner(top && right),
            bottom_right: corner(bottom && right),
            bottom_left: corner(bottom && left),
        };
        Placed { index, bounds, image_bounds, corners }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tiles::MAX_TILE;
    use gpui::size;

    fn numbered(width: u32, height: u32) -> Vec<u8> {
        (0..width * height).flat_map(|i| [i as u8, (i >> 8) as u8, (i >> 16) as u8, 0xff]).collect()
    }

    fn whole(bgra: &[u8], grid: Grid) -> TileUpdate {
        TileUpdate { grid, all: true, tiles: (0..grid.len()).map(|index| (index, grid.cut(bgra, index))).collect() }
    }

    fn ids(image: &TiledImage) -> Vec<gpui::ImageId> {
        image.tiles.iter().map(|tile| tile.id).collect()
    }

    #[test]
    fn a_change_replaces_only_the_tiles_it_touched() {
        let grid = Grid::new(600, 300);
        let mut bgra = numbered(600, 300);
        let mut image = None;
        assert!(TiledImage::apply(&mut image, whole(&bgra, grid)).is_empty());
        let before = ids(image.as_ref().unwrap());
        let first = image.as_ref().unwrap().id;
        bgra[..4].copy_from_slice(&[1, 2, 3, 0xff]);
        let update = TileUpdate { grid, all: false, tiles: vec![(0, grid.cut(&bgra, 0))] };
        let replaced = TiledImage::apply(&mut image, update);
        let image = image.unwrap();
        let after = ids(&image);
        assert_eq!(replaced.iter().map(|tile| tile.id).collect::<Vec<_>>(), [before[0]]);
        assert_ne!(after[0], before[0]);
        assert_eq!(after[1..], before[1..]);
        assert_ne!(image.id, first, "work on the old picture is stale");
        assert_eq!(image.assemble().unwrap().into_raw(), bgra);
    }

    #[test]
    fn a_whole_or_resized_picture_replaces_every_tile() {
        let mut image = None;
        let grid = Grid::new(600, 300);
        TiledImage::apply(&mut image, whole(&numbered(600, 300), grid));
        let before = ids(image.as_ref().unwrap());
        // Redrawn whole at the same size.
        let replaced = TiledImage::apply(&mut image, whole(&numbered(600, 300), grid));
        assert_eq!(replaced.iter().map(|tile| tile.id).collect::<Vec<_>>(), before);
        // Resized: all the old tiles go, the new grid's come.
        let before = ids(image.as_ref().unwrap());
        let small = Grid::new(300, 200);
        let replaced = TiledImage::apply(&mut image, whole(&numbered(300, 200), small));
        assert_eq!(replaced.iter().map(|tile| tile.id).collect::<Vec<_>>(), before);
        let image = image.unwrap();
        assert_eq!((image.grid, image.tiles.len()), (small, 2));
        assert_eq!(image.assemble().unwrap().into_raw(), numbered(300, 200));
    }

    #[test]
    fn every_image_made_is_drawn_or_handed_back_to_be_freed() {
        // Through changes, redraws and resizes, each image is either current or was returned
        // exactly once to be removed from the GPU: none is leaked or freed twice.
        let mut image = None;
        let mut made = std::collections::HashSet::new();
        let mut freed = Vec::new();
        let mut record = |image: &Option<TiledImage>, replaced: Vec<Arc<RenderImage>>| {
            made.extend(ids(image.as_ref().unwrap()));
            freed.extend(replaced.iter().map(|tile| tile.id));
        };
        for (w, h) in [(600, 300), (600, 300), (1000, 700), (90, 50)] {
            let grid = Grid::new(w, h);
            let bgra = numbered(w, h);
            let replaced = TiledImage::apply(&mut image, whole(&bgra, grid));
            record(&image, replaced);
            for index in (0..grid.len()).step_by(2) {
                let update = TileUpdate { grid, all: false, tiles: vec![(index, grid.cut(&bgra, index))] };
                let replaced = TiledImage::apply(&mut image, update);
                record(&image, replaced);
            }
        }
        let current = ids(image.as_ref().unwrap());
        let mut accounted: Vec<_> = freed.iter().chain(&current).copied().collect();
        accounted.sort();
        let before = accounted.len();
        accounted.dedup();
        assert_eq!(before, accounted.len(), "an image was handed back twice");
        let mut made: Vec<_> = made.into_iter().collect();
        made.sort();
        assert_eq!(accounted, made);
    }

    /// What gpui does with a placed tile (`Window::paint_image` and `snap_bounds`): the device
    /// pixels it covers, and the texels of the tile's image it samples them from.
    fn as_gpui_draws(placed: &Placed, texels: (i32, i32), scale: f32) -> ([f32; 4], [i32; 4]) {
        let visible = placed.bounds.intersect(&placed.image_bounds);
        let snap = |v: Pixels| (f32::from(v) * scale).round();
        let screen = [snap(visible.left()), snap(visible.top()), snap(visible.right()), snap(visible.bottom())];
        let image = placed.image_bounds;
        let ratio = |a: Pixels, b: Pixels| f32::from(a) / f32::from(b);
        let sub = [
            (ratio(visible.origin.x - image.origin.x, image.size.width) * texels.0 as f32).round() as i32,
            (ratio(visible.origin.y - image.origin.y, image.size.height) * texels.1 as f32).round() as i32,
            (ratio(visible.size.width, image.size.width) * texels.0 as f32).round() as i32,
            (ratio(visible.size.height, image.size.height) * texels.1 as f32).round() as i32,
        ];
        (screen, sub)
    }

    #[test]
    fn tiles_meet_without_gaps_or_overlaps_and_sample_only_their_own_pixels() {
        let pictures = [(1920, 1080), (3840, 2160), (1366, 768), (2560, 1600), (1000, 509)];
        let scales = [1., 1.25, 1.5, 1.75, 2., 2.25];
        let shown = [1., 0.913, 0.5, 0.3337, 1.37, 2.];
        for (w, h) in pictures {
            let grid = Grid::new(w, h);
            for scale in scales {
                for zoom in shown {
                    for origin in [point(px(0.), px(0.)), point(px(12.), px(47.)), point(px(-731.), px(13.))] {
                        let natural = size(px(w as f32 / scale), px(h as f32 / scale));
                        let rect = Bounds { origin, size: size(natural.width * zoom, natural.height * zoom) };
                        let placed: Vec<Placed> = layout(grid, rect, px(6.)).collect();
                        let draws: Vec<_> = placed
                            .iter()
                            .map(|p| {
                                let [_, _, tw, th] = grid.rect(p.index);
                                (as_gpui_draws(p, (tw as i32 + 2, th as i32 + 2), scale), tw as i32, th as i32)
                            })
                            .collect();
                        let cols = grid.cols as usize;
                        for (index, &((screen, sub), tw, th)) in draws.iter().enumerate() {
                            let case = format!("{w}x{h} at {scale}x, zoom {zoom}, from {origin:?}, tile {index}");
                            // Exactly the tile's own texels, inside its border.
                            assert_eq!(sub, [1, 1, tw, th], "{case}");
                            if index % cols + 1 < cols {
                                let ((right, _), _, _) = draws[index + 1];
                                assert_eq!(screen[2], right[0], "{case}: a gap or overlap to the right");
                            }
                            if index + cols < draws.len() {
                                let ((below, _), _, _) = draws[index + cols];
                                assert_eq!(screen[3], below[1], "{case}: a gap or overlap below");
                            }
                        }
                        // Together they cover the picture's own rectangle.
                        let ((first, _), _, _) = draws[0];
                        let ((last, _), _, _) = draws[draws.len() - 1];
                        let snap = |v: Pixels| (f32::from(v) * scale).round();
                        assert_eq!(
                            [first[0], first[1], last[2], last[3]],
                            [snap(rect.left()), snap(rect.top()), snap(rect.right()), snap(rect.bottom())],
                            "{w}x{h} at {scale}x, zoom {zoom}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn only_the_picture_s_outer_corners_are_rounded() {
        let grid = Grid::new(MAX_TILE * 3, MAX_TILE * 2);
        let rect = Bounds { origin: point(px(0.), px(0.)), size: size(px(600.), px(400.)) };
        let r = px(6.);
        let rounded: Vec<[bool; 4]> = layout(grid, rect, r)
            .map(|p| {
                let Corners { top_left, top_right, bottom_right, bottom_left } = p.corners;
                [top_left, top_right, bottom_right, bottom_left].map(|c| c == r)
            })
            .collect();
        let (none, only) = ([false; 4], |corner: usize| std::array::from_fn(|i| i == corner));
        // Top left, top right, bottom right and bottom left are corners 0 to 3.
        assert_eq!(rounded, [only(0), none, only(1), only(3), none, only(2)]);
    }
}
