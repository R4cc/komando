//! Remote Desktops: the backend half of a desktop Session. RDP runs on IronRDP, VNC on vnc-rs;
//! Komando draws the picture itself (see docs/adr/0012-remote-desktops-are-sessions-of-a-host.md).
//!
//! Speed rule, as for terminals: the protocol runs on its own thread, never on the
//! UI thread. It draws into a shared [`Picture`], and the view is told "the picture changed" at
//! most once until it has drawn, so a busy desktop costs one repaint per frame, not one per
//! rectangle the server sends.

pub mod capture;
pub mod keys;
mod rdp;
pub mod tiles;
pub mod trust;
mod vnc;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use futures::channel::{mpsc as events, oneshot};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

pub use crate::model::{Protocol, Quality};
use crate::session::{CLOSED_BY_USER, InputSink};
pub use crate::session::Status;
pub use keys::Key;
use tiles::{Grid, Rect, TileUpdate};

/// A connection a desktop engine reads and writes: a TCP socket, or a tunnel through SSH.
pub trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send + Sync {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Sync> AsyncStream for T {}
pub type Stream = Box<dyn AsyncStream>;

/// How long reaching the server may take before Komando gives up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Sign-in attempts before giving up, so a server that keeps refusing doesn't ask forever.
const ATTEMPTS: usize = 5;

/// How long the handshake may take once the connection is open: for RDP each step before and
/// after the certificate question, for VNC all of it but the sign-in prompt. A port that
/// accepts the connection but never speaks RDP or VNC must not leave the pane connecting
/// forever.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a desktop the view has let go of has to release the keys it holds on the server and
/// sign off, before the connection is cut.
const CLOSE_GRACE: Duration = Duration::from_millis(500);

/// The error for a handshake that took longer than [`HANDSHAKE_TIMEOUT`].
fn handshake_timed_out() -> anyhow::Error {
    anyhow!("The server didn't finish connecting within {} seconds.", HANDSHAKE_TIMEOUT.as_secs())
}

/// The remote screen, in BGRA (the order gpui draws), always opaque.
#[derive(Default)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    /// Counts changes, so the view can tell whether it has drawn the latest.
    pub version: u64,
    /// What changed since the view last took its tiles (see `take_tiles`).
    damage: Damage,
}

/// The tiles changed since the view last took them.
#[derive(Default)]
struct Damage {
    /// The whole picture: every tile, without walking them.
    all: bool,
    /// One flag per tile of the picture's grid.
    tiles: Vec<bool>,
}

/// Refuse a server's desktop size before anything that size is allocated: up to two 8K
/// screens' worth of pixels.
pub(crate) fn check_size(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 64 * 1024 * 1024 {
        return Err(anyhow!("The server requested an unsupported desktop size ({width} × {height})."));
    }
    Ok(())
}

impl Picture {
    pub fn grid(&self) -> Grid {
        Grid::new(self.width, self.height)
    }

    /// `rect` lies inside the picture.
    fn mark_damage(&mut self, rect: Rect) {
        if rect == [0, 0, self.width, self.height] {
            self.damage.all = true;
        } else if !self.damage.all && rect[2] > 0 && rect[3] > 0 {
            for index in self.grid().touching(rect) {
                if let Some(changed) = self.damage.tiles.get_mut(index) {
                    *changed = true;
                }
            }
        }
    }

