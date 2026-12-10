//! The picture cut into tiles for drawing. gpui can only replace an image as a whole, so the
//! view draws the remote screen as one image per tile: a change replaces, copies and uploads
//! only the tiles it touched, not the whole screen.
//!
//! Each tile's image carries a border of one pixel taken from its neighbors (or repeating the
//! screen's edge). A scaled picture is sampled between pixels, and at a tile's edge that reaches
//! one pixel past it: the border holds what is really there, so tiles meet without seams.

/// The most pixels along a tile's edge, not counting its border: a tile's image is at most
/// 256 × 256, so sixteen fill one of gpui's 1024 × 1024 atlas textures.
pub const MAX_TILE: u32 = 254;

/// A rectangle of the picture: x, y, width, height.
pub type Rect = [u32; 4];

/// How a picture of `width` × `height` is cut: into `cols` × `rows` tiles of nearly equal size,
/// so none is a sliver (a corner tile is rounded with the picture's corner).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Grid {
    pub width: u32,
    pub height: u32,
    pub cols: u32,
    pub rows: u32,
}

/// Where part `i` of `parts` starts along `total`; `i == parts` gives `total`.
fn split(total: u32, parts: u32, i: u32) -> u32 {
    (u64::from(i) * u64::from(total) / u64::from(parts)) as u32
}

/// The part of `parts` along `total` that `at` falls in: the inverse of `split`.
fn part_of(total: u32, parts: u32, at: u32) -> u32 {
    ((u64::from(at) + 1) * u64::from(parts)).saturating_sub(1).checked_div(u64::from(total)).unwrap_or(0) as u32
}

impl Grid {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, cols: width.div_ceil(MAX_TILE), rows: height.div_ceil(MAX_TILE) }
    }

    pub fn len(&self) -> usize {
        self.cols as usize * self.rows as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Where column `col` starts; `cols` gives the picture's width.
    pub fn x(&self, col: u32) -> u32 {
        split(self.width, self.cols, col)
    }

    /// Where row `row` starts; `rows` gives the picture's height.
    pub fn y(&self, row: u32) -> u32 {
        split(self.height, self.rows, row)
    }

    /// The pixels of tile `index` (row by row), without its border.
    pub fn rect(&self, index: usize) -> Rect {
        let (col, row) = ((index % self.cols as usize) as u32, (index / self.cols as usize) as u32);
        let (x, y) = (self.x(col), self.y(row));
        [x, y, self.x(col + 1) - x, self.y(row + 1) - y]
    }

    /// The tiles a change to `rect` shows in: those it overlaps, and those whose border it
    /// reaches. `rect` must lie inside the picture and not be empty.
    pub fn touching(&self, [x, y, width, height]: Rect) -> impl Iterator<Item = usize> + use<> {
        let span = |at: u32, length: u32, total: u32, parts: u32| {
            let (first, last) = (at.saturating_sub(1), (at + length).min(total - 1));
            part_of(total, parts, first)..=part_of(total, parts, last)
        };
        let cols = span(x, width, self.width, self.cols);
        let rows = span(y, height, self.height, self.rows);
        let stride = self.cols as usize;
        rows.flat_map(move |row| cols.clone().map(move |col| row as usize * stride + col as usize))
    }

    /// Copy tile `index` with its border out of `bgra`, a whole picture of this grid's size.
    pub fn cut(&self, bgra: &[u8], index: usize) -> Tile {
        let [x, y, width, height] = self.rect(index);
        let (w, h) = (self.width as usize, self.height as usize);
        let stride = w * 4;
        let (left, right) = (x as usize, (x + width) as usize);
        // The columns read from the picture: the tile and the neighbors' pixels beside it.
        let span = left.saturating_sub(1) * 4..(right + 1).min(w) * 4;
        let (tile_width, tile_height) = (width + 2, height + 2);
        let mut pixels = Vec::with_capacity(tile_width as usize * tile_height as usize * 4);
        for row in 0..tile_height as usize {
            // The rows above and below, or the edge's own again.
            let line = &bgra[(y as usize + row).saturating_sub(1).min(h - 1) * stride..][..stride];
            if left == 0 {
                pixels.extend_from_slice(&line[..4]);
            }
            pixels.extend_from_slice(&line[span.clone()]);
            if right == w {
                pixels.extend_from_slice(&line[stride - 4..]);
            }
        }
        Tile { width: tile_width, height: tile_height, pixels }
    }
}