    /// A new size, black, as servers expect a fresh desktop to start.
    fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        check_size(width, height)?;
        if (width, height) != (self.width, self.height) {
            self.width = width;
            self.height = height;
            let len = width as usize * height as usize * 4;
            self.bgra.resize(len, 0);
            self.bgra.as_chunks_mut::<4>().0.fill([0, 0, 0, 0xff]);
        }
        self.damage = Damage { all: true, tiles: vec![false; self.grid().len()] };
        self.version += 1;
        Ok(())
    }

    /// Copy a rectangle of 4-byte pixels in, forcing alpha to 0xff. Rows of `src` are `stride`
    /// bytes apart. Parts outside the picture are left out.
    fn put(&mut self, x: u32, y: u32, width: u32, height: u32, src: &[u8], stride: usize) {
        if x >= self.width || y >= self.height {
            return;
        }
        let width = width.min(self.width.saturating_sub(x));
        let height = height.min(self.height.saturating_sub(y));
        let row_bytes = width as usize * 4;
        if row_bytes == 0 || height == 0 || stride == 0 || src.len() < row_bytes {
            return;
        }
        let max_rows = ((src.len() - row_bytes) / stride + 1).min(height as usize);
        if self.damage.all {
            // Every tile is already dirty: blast the pixels straight in without per-tile diffing.
            if width == self.width && stride == row_bytes {
                let total = max_rows * row_bytes;
                let start = y as usize * self.width as usize * 4;
                copy_opaque(&mut self.bgra[start..start + total], &src[..total]);
            } else {
                for row in 0..max_rows {
                    let from = &src[row * stride..row * stride + row_bytes];
                    let start = ((y as usize + row) * self.width as usize + x as usize) * 4;
                    copy_opaque(&mut self.bgra[start..start + row_bytes], from);
                }
            }
            self.version += 1;
            return;
        }
        self.put_tiled(x, y, width, max_rows as u32, |to, py, sx, ex, detect, check_left, check_right| {
            let s_off = (py - y) as usize * stride + (sx - x) as usize * 4;
            let bytes = (ex - sx) as usize * 4;
            let from = &src[s_off..s_off + bytes];
            let left_diff = check_left && !pixel_matches_opaque(&to[..4], &from[..4]);
            let right_diff = check_right && !pixel_matches_opaque(&to[bytes - 4..bytes], &from[bytes - 4..bytes]);
            let row_changed = if !detect {
                copy_opaque(to, from);
                true
            } else {
                copy_opaque_detect(to, from)
            };
            (row_changed, left_diff, right_diff)
        });
    }

    /// Copy a rectangle of 1-byte pixels through a 256-entry opaque BGRA lookup table directly
    /// into the picture, without an intermediate buffer.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn put_lut8(
        &mut self, x: u32, y: u32, width: u32, height: u32, src: &[u8], stride: usize, lut: &[[u8; 4]; 256],
    ) {
        if x >= self.width || y >= self.height {
            return;
        }
        let width = width.min(self.width.saturating_sub(x));
        let height = height.min(self.height.saturating_sub(y));
        let row_bytes = width as usize;
        if row_bytes == 0 || height == 0 || stride == 0 || src.len() < row_bytes {
            return;
        }
        let max_rows = ((src.len() - row_bytes) / stride + 1).min(height as usize);
        if self.damage.all {
            if width == self.width && stride == row_bytes {
                let count = max_rows * row_bytes;
                let start = y as usize * self.width as usize * 4;
                for (dst, &px) in self.bgra[start..start + count * 4].as_chunks_mut::<4>().0.iter_mut().zip(&src[..count]) {
                    *dst = lut[px as usize];
                }
            } else {
                for row in 0..max_rows {
                    let from = &src[row * stride..row * stride + row_bytes];
                    let start = ((y as usize + row) * self.width as usize + x as usize) * 4;
                    for (dst, &px) in self.bgra[start..start + row_bytes * 4].as_chunks_mut::<4>().0.iter_mut().zip(from) {
                        *dst = lut[px as usize];
                    }
                }
            }
            self.version += 1;
            return;
        }
        self.put_tiled(x, y, width, max_rows as u32, |to, py, sx, ex, detect, check_left, check_right| {
            let s_off = (py - y) as usize * stride + (sx - x) as usize;
            let px_count = (ex - sx) as usize;
            let from = &src[s_off..s_off + px_count];
            let to_px = to.as_chunks_mut::<4>().0;
            let left_diff = check_left && to_px[0] != lut[from[0] as usize];
            let right_diff = check_right && to_px[px_count - 1] != lut[from[px_count - 1] as usize];
            let row_changed = if !detect {
                for (dst, &px) in to_px.iter_mut().zip(from) {
                    *dst = lut[px as usize];
                }
                true
            } else {
                let mut i = 0;
                let mut changed = false;
                while i < px_count {
                    let val = lut[from[i] as usize];
                    if to_px[i] != val {
                        to_px[i] = val;
                        i += 1;
                        while i < px_count {
                            to_px[i] = lut[from[i] as usize];
                            i += 1;
                        }
                        changed = true;
                        break;
                    }
                    i += 1;
                }
                changed
            };
            (row_changed, left_diff, right_diff)
        });
    }

    /// Copy a rectangle of 2-byte little-endian pixels through a 65,536-entry opaque BGRA lookup
    /// table directly into the picture, without an intermediate buffer.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn put_lut16(
        &mut self, x: u32, y: u32, width: u32, height: u32, src: &[u8], stride: usize, lut: &[[u8; 4]; 65_536],
    ) {
        if x >= self.width || y >= self.height {
            return;
        }
        let width = width.min(self.width.saturating_sub(x));
        let height = height.min(self.height.saturating_sub(y));
        let row_bytes = width as usize * 2;
        if row_bytes == 0 || height == 0 || stride == 0 || src.len() < row_bytes {
            return;
        }
        let max_rows = ((src.len() - row_bytes) / stride + 1).min(height as usize);
        if self.damage.all {
            if width == self.width && stride == row_bytes {
                let count = max_rows * width as usize;
                let start = y as usize * self.width as usize * 4;
                for (dst, px) in self.bgra[start..start + count * 4]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(src[..count * 2].as_chunks::<2>().0)
                {
                    *dst = lut[u16::from_le_bytes(*px) as usize];
                }
            } else {
                for row in 0..max_rows {
                    let from = &src[row * stride..row * stride + row_bytes];
                    let start = ((y as usize + row) * self.width as usize + x as usize) * 4;
                    for (dst, px) in self.bgra[start..start + width as usize * 4]
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(from.as_chunks::<2>().0)
                    {
                        *dst = lut[u16::from_le_bytes(*px) as usize];
                    }
                }
            }
            self.version += 1;
            return;
        }
        self.put_tiled(x, y, width, max_rows as u32, |to, py, sx, ex, detect, check_left, check_right| {
            let s_off = (py - y) as usize * stride + (sx - x) as usize * 2;
            let px_count = (ex - sx) as usize;
            let from = src[s_off..s_off + px_count * 2].as_chunks::<2>().0;
            let to_px = to.as_chunks_mut::<4>().0;
            let left_diff = check_left && to_px[0] != lut[u16::from_le_bytes(from[0]) as usize];
            let right_diff = check_right && to_px[px_count - 1] != lut[u16::from_le_bytes(from[px_count - 1]) as usize];
            let row_changed = if !detect {
                for (dst, px) in to_px.iter_mut().zip(from) {
                    *dst = lut[u16::from_le_bytes(*px) as usize];
                }
                true
            } else {
                let mut i = 0;
                let mut changed = false;
                while i < px_count {
                    let val = lut[u16::from_le_bytes(from[i]) as usize];
                    if to_px[i] != val {
                        to_px[i] = val;
                        i += 1;
                        while i < px_count {
                            to_px[i] = lut[u16::from_le_bytes(from[i]) as usize];
                            i += 1;
                        }
                        changed = true;
                        break;
                    }
                    i += 1;
                }
                changed
            };
            (row_changed, left_diff, right_diff)
        });
    }

    /// Write a clipped, non-empty rectangle `[x, y, width, height]` tile by tile, skipping writes
    /// and damage marks on tiles whose pixels did not change. When a tile's outer 1-pixel edge
    /// changes, the neighbor tiles whose 1-pixel sampling border includes that edge are marked too.
    fn put_tiled(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        mut write_strip: impl FnMut(&mut [u8], u32, u32, u32, bool, bool, bool) -> (bool, bool, bool),
    ) {
        let grid = self.grid();
        let cols = grid.cols as usize;
        let rows = grid.rows as usize;
        let pic_stride = self.width as usize * 4;
        let end_x = x + width;
        let end_y = y + height;

        #[derive(Clone, Copy)]
        struct TileCol {
            col: usize,
            tx: u32,
            tx_end: u32,
            sx: u32,
            ex: u32,
        }

        // Precompute tile column spans intersecting [x, end_x).
        let mut col_spans: smallvec::SmallVec<[TileCol; 32]> = smallvec::SmallVec::new();
        for c in 0..cols {
            let tx = grid.x(c as u32);
            let tx_end = grid.x(c as u32 + 1);
            if tx_end <= x {
                continue;
            }
            if tx >= end_x {
                break;
            }
            col_spans.push(TileCol { col: c, tx, tx_end, sx: x.max(tx), ex: end_x.min(tx_end) });
        }

        const CHANGED: u8 = 1;
        const LEFT: u8 = 2;
        const RIGHT: u8 = 4;
        const TOP: u8 = 8;
        const BOTTOM: u8 = 16;

        let mut any_changed = false;
        let mut col_flags: smallvec::SmallVec<[u8; 32]> = smallvec::smallvec![0; col_spans.len()];

        for r in 0..rows {
            let ty = grid.y(r as u32);
            let ty_end = grid.y(r as u32 + 1);
            if ty_end <= y {
                continue;
            }
            if ty >= end_y {
                break;
            }
            let sy = y.max(ty);
            let ey = end_y.min(ty_end);
            col_flags.fill(0);

            for py in sy..ey {
                let dst_row_off = py as usize * pic_stride;
                let is_top = py == ty;
                let is_bottom = py + 1 == ty_end;
                for (ci, span) in col_spans.iter().enumerate() {
                    let d_off = dst_row_off + span.sx as usize * 4;
                    let bytes = (span.ex - span.sx) as usize * 4;
                    let to = &mut self.bgra[d_off..d_off + bytes];
                    let mut f = col_flags[ci];
                    let check_left = span.sx == span.tx && (f & LEFT) == 0;
                    let check_right = span.ex == span.tx_end && (f & RIGHT) == 0;
                    let detect = (f & CHANGED) == 0 || (is_top && (f & TOP) == 0) || (is_bottom && (f & BOTTOM) == 0);
                    let (row_changed, left_diff, right_diff) =
                        write_strip(to, py, span.sx, span.ex, detect, check_left, check_right);
                    if row_changed {
                        f |= CHANGED;
                        if is_top {
                            f |= TOP;
                        }
                        if is_bottom {
                            f |= BOTTOM;
                        }
                    }
                    if left_diff {
                        f |= LEFT;
                    }
                    if right_diff {
                        f |= RIGHT;
                    }
                    col_flags[ci] = f;
                }
            }

            for (ci, span) in col_spans.iter().enumerate() {
                let c = span.col;
                let f = col_flags[ci];
                if f == 0 {
                    continue;
                }
                any_changed = true;
                let idx = r * cols + c;
                self.damage.tiles[idx] = true;
                let left_nb = (f & LEFT) != 0 && c > 0;
                let right_nb = (f & RIGHT) != 0 && c + 1 < cols;
                let top_nb = (f & TOP) != 0 && r > 0;
                let bot_nb = (f & BOTTOM) != 0 && r + 1 < rows;
                if left_nb {
                    self.damage.tiles[idx - 1] = true;
                }
                if right_nb {
                    self.damage.tiles[idx + 1] = true;
                }
                if top_nb {
                    self.damage.tiles[idx - cols] = true;
                }
                if bot_nb {
                    self.damage.tiles[idx + cols] = true;
                }
                if top_nb && left_nb {
                    self.damage.tiles[idx - cols - 1] = true;
                }
                if top_nb && right_nb {
                    self.damage.tiles[idx - cols + 1] = true;
                }
                if bot_nb && left_nb {
                    self.damage.tiles[idx + cols - 1] = true;
                }
                if bot_nb && right_nb {
                    self.damage.tiles[idx + cols + 1] = true;
                }
            }
        }

        if any_changed {
            if !self.damage.tiles.is_empty() && self.damage.tiles.iter().all(|&d| d) {
                self.damage.all = true;
            }
            self.version += 1;
        }
    }

    /// VNC's CopyRect: move a rectangle already on screen. Source and destination may overlap.
    fn copy(&mut self, to: (u32, u32), from: (u32, u32), width: u32, height: u32) {
        let fits = |(x, y): (u32, u32)| {
            u64::from(x) + u64::from(width) <= u64::from(self.width) && u64::from(y) + u64::from(height) <= u64::from(self.height)
        };
        if width == 0 || height == 0 || !fits(to) || !fits(from) {
            return;
        }
        // In place, a row at a time. Moving down, the bottom row goes first, so no source row
        // is overwritten before it is read; `copy_within` handles overlap within a row. The
        // picture is already opaque, so nothing needs its alpha set.
        let stride = self.width as usize * 4;
        let row_bytes = width as usize * 4;
        let at = |(x, y): (u32, u32), row: usize| (y as usize + row) * stride + x as usize * 4;
        let mut move_row = |row: usize| {
            let start = at(from, row);
            self.bgra.copy_within(start..start + row_bytes, at(to, row));
        };
        if to.1 > from.1 {
            (0..height as usize).rev().for_each(&mut move_row);
        } else {
            (0..height as usize).for_each(&mut move_row);
        }
        self.mark_damage([to.0, to.1, width, height]);
        self.version += 1;
    }

    /// The tiles the view needs to bring its copy, drawn with `drawn`, up to date: those
    /// changed since it last took them, or all of them when it has none, from another grid, or
    /// the whole picture changed. Only those tiles are copied, so the protocol thread, which
    /// waits on this lock to draw, waits for that rather than the whole screen.
    pub fn take_tiles(&mut self, drawn: Option<Grid>) -> TileUpdate {
        let grid = self.grid();
        let all = std::mem::take(&mut self.damage.all) || drawn != Some(grid);
        let mut tiles = Vec::new();
        for (index, changed) in self.damage.tiles.iter_mut().enumerate() {
            if std::mem::take(changed) || all {
                tiles.push((index, grid.cut(&self.bgra, index)));
            }
        }
        TileUpdate { grid, all, tiles }
    }
}

/// Whether one 4-byte pixel in `dst` already equals `src` with alpha forced to 0xff.
#[inline]
fn pixel_matches_opaque(dst: &[u8], src: &[u8]) -> bool {
    dst == [src[0], src[1], src[2], 0xff]
}

/// Copy 4-byte BGRA pixels while setting every alpha byte to 0xff in a single pass.
/// Processes 4 pixels (16 bytes) at a time with a bitwise OR so size-optimized (`opt-level = "s"`)
/// and dev (`opt-level = 1`) builds emit wide vector/word loads and stores instead of byte copies.
#[inline]
fn copy_opaque(to: &mut [u8], from: &[u8]) {
    const ALPHA_16: u128 = u128::from_ne_bytes([
        0, 0, 0, 0xff, 0, 0, 0, 0xff, 0, 0, 0, 0xff, 0, 0, 0, 0xff,
    ]);
    const ALPHA_4: u32 = u32::from_ne_bytes([0, 0, 0, 0xff]);
    let (to_wide, to_tail) = to.as_chunks_mut::<16>();
    let (from_wide, from_tail) = from.as_chunks::<16>();
    for (dst, src) in to_wide.iter_mut().zip(from_wide) {
        *dst = (u128::from_ne_bytes(*src) | ALPHA_16).to_ne_bytes();
    }
    for (dst, src) in to_tail.as_chunks_mut::<4>().0.iter_mut().zip(from_tail.as_chunks::<4>().0) {
        *dst = (u32::from_ne_bytes(*src) | ALPHA_4).to_ne_bytes();
    }
}

/// Like [`copy_opaque`], but avoids writing unchanged leading 16-byte chunks and returns whether
/// any pixel differed. Once a difference is found, blasts the rest without branching.
#[inline]
fn copy_opaque_detect(to: &mut [u8], from: &[u8]) -> bool {
    const ALPHA_16: u128 = u128::from_ne_bytes([
        0, 0, 0, 0xff, 0, 0, 0, 0xff, 0, 0, 0, 0xff, 0, 0, 0, 0xff,
    ]);
    const ALPHA_4: u32 = u32::from_ne_bytes([0, 0, 0, 0xff]);
    let (to_wide, to_tail) = to.as_chunks_mut::<16>();
    let (from_wide, from_tail) = from.as_chunks::<16>();
    let mut i = 0;
    while i < to_wide.len() {
        let val = (u128::from_ne_bytes(from_wide[i]) | ALPHA_16).to_ne_bytes();
        if to_wide[i] != val {
            to_wide[i] = val;
            i += 1;
            while i < to_wide.len() {
                to_wide[i] = (u128::from_ne_bytes(from_wide[i]) | ALPHA_16).to_ne_bytes();
                i += 1;
            }
            for (dst, src) in to_tail.as_chunks_mut::<4>().0.iter_mut().zip(from_tail.as_chunks::<4>().0) {
                *dst = (u32::from_ne_bytes(*src) | ALPHA_4).to_ne_bytes();
            }
            return true;
        }
        i += 1;
    }
    let mut changed = false;
    for (dst, src) in to_tail.as_chunks_mut::<4>().0.iter_mut().zip(from_tail.as_chunks::<4>().0) {
        let val = (u32::from_ne_bytes(*src) | ALPHA_4).to_ne_bytes();
        if *dst != val {
            *dst = val;
            changed = true;
        }
    }
    changed
}

pub type SharedPicture = Arc<Mutex<Picture>>;

/// How the desktop is reached.
#[derive(Clone)]
pub enum Route {
    /// Straight to the Host's address.
    Direct { address: String, port: u16 },
    /// Through a tunnel on the Host's SSH Session, to the port on the Host itself.
    Ssh { sink: InputSink, port: u16 },
}

impl Route {
    /// The connection to the desktop, and how long it took to open once its address was
    /// known: about one round trip, from which Auto picks the quality (`Quality::on_link`). The
    /// TCP handshake when direct; opening the tunnel through the Host's SSH connection
    /// otherwise, which goes the whole way there and back.
    async fn open(&self) -> Result<(Stream, Duration)> {
        match self {
            Route::Direct { address, port } => {
                // Looking the name up isn't counted: it says nothing about the link.
                let (tcp, setup) = tokio::time::timeout(CONNECT_TIMEOUT, crate::session::ssh::open_tcp_timed(address, *port))
                    .await
                    .map_err(|_| anyhow!("{address}:{port} didn't answer within {} seconds.", CONNECT_TIMEOUT.as_secs()))?
                    .with_context(|| format!("Couldn't reach {address}:{port}"))?;
                Ok((Box::new(tcp), setup))
            }
            Route::Ssh { sink, port } => {
                let ended = || anyhow!("The host's SSH session has ended: connect it again, then reconnect.");
                let started = std::time::Instant::now();
                let answer = sink.open_tunnel(*port).ok_or_else(ended)?;
                // Still connected but slow to answer: not the same as an ended session.
                let slow = || anyhow!("The tunnel to port {port} on the host didn't open within {} seconds.", CONNECT_TIMEOUT.as_secs());
                let stream = tokio::time::timeout(CONNECT_TIMEOUT, answer).await.map_err(|_| slow())?.map_err(|_| ended())??;
                Ok((stream, started.elapsed()))
            }
        }
    }