/// One tile's image: its pixels and the one-pixel border around them, BGRA.
#[derive(Debug, PartialEq, Eq)]
pub struct Tile {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// The tiles the view takes from the picture to draw (see `Picture::take_tiles`).
pub struct TileUpdate {
    pub grid: Grid,
    /// Every tile is here, to draw on its own: the picture is new, resized or wholly redrawn.
    pub all: bool,
    pub tiles: Vec<(usize, Tile)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_cover_the_picture_evenly_and_none_is_a_sliver() {
        for total in [1, 2, 253, 254, 255, 507, 508, 509, 1080, 1920, 2160, 3840, 7680] {
            let grid = Grid::new(total, 1);
            let widths: Vec<u32> = (0..grid.cols).map(|c| grid.x(c + 1) - grid.x(c)).collect();
            assert_eq!((grid.x(0), grid.x(grid.cols)), (0, total));
            assert!(widths.iter().all(|&w| w <= MAX_TILE && w > 0), "{total}: {widths:?}");
            let (min, max) = (widths.iter().min().unwrap(), widths.iter().max().unwrap());
            assert!(max - min <= 1, "{total}: {widths:?}");
        }
    }

    #[test]
    fn every_pixel_is_found_in_the_tile_that_holds_it() {
        for total in 1..=800 {
            let grid = Grid::new(total, total);
            for at in 0..total {
                let col = part_of(total, grid.cols, at);
                assert!(grid.x(col) <= at && at < grid.x(col + 1), "{at} of {total} in column {col}");
            }
        }
    }

    #[test]
    fn a_change_reaches_the_tiles_whose_border_it_is_in() {
        let grid = Grid::new(600, 300);
        assert_eq!((grid.cols, grid.rows), (3, 2));
        let (edge, mid_y) = (grid.x(1), grid.y(1));
        let touched = |rect: Rect| grid.touching(rect).collect::<Vec<_>>();
        // Well inside the first tile.
        assert_eq!(touched([10, 10, 5, 5]), [0]);
        // The last column of the first tile is the second tile's left border, and the second
        // tile's first column is the first's right border.
        assert_eq!(touched([edge - 1, 10, 1, 1]), [0, 1]);
        assert_eq!(touched([edge, 10, 1, 1]), [0, 1]);
        assert_eq!(touched([edge + 1, 10, 1, 1]), [1]);
        // Across a corner of four tiles.
        assert_eq!(touched([edge - 1, mid_y - 1, 1, 1]), [0, 1, 3, 4]);
        // The whole picture.
        assert_eq!(touched([0, 0, 600, 300]), [0, 1, 2, 3, 4, 5]);
    }

    /// A picture whose every pixel is different.
    fn numbered(width: u32, height: u32) -> Vec<u8> {
        (0..width * height).flat_map(|i| [i as u8, (i >> 8) as u8, (i >> 16) as u8, 0xff]).collect()
    }

    #[test]
    fn a_tile_holds_its_pixels_and_its_neighbors_or_the_edge_around_them() {
        let (w, h) = (700, 300);
        let bgra = numbered(w, h);
        let grid = Grid::new(w, h);
        let at = |x: i64, y: i64| {
            let (x, y) = (x.clamp(0, w as i64 - 1) as usize, y.clamp(0, h as i64 - 1) as usize);
            &bgra[(y * w as usize + x) * 4..][..4]
        };
        for index in 0..grid.len() {
            let [x, y, width, height] = grid.rect(index);
            let tile = grid.cut(&bgra, index);
            assert_eq!((tile.width, tile.height), (width + 2, height + 2));
            assert_eq!(tile.pixels.len(), (tile.width * tile.height * 4) as usize);
            for ty in 0..tile.height {
                for tx in 0..tile.width {
                    let pixel = &tile.pixels[((ty * tile.width + tx) * 4) as usize..][..4];
                    assert_eq!(pixel, at(x as i64 + tx as i64 - 1, y as i64 + ty as i64 - 1), "tile {index} at {tx},{ty}");
                }
            }
        }
    }

    #[test]
    fn a_tiny_picture_is_one_tile() {
        let bgra = numbered(1, 1);
        let grid = Grid::new(1, 1);
        assert_eq!(grid.len(), 1);
        assert_eq!(grid.touching([0, 0, 1, 1]).collect::<Vec<_>>(), [0]);
        assert_eq!(grid.cut(&bgra, 0).pixels, bgra.repeat(9));
    }
}