    /// The quality to connect with, now that opening the connection took `setup`; Auto's pick
    /// is shown in the toolbar.
    fn quality(target: &Target, link: &Link, setup: Duration) -> Quality {
        let quality = target.quality.on_link(setup);
        if target.quality == Quality::Auto {
            log::info!("{} answered in {} ms: {} quality", target.address, setup.as_millis(), quality.label());
            link.send(DesktopEvent::Quality(quality));
        }
        quality
    }

    /// The local address the engine reports to the server.
    fn local_address(&self) -> std::net::SocketAddr {
        std::net::SocketAddr::from(([127, 0, 0, 1], 0))
    }
}

/// Everything a desktop connection needs, resolved on the UI thread before it starts.
pub struct Target {
    pub protocol: Protocol,
    /// The Host's address: where a direct connection goes, and the name an RDP server's
    /// certificate is filed under.
    pub address: String,
    pub port: u16,
    pub route: Route,
    /// RDP: the account. None: asked.
    pub user: Option<String>,
    pub domain: Option<String>,
    /// From the Vault. None: asked.
    pub password: Option<Zeroizing<String>>,
    /// The size to ask an RDP server for, in device pixels, and the display's scale (100 = 100%).
    pub size: (u32, u32),
    pub scale_percent: u32,
    /// VNC: leave other viewers connected.
    pub shared: bool,
    /// Picture detail traded for speed: colors (VNC), visual effects (RDP).
    pub quality: Quality,
    /// Share text through the clipboard, both ways (see `Input::ShareClipboard`).
    pub clipboard: bool,
    /// Where trusted RDP certificates are kept.
    pub certificates: PathBuf,
}

/// What the view sends the engine.
#[derive(Debug, Clone)]
pub enum Input {
    Key {
        key: Key,
        down: bool,
    },
    /// The pointer moved to a point on the remote screen.
    Pointer {
        x: u16,
        y: u16,
    },
    Button {
        button: Button,
        down: bool,
    },
    /// Wheel turned, in 120ths of a notch (Windows' unit). Negative is down or left.
    Wheel {
        vertical: bool,
        amount: i16,
    },
    /// The pane changed size (device pixels): an RDP server set to follow it is asked for a
    /// desktop that size.
    Resize {
        width: u32,
        height: u32,
        scale_percent: u32,
    },
    /// Let go of every key and button held: the view lost the keyboard.
    ReleaseAll,
    /// This PC's clipboard holds this text: offer it to the desktop, to paste there.
    Clipboard(String),
    /// Share the clipboard from now on, or stop. Stopping withdraws what was offered.
    ShareClipboard(bool),
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// What the engine tells the view.
pub enum DesktopEvent {
    Status(Status),
    /// The picture changed. Sent once until the view has drawn (see `Connection::drawn`).
    Picture,
    Prompt(DesktopPrompt),
    /// Signed in with a password typed in and "Remember" ticked: save it for the Host.
    Remember {
        user: Option<String>,
        password: Zeroizing<String>,
    },
    /// Text was copied on the desktop: put it on this PC's clipboard. Its line breaks are
    /// already this PC's (see `for_this_pc`).
    Clipboard(String),
    /// The quality Auto picked for this connection.
    Quality(Quality),
}

pub enum DesktopPrompt {
    /// A password, and for RDP the account when none is set. `None` cancels.
    SignIn { user: Option<String>, needs_user: bool, error: Option<String>, reply: oneshot::Sender<Option<SignIn>> },
    /// First connection to this RDP server, or its certificate changed (`previous` is the one
    /// trusted before): trust this one?
    Certificate { fingerprint: String, previous: Option<String>, reply: oneshot::Sender<bool> },
}

pub struct SignIn {
    pub user: Option<String>,
    pub password: Zeroizing<String>,
    pub remember: bool,
}

/// The engine's side of a connection.
struct Link {
    events: events::UnboundedSender<DesktopEvent>,
    input: mpsc::UnboundedReceiver<Input>,
    picture: SharedPicture,
    /// A `Picture` event is on its way and the view hasn't drawn since.
    pending: Arc<AtomicBool>,
    /// Signed in: the desktop takes input, so it may hold keys on the server.
    active: Arc<AtomicBool>,
    draws: Arc<Draws>,
}

/// How often the view has drawn the desktop, so an engine can tell when nobody sees it.
#[derive(Default)]
struct Draws {
    count: AtomicU64,
    /// Told of each.
    drawn: tokio::sync::Notify,
}

impl Draws {
    fn count(&self) -> u64 {
        self.count.load(Ordering::Acquire)
    }
}

impl Link {
    fn send(&self, event: DesktopEvent) {
        let _ = self.events.unbounded_send(event);
    }

    fn status(&self, status: Status) {
        self.send(DesktopEvent::Status(status));
    }

    /// Change the picture, and tell the view unless it was already told or nothing changed.
    fn draw<T>(&self, change: impl FnOnce(&mut Picture) -> T) -> T {
        let mut picture = self.picture.lock().expect("picture");
        let before = picture.version;
        let result = change(&mut picture);
        let changed = picture.version != before;
        drop(picture);
        if changed && !self.pending.swap(true, Ordering::AcqRel) {
            self.send(DesktopEvent::Picture);
        }
        result
    }

    /// Whether the view hasn't drawn since it was told the picture changed.
    fn undrawn(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    async fn ask_sign_in(&self, user: Option<String>, needs_user: bool, error: Option<String>) -> Option<SignIn> {
        let (reply, answer) = oneshot::channel();
        self.send(DesktopEvent::Prompt(DesktopPrompt::SignIn { user, needs_user, error, reply }));
        answer.await.ok().flatten()
    }

    async fn ask_certificate(&self, fingerprint: String, previous: Option<String>) -> bool {
        let (reply, answer) = oneshot::channel();
        self.send(DesktopEvent::Prompt(DesktopPrompt::Certificate { fingerprint, previous, reply }));
        answer.await.unwrap_or(false)
    }
}

/// The view's side of a connection.
pub struct Connection {
    pub input: mpsc::UnboundedSender<Input>,
    pub events: events::UnboundedReceiver<DesktopEvent>,
    pub picture: SharedPicture,
    pending: Arc<AtomicBool>,
    draws: Arc<Draws>,
    /// Dropping the connection cancels even a stalled handshake or an unanswered prompt.
    _cancel: oneshot::Sender<()>,
}

impl Connection {
    /// The view is about to draw the picture: the next change must tell it again. Called
    /// before reading the picture, so a change made while it reads is not missed.
    pub fn drawn(&self) {
        self.pending.store(false, Ordering::Release);
        self.draws.count.fetch_add(1, Ordering::AcqRel);
        self.draws.drawn.notify_one();
    }

    pub fn send(&self, input: Input) {
        let _ = self.input.send(input);
    }
}

/// How one try at connecting and signing in ended, short of an error.
enum Attempt<C> {
    /// Signed in. A password typed in with "Remember" ticked comes along, with its user for
    /// RDP, to be saved for the Host.
    Connected { connection: C, remember: Option<(Option<String>, Zeroizing<String>)> },
    /// Not signed in: ask again, saying why if the server did.
    Retry(Option<String>),
    /// The user closed the sign-in prompt.
    Canceled,
}

/// Connect with `attempt` until it signs in, up to [`ATTEMPTS`] times, then run the desktop
/// with `active`. Each attempt is given why the one before failed, to show in its prompt.
/// Returns why the connection ended.
async fn sign_in<C>(
    link: &mut Link,
    mut attempt: impl AsyncFnMut(&Link, Option<String>) -> Result<Attempt<C>>,
    active: impl AsyncFnOnce(C, &mut Link) -> Result<String>,
) -> Result<String> {
    let mut error = None;
    for _ in 0..ATTEMPTS {
        match attempt(link, error.take()).await? {
            Attempt::Connected { connection, remember } => {
                if let Some((user, password)) = remember {
                    link.send(DesktopEvent::Remember { user, password });
                }
                link.status(Status::Connected);
                link.active.store(true, Ordering::Release);
                return active(connection, link).await;
            }
            Attempt::Retry(why) => error = why,
            Attempt::Canceled => return Ok(crate::session::SIGN_IN_CANCELED.into()),
        }
    }
    Ok("Signing in failed too many times.".into())
}

/// Run a desktop to its end, and say why it ended. A panic (in a decoder fed a broken picture,
/// say) ends it too: the pane must not go on showing a dead desktop as connected.
fn run_to_end(run: impl FnOnce() -> Result<String>) -> String {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(reason) => reason.unwrap_or_else(|err| format!("{err:#}")),
        // The panic hook has logged what happened.
        Err(_) => "Something went wrong in Komando while it showed this desktop. Reconnect to go on.".into(),
    }
}

/// Start connecting. The connection ends when the view sends `Input::Close` or drops its
/// `Connection`.
pub fn spawn(target: Target) -> Connection {
    let (events_tx, events_rx) = events::unbounded();
    let (input_tx, input_rx) = mpsc::unbounded_channel();
    let (cancel, canceled) = oneshot::channel::<()>();
    let picture = SharedPicture::default();
    let pending = Arc::new(AtomicBool::new(false));
    let draws = Arc::new(Draws::default());
    let mut link = Link {
        events: events_tx,
        input: input_rx,
        picture: picture.clone(),
        pending: pending.clone(),
        active: Arc::default(),
        draws: draws.clone(),
    };
    // A thread of its own with a single-threaded runtime: IronRDP's connection futures can't
    // move between threads (rustc can't prove them `Send`), and a desktop's work is one stream.
    let errors = link.events.clone();
    let spawned = std::thread::Builder::new().name("komando-desktop".into()).spawn(move || {
        link.status(Status::Connecting);
        let active = link.active.clone();
        let reason = run_to_end(|| {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            runtime.block_on(async {
                let mut run = std::pin::pin!(async {
                    match target.protocol {
                        Protocol::Rdp => rdp::run(target, &mut link).await,
                        Protocol::Vnc => vnc::run(target, &mut link).await,
                        Protocol::Ssh | Protocol::Sftp | Protocol::Telnet | Protocol::Ftp => Err(anyhow!("Not a remote desktop.")),
                    }
                });
                tokio::select! {
                    _ = canceled => {}
                    result = &mut run => return result,
                }
                // A connected desktop still has the view's `Input::Close` to act on; a handshake
                // or a prompt is cut short.
                if active.load(Ordering::Acquire) {
                    let _ = tokio::time::timeout(CLOSE_GRACE, run).await;
                }
                Ok(CLOSED_BY_USER.into())
            })
        });
        link.status(Status::Disconnected(reason));
    });
    if let Err(err) = spawned {
        log::error!("starting a remote desktop: {err}");
        let _ = errors.unbounded_send(DesktopEvent::Status(Status::Disconnected(format!("Couldn't start the remote desktop: {err}"))));
    }
    Connection { input: input_tx, events: events_rx, picture, pending, draws, _cancel: cancel }
}

/// Text with Windows' line breaks (CRLF), as RDP's clipboard expects.
pub(crate) fn with_crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// Text with Unix line breaks (LF), as VNC's clipboard is defined.
pub(crate) fn with_lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Text from a desktop's clipboard with this PC's line breaks, so it pastes as text copied
/// here does.
pub(crate) fn for_this_pc(text: &str) -> String {
    if cfg!(windows) { with_crlf(text) } else { with_lf(text) }
}

/// "DOMAIN\user" as a domain and a user. A user with no backslash keeps the domain given.
fn split_domain(user: &str, domain: Option<&str>) -> (String, Option<String>) {
    match user.split_once('\\') {
        Some((domain, user)) if !domain.is_empty() => (user.to_string(), Some(domain.to_string())),
        // "ada@corp.example" names its domain itself: with the Host's domain in front too it
        // would be CORP\ada@corp.example, which no server accepts.
        _ if user.contains('@') => (user.to_string(), None),
        _ => (user.to_string(), domain.filter(|d| !d.is_empty()).map(str::to_string)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, height: u32) -> Picture {
        let mut picture = Picture::default();
        picture.resize(width, height).unwrap();
        picture
    }

    #[test]
    fn copy_opaque_sets_alpha_across_all_widths() {
        for pixels in 0..=19 {
            let src: Vec<u8> = (0..pixels * 4).map(|i| (i * 13) as u8).collect();
            let mut dst = vec![0xaa; pixels * 4];
            copy_opaque(&mut dst, &src);
            for i in 0..pixels {
                assert_eq!(&dst[i * 4..i * 4 + 4], &[src[i * 4], src[i * 4 + 1], src[i * 4 + 2], 0xff]);
            }
        }
    }

    #[test]
    fn a_rectangle_lands_where_it_is_put_and_is_opaque() {
        let mut p = picture(4, 3);
        p.put(1, 1, 2, 1, &[1, 2, 3, 0, 4, 5, 6, 0], 8);
        assert_eq!(&p.bgra[(4 + 1) * 4..(4 + 3) * 4], &[1, 2, 3, 0xff, 4, 5, 6, 0xff]);
        assert_eq!(&p.bgra[0..4], &[0, 0, 0, 0xff]);
    }

    #[test]
    fn a_rectangle_past_the_edge_is_cut_off() {
        let mut p = picture(2, 2);
        p.put(1, 1, 3, 3, &[9; 3 * 3 * 4], 12);
        assert_eq!(&p.bgra[(2 + 1) * 4..], &[9, 9, 9, 0xff]);
        assert_eq!(p.bgra.len(), 2 * 2 * 4);
    }

    #[test]
    fn invalid_rectangles_and_dimensions_do_not_allocate_or_panic() {
        let mut p = picture(2, 2);
        let before = p.bgra.clone();
        p.put(100, 0, 1, 1, &[1; 4], 4);
        p.put(0, 100, 1, 1, &[1; 4], 4);
        assert!(p.resize(u16::MAX.into(), u16::MAX.into()).is_err());
        assert!(p.resize(0, 1).is_err());
        assert_eq!(p.bgra, before);
    }

    pub(super) fn target(protocol: Protocol, port: u16) -> Target {
        Target {
            protocol,
            address: "127.0.0.1".into(),
            port,
            route: Route::Direct { address: "127.0.0.1".into(), port },
            user: Some("test".into()),
            domain: None,
            password: Some(Zeroizing::new("test".into())),
            size: (800, 600),
            scale_percent: 100,
            shared: true,
            quality: Quality::High,
            clipboard: true,
            certificates: std::env::temp_dir().join(format!("komando-test-{}", crate::model::new_id())),
        }
    }

    #[test]
    fn a_panic_ends_the_desktop_with_a_reason() {
        assert_eq!(run_to_end(|| Ok("The server ended the session.".into())), "The server ended the session.");
        assert!(run_to_end(|| panic!("a broken picture")).contains("Reconnect"));
    }

    #[tokio::test]
    async fn dropping_a_connection_cancels_a_stalled_handshake() {
        use futures::StreamExt as _;
        use tokio::io::AsyncReadExt as _;

        for protocol in [Protocol::Rdp, Protocol::Vnc] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut connection = spawn(target(protocol, listener.local_addr().unwrap().port()));
            let mut events = std::mem::replace(&mut connection.events, events::unbounded().1);
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept()).await.unwrap().unwrap();
            drop(connection);
            tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(event) = events.next().await {
                    if let DesktopEvent::Status(Status::Disconnected(reason)) = event {
                        assert_eq!(reason, crate::session::CLOSED_BY_USER);
                        let mut remaining = Vec::new();
                        socket.read_to_end(&mut remaining).await.unwrap();
                        return;
                    }
                }
                panic!("the worker ended without a disconnected status");
            })
            .await
            .expect("closing a desktop must cancel its handshake");
        }
    }

    /// Accept a viewer on a loopback RFB server and take it through sign-in to a 2×1 desktop.
    pub(super) async fn rfb_accept(listener: &tokio::net::TcpListener, password_auth: bool) -> tokio::net::TcpStream {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let (mut socket, _) = listener.accept().await.unwrap();
        socket.write_all(b"RFB 003.008\n").await.unwrap();
        let mut version = [0; 12];
        socket.read_exact(&mut version).await.unwrap();
        assert_eq!(&version, b"RFB 003.008\n");
        let security = if password_auth { 2 } else { 1 };
        socket.write_all(&[1, security]).await.unwrap();
        assert_eq!(socket.read_u8().await.unwrap(), security);
        if password_auth {
            socket.write_all(&[0x42; 16]).await.unwrap();
            let mut response = [0; 16];
            socket.read_exact(&mut response).await.unwrap();
            assert_ne!(response, [0; 16]);
        }
        socket.write_all(&[0; 4]).await.unwrap();
        assert_eq!(socket.read_u8().await.unwrap(), 1, "the viewer shares the desktop");
        // ServerInit: 2×1 screen, 32-bit true color, and the desktop name.
        socket.write_all(&[0, 2, 0, 1, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]).await.unwrap();
        socket.write_all(&4u32.to_be_bytes()).await.unwrap();
        socket.write_all(b"test").await.unwrap();
        socket
    }

    /// The server's next ClientCutText, skipping the viewer's setup and update requests.
    async fn rfb_next_cut_text(socket: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt as _;

        loop {
            match socket.read_u8().await.unwrap() {
                0 => drop(socket.read_exact(&mut [0; 19]).await.unwrap()),
                2 => {
                    socket.read_u8().await.unwrap();
                    let count = socket.read_u16().await.unwrap();
                    socket.read_exact(&mut vec![0; usize::from(count) * 4]).await.unwrap();
                }
                3 => drop(socket.read_exact(&mut [0; 9]).await.unwrap()),
                6 => {
                    socket.read_exact(&mut [0; 3]).await.unwrap();
                    let length = socket.read_u32().await.unwrap();
                    let mut text = vec![0; length as usize];
                    socket.read_exact(&mut text).await.unwrap();
                    return String::from_utf8(text).unwrap();
                }
                other => panic!("unexpected RFB message {other}"),
            }
        }
    }

    #[tokio::test]
    async fn vnc_shares_clipboard_text_both_ways_until_sharing_stops() {
        use futures::StreamExt as _;
        use tokio::io::AsyncWriteExt as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut target = target(Protocol::Vnc, listener.local_addr().unwrap().port());
        target.password = None;
        let server = tokio::spawn(async move {
            let mut socket = rfb_accept(&listener, false).await;
            // This PC's text arrives with VNC's line breaks.
            assert_eq!(rfb_next_cut_text(&mut socket).await, "local\ntext");
            // ServerCutText: the desktop copied.
            let copied = b"remote\ntext";
            socket.write_all(&[3, 0, 0, 0]).await.unwrap();
            socket.write_all(&(copied.len() as u32).to_be_bytes()).await.unwrap();
            socket.write_all(copied).await.unwrap();
            // Sharing stopped: the next offer never comes, only the one after it is back on.
            assert_eq!(rfb_next_cut_text(&mut socket).await, "again");
        });
        let mut connection = spawn(target);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match connection.events.next().await.expect("desktop event") {
                    DesktopEvent::Status(Status::Connected) => connection.send(Input::Clipboard("local\r\ntext".into())),
                    DesktopEvent::Clipboard(text) => {
                        assert_eq!(text, for_this_pc("remote\ntext"));
                        break;
                    }
                    DesktopEvent::Status(Status::Disconnected(reason)) => panic!("connection ended: {reason}"),
                    _ => {}
                }
            }
            connection.send(Input::ShareClipboard(false));
            connection.send(Input::Clipboard("not shared".into()));
            connection.send(Input::ShareClipboard(true));
            connection.send(Input::Clipboard("again".into()));
            server.await.unwrap();
        })
        .await
        .expect("clipboard round trip");
    }

    /// A desktop nobody looks at isn't paid for: the server is asked for the next picture only
    /// while the last one gets drawn, and again as soon as it is.
    #[tokio::test]
    async fn vnc_stops_asking_for_pictures_nobody_draws() {
        use std::sync::atomic::AtomicUsize;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut target = target(Protocol::Vnc, listener.local_addr().unwrap().port());
        target.password = None;
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let _server = tokio::spawn(async move {
            let mut socket = rfb_accept(&listener, false).await;
            while let Ok(message) = socket.read_u8().await {
                match message {
                    0 => drop(socket.read_exact(&mut [0; 19]).await.unwrap()),
                    2 => {
                        socket.read_u8().await.unwrap();
                        let count = socket.read_u16().await.unwrap();
                        socket.read_exact(&mut vec![0; usize::from(count) * 4]).await.unwrap();
                    }
                    3 => {
                        // Something always changed, as with a video playing.
                        socket.read_exact(&mut [0; 9]).await.unwrap();
                        let n = count.fetch_add(1, Ordering::Relaxed) as u8;
                        socket.write_all(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 1, 0, 0, 0, 0, n, 2, 3, 0, 4, 5, 6, 0]).await.unwrap();
                    }
                    other => panic!("unexpected RFB message {other}"),
                }
            }
        });
        let connection = spawn(target);
        let draw_for = async |time: Duration| {
            let end = std::time::Instant::now() + time;
            while std::time::Instant::now() < end {
                connection.drawn();
                tokio::time::sleep(Duration::from_millis(16)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            while asked.load(Ordering::Relaxed) < 3 {
                draw_for(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("pictures while drawn");
        // Not drawn: a few more ticks, then only the idle refresh, seconds apart.
        tokio::time::sleep(Duration::from_millis(800)).await;
        let before = asked.load(Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let undrawn = asked.load(Ordering::Relaxed) - before;
        assert!(undrawn <= 1, "asked {undrawn} times for pictures nobody drew");
        // Shown again: at once, not at the next idle refresh.
        let before = asked.load(Ordering::Relaxed);
        draw_for(Duration::from_millis(1000)).await;
        let drawn = asked.load(Ordering::Relaxed) - before;
        assert!(drawn >= 5, "asked only {drawn} times once drawn again");
    }

    /// A loopback RFB server exercises the real adapter, not just the framebuffer helpers.
    async fn vnc_round_trip(password_auth: bool) {
        use futures::StreamExt as _;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut target = target(Protocol::Vnc, listener.local_addr().unwrap().port());
        target.password = None;
        let server = tokio::spawn(async move {
            let mut socket = rfb_accept(&listener, password_auth).await;
            let mut sent = false;
            loop {
                match socket.read_u8().await.unwrap() {
                    0 => {
                        let mut format = [0; 19];
                        socket.read_exact(&mut format).await.unwrap();
                    }
                    2 => {
                        socket.read_u8().await.unwrap();
                        let count = socket.read_u16().await.unwrap();
                        let mut encodings = vec![0; usize::from(count) * 4];
                        socket.read_exact(&mut encodings).await.unwrap();
                    }
                    3 => {
                        let mut request = [0; 9];
                        socket.read_exact(&mut request).await.unwrap();
                        if !sent {
                            // FramebufferUpdate, one raw rectangle in the requested BGRA format.
                            socket.write_all(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 1, 0, 0, 0, 0, 1, 2, 3, 0, 4, 5, 6, 0]).await.unwrap();
                            sent = true;
                        }
                    }
                    4 => {
                        assert_eq!(socket.read_u8().await.unwrap(), 1);
                        socket.read_u16().await.unwrap();
                        assert_eq!(socket.read_u32().await.unwrap(), 0xff09, "Tab reaches the server");
                        return;
                    }
                    other => panic!("unexpected RFB message {other}"),
                }
            }
        });
        let mut connection = spawn(target);
        let mut remembered = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match connection.events.next().await.expect("desktop event") {
                    DesktopEvent::Prompt(DesktopPrompt::SignIn { needs_user, reply, .. }) => {
                        assert!(password_auth);
                        assert!(!needs_user);
                        reply.send(Some(SignIn { user: None, password: Zeroizing::new("test".into()), remember: true })).ok().unwrap();
                    }
                    DesktopEvent::Remember { .. } => remembered = true,
                    DesktopEvent::Status(Status::Disconnected(reason)) => panic!("connection ended: {reason}"),
                    DesktopEvent::Picture => {
                        connection.drawn();
                        let picture = connection.picture.lock().unwrap();
                        if picture.bgra == [1, 2, 3, 255, 4, 5, 6, 255] {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            assert_eq!(remembered, password_auth);
            let key = keys::from_keystroke("tab", None, false, false).unwrap();
            connection.send(Input::Key { key, down: true });
            server.await.unwrap();
        })
        .await
        .expect("RFB sign-in, frame and input round trip");
    }

    #[tokio::test]
    async fn vnc_receives_a_frame_and_sends_input() {
        vnc_round_trip(false).await;
    }

    #[tokio::test]
    async fn vnc_prompts_for_a_password_and_remembers_it_after_sign_in() {
        vnc_round_trip(true).await;
    }

    /// A picture whose every pixel is different, so a pixel out of place shows.
    fn numbered(width: u32, height: u32) -> Picture {
        let mut p = picture(width, height);
        let pixels: Vec<u8> = (0..width * height).flat_map(|i| [i as u8, (i >> 8) as u8, 7, 0xff]).collect();
        p.put(0, 0, width, height, &pixels, width as usize * 4);
        p
    }

    /// CopyRect done the obvious way: the source read whole before anything is written.
    fn copied_through_a_buffer(p: &Picture, to: (u32, u32), from: (u32, u32), width: u32, height: u32) -> Vec<u8> {
        let mut expected = p.bgra.clone();
        if to.0 + width > p.width || to.1 + height > p.height || from.0 + width > p.width || from.1 + height > p.height {
            return expected;
        }
        for row in 0..height {
            for col in 0..width {
                let at = |(x, y): (u32, u32)| (((y + row) * p.width + x + col) * 4) as usize;
                expected[at(to)..at(to) + 4].copy_from_slice(&p.bgra[at(from)..at(from) + 4]);
            }
        }
        expected
    }

    #[test]
    fn copying_in_place_matches_copying_through_a_buffer_for_every_overlap() {
        // Every source and destination on a small screen, every size: shifts up, down, left,
        // right and diagonally, overlapping or not, and rectangles reaching past the edge.
        let (w, h) = (6, 5);
        let original = numbered(w, h);
        let points: Vec<(u32, u32)> = (0..=w).flat_map(|x| (0..=h).map(move |y| (x, y))).collect();
        for &from in &points {
            for &to in &points {
                for (width, height) in (1..=w).flat_map(|width| (1..=h).map(move |height| (width, height))) {
                    let mut p = numbered(w, h);
                    let expected = copied_through_a_buffer(&original, to, from, width, height);
                    p.copy(to, from, width, height);
                    assert_eq!(p.bgra, expected, "{width}×{height} from {from:?} to {to:?}");
                }
            }
        }
    }

    #[test]
    fn scrolling_moves_rows_and_keeps_the_rest() {
        let firsts = |p: &Picture| p.bgra.chunks(4).map(|px| px[0]).collect::<Vec<u8>>();
        // Up a row, as a terminal scrolls: the last row stays as it was.
        let mut p = numbered(2, 3);
        p.copy((0, 0), (0, 1), 2, 2);
        assert_eq!(firsts(&p), [2, 3, 4, 5, 4, 5]);
        // Down a row: the first row stays.
        let mut p = numbered(2, 3);
        p.copy((0, 1), (0, 0), 2, 2);
        assert_eq!(firsts(&p), [0, 1, 0, 1, 2, 3]);
        // Left within one row.
        let mut p = numbered(3, 1);
        p.copy((0, 0), (1, 0), 2, 1);
        assert_eq!(firsts(&p), [1, 2, 2]);
    }

    #[test]
    fn a_copy_reaching_past_the_edge_is_ignored() {
        let mut p = numbered(4, 4);
        let (before, version) = (p.bgra.clone(), p.version);
        p.copy((3, 0), (0, 0), 2, 1);
        p.copy((0, 0), (0, 3), 1, 2);
        p.copy((u32::MAX, 0), (0, 0), 2, 1);
        p.copy((0, 0), (0, 0), u32::MAX, u32::MAX);
        p.copy((1, 1), (0, 0), 0, 2);
        assert_eq!((p.bgra, p.version), (before, version));
    }

    /// The view's copy of the picture: the tiles it has taken, each as `cut` from the picture
    /// then.
    struct Drawn {
        grid: Option<Grid>,
        tiles: Vec<tiles::Tile>,
    }

    impl Drawn {
        fn new() -> Self {
            Self { grid: None, tiles: Vec::new() }
        }

        /// Take tiles from `p` as the view does, and check the copy is the picture again.
        /// Returns the tiles taken.
        fn take(&mut self, p: &mut Picture) -> Vec<usize> {
            let update = p.take_tiles(self.grid);
            let taken: Vec<usize> = update.tiles.iter().map(|(index, _)| *index).collect();
            if update.all {
                assert_eq!(taken, (0..update.grid.len()).collect::<Vec<_>>());
                self.tiles.clear();
                self.tiles.extend(update.tiles.into_iter().map(|(_, tile)| tile));
            } else {
                for (index, tile) in update.tiles {
                    self.tiles[index] = tile;
                }
            }
            self.grid = Some(update.grid);
            let grid = p.grid();
            for (index, tile) in self.tiles.iter().enumerate().take(grid.len()) {
                assert!(*tile == grid.cut(&p.bgra, index), "tile {index} is out of date");
            }
            taken
        }
    }

    #[test]
    fn only_the_tiles_a_change_touches_are_taken() {
        let mut p = numbered(600, 300);
        let mut drawn = Drawn::new();
        assert_eq!(drawn.take(&mut p), [0, 1, 2, 3, 4, 5], "the first take is every tile");
        // Nothing changed since: nothing is taken.
        assert!(drawn.take(&mut p).is_empty());
        // Writing the exact same pixels back (with any source alpha) takes no tiles and doesn't bump version.
        let version = p.version;
        let mut same = p.bgra.clone();
        same.as_chunks_mut::<4>().0.iter_mut().for_each(|px| px[3] = 0);
        p.put(0, 0, 600, 300, &same, 600 * 4);
        assert_eq!(p.version, version);
        assert!(drawn.take(&mut p).is_empty());
        // A full-screen union where only two opposite corners changed marks only those two tiles.
        let mut corners = p.bgra.clone();
        corners[4] ^= 0x55;
        corners[(299 * 600 + 599) * 4] ^= 0x55;
        p.put(0, 0, 600, 300, &corners, 600 * 4);
        assert_eq!(drawn.take(&mut p), [0, 5]);
        // A change on a tile's corner pixel marks all four tiles whose 1-pixel border touches it.
        let (ex, ey) = (p.grid().x(1), p.grid().y(1));
        let corner_px = [p.bgra[((ey - 1) * 600 + (ex - 1)) as usize * 4] ^ 1, 0, 0, 0];
        p.put(ex - 1, ey - 1, 1, 1, &corner_px, 4);
        assert_eq!(drawn.take(&mut p), [0, 1, 3, 4]);
        p.put(10, 10, 4, 4, &[1; 4 * 4 * 4], 16);
        assert_eq!(drawn.take(&mut p), [0]);
        // On the edge between two tiles, both: one holds it, the other's border shows it.
        let edge = p.grid().x(1);
        p.put(edge - 1, 10, 1, 1, &[2; 4], 4);
        assert_eq!(drawn.take(&mut p), [0, 1]);
        p.copy((0, 290), (0, 0), 20, 10);
        assert_eq!(drawn.take(&mut p), [3]);
        // Truncated source buffers are ignored safely without panicking.
        p.put(0, 0, 10, 10, &[1, 2, 3], 40);
        assert!(drawn.take(&mut p).is_empty());
        // A take after nothing was drawn, or of another grid, is every tile.
        assert_eq!(p.take_tiles(None).tiles.len(), 6);
        assert!(p.take_tiles(Some(Grid::new(600, 301))).all);
    }

    #[test]
    fn after_a_resize_or_a_whole_screen_change_every_tile_is_taken() {
        let mut p = numbered(600, 300);
        let mut drawn = Drawn::new();
        drawn.take(&mut p);
        // Resized to the same size: the server may have drawn a new desktop.
        p.resize(600, 300).unwrap();
        assert_eq!(drawn.take(&mut p).len(), 6);
        p.resize(300, 200).unwrap();
        assert_eq!(drawn.take(&mut p), [0, 1]);
        assert_eq!(drawn.grid, Some(Grid::new(300, 200)));
        // A put of the whole screen marks it all at once.
        p.put(0, 0, 300, 200, &[7, 8, 9, 0xff].repeat(300 * 200), 300 * 4);
        assert!(p.damage.all);
        assert_eq!(drawn.take(&mut p), [0, 1]);
        assert!(!p.damage.all && p.damage.tiles.iter().all(|changed| !changed));
    }

    #[test]
    fn copies_stay_exact_through_many_changes_between_takes() {
        // A small deterministic generator: puts and copies anywhere, sometimes past the edge or
        // across whole rows, many of them between some takes.
        let mut seed = 0x2545_f491_u32;
        let mut next = |below: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % below
        };
        let (w, h) = (700, 530);
        let mut p = numbered(w, h);
        let mut drawn = Drawn::new();
        drawn.take(&mut p);
        for round in 0..60 {
            for _ in 0..next(40) {
                let (mut x, y, mut width, height) = (next(w + 2), next(h + 2), next(300) + 1, next(300) + 1);
                // Some whole rows, as a scrolled screen sends.
                if next(4) == 0 {
                    (x, width) = (0, w);
                }
                if next(2) == 0 {
                    let fill = [round as u8, x as u8, y as u8, 0];
                    p.put(x, y, width, height, &fill.repeat((width * height) as usize), width as usize * 4);
                } else {
                    p.copy((x, y), (next(w), next(h)), width, height);
                }
            }
            drawn.take(&mut p);
        }
    }


    /// Partial-update cost of the view's refresh: tiles taken from the picture, turned into
    /// images, and the replaced ones dropped. "Uploaded" is the bytes of new images, which gpui
    /// copies to the GPU. Run with `cargo test --lib frame_bench_ -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn frame_bench_partial_updates() {
        use crate::ui::desktop_view::tiles::TiledImage;
        use std::time::{Duration, Instant};
        for (w, h) in [(1920u32, 1080u32), (3840, 2160)] {
            let cases = [("cursor 32x32", 32u32, 32u32, 300usize), ("text 600x20", 600, 20, 300), ("full", w, h, 30)];
            for (name, rw, rh, n) in cases {
                let mut p = picture(w, h);
                let mut image = None;
                let fill = vec![0x55u8; (rw * rh * 4) as usize];
                let (mut spent, mut uploaded) = (Duration::ZERO, 0usize);
                for i in 0..=n {
                    let (x, y) = ((i as u32 * 37) % (w - rw + 1), (i as u32 * 23) % (h - rh + 1));
                    p.put(x, y, rw, rh, &fill, rw as usize * 4);
                    let start = Instant::now();
                    let drawn = image.as_ref().map(|image: &TiledImage| image.grid);
                    let update = p.take_tiles(drawn);
                    let bytes: usize = update.tiles.iter().map(|(_, tile)| tile.pixels.len()).sum();
                    drop(TiledImage::apply(&mut image, update));
                    // The first frame only fills the view.
                    if i > 0 {
                        spent += start.elapsed();
                        uploaded += bytes;
                    }
                }
                println!(
                    "{w}x{h} {name:<13} {:>9.1} us/frame  {:>8.1} KiB uploaded/frame",
                    spent.as_secs_f64() * 1e6 / n as f64,
                    uploaded as f64 / 1024. / n as f64
                );
            }
        }
    }

    #[test]
    #[ignore = "Picture::put / copy_opaque micro-benchmark"]
    fn bench_copy_opaque_frames() {
        use std::time::Instant;
        for (name, w, h, rw, rh, n) in [
            ("1080p full", 1920u32, 1080u32, 1920u32, 1080u32, 40usize),
            ("4k full", 3840, 2160, 3840, 2160, 20),
            ("1080p partial 600x200", 1920, 1080, 600, 200, 400),
        ] {
            let mut p = picture(w, h);
            let src: Vec<u8> = (0..(rw * rh * 4) as usize).map(|i| (i * 29) as u8).collect();
            let stride = rw as usize * 4;
            // Warm up once.
            p.put(0, 0, rw, rh, &src, stride);
            let t0 = Instant::now();
            for i in 0..n {
                let x = (i as u32 * 13) % (w - rw + 1);
                let y = (i as u32 * 7) % (h - rh + 1);
                p.put(x, y, rw, rh, &src, stride);
            }
            let elapsed = t0.elapsed();
            std::hint::black_box(&p.bgra);
            let bytes = (rw as f64 * rh as f64 * 4.0) * n as f64;
            eprintln!(
                "{name:<22} {:>8.1} us/frame  {:>7.2} GiB/s",
                elapsed.as_secs_f64() * 1e6 / n as f64,
                bytes / elapsed.as_secs_f64() / (1024.0 * 1024.0 * 1024.0),
            );
        }
    }

    #[test]
    fn a_domain_can_be_typed_in_front_of_the_user() {
        assert_eq!(split_domain("CORP\\ada", None), ("ada".into(), Some("CORP".into())));
        assert_eq!(split_domain("ada", Some("CORP")), ("ada".into(), Some("CORP".into())));
        assert_eq!(split_domain("ada@corp.example", Some("")), ("ada@corp.example".into(), None));
        assert_eq!(split_domain("ada@corp.example", Some("CORP")), ("ada@corp.example".into(), None));
    }
}
