//! Disjoint dirty-rectangle tracking for partial e-ink updates.
//!
//! Instead of collapsing every dirty region into one bounding box (which turns
//! an edit near the top of the screen + a statusbar update at the bottom into
//! a full-screen refresh), we maintain a compact list of disjoint rectangles,
//! merging only overlapping or nearby rects when doing so does not waste
//! excessive clean area.

use crate::display::Display;
use crate::render::{SCREEN_H, SCREEN_W};

/// Horizontal/vertical proximity (in pixels) within which two rects may merge.
const MERGE_GAP_X: usize = 32;
const MERGE_GAP_Y: usize = 32;
/// Upper bound on disjoint rects per frame to avoid excessive IPC messages.
const MAX_RECTS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    #[inline]
    pub fn x1(self) -> usize {
        self.x + self.w
    }

    #[inline]
    pub fn y1(self) -> usize {
        self.y + self.h
    }

    #[inline]
    pub fn area(self) -> usize {
        self.w * self.h
    }

    #[inline]
    pub fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.x1().max(other.x1());
        let y1 = self.y1().max(other.y1());
        Self {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }

    fn should_merge(self, other: Self) -> bool {
        let near_x = self.x <= other.x1() + MERGE_GAP_X && other.x <= self.x1() + MERGE_GAP_X;
        let near_y = self.y <= other.y1() + MERGE_GAP_Y && other.y <= self.y1() + MERGE_GAP_Y;
        if !(near_x && near_y) {
            return false;
        }
        let u = self.union(other);
        let combined = self.area() + other.area();
        let waste = u.area().saturating_sub(combined);
        waste <= combined / 2 + 8192
    }
}

#[derive(Default)]
pub struct DirtyRegion {
    rects: Vec<Rect>,
}

impl DirtyRegion {
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn add(&mut self, x: usize, y: usize, w: usize, h: usize) {
        if w == 0 || h == 0 || x >= SCREEN_W || y >= SCREEN_H {
            return;
        }
        let mut r = Rect {
            x,
            y,
            w: w.min(SCREEN_W - x),
            h: h.min(SCREEN_H - y),
        };

        // Cascade-merge with any overlapping or nearby rect.
        loop {
            let mut merged = false;
            let mut i = 0;
            while i < self.rects.len() {
                if r.should_merge(self.rects[i]) {
                    r = r.union(self.rects.swap_remove(i));
                    merged = true;
                } else {
                    i += 1;
                }
            }
            if !merged {
                break;
            }
        }
        self.rects.push(r);

        // Keep rect count bounded by merging the pair with minimum wasted area.
        while self.rects.len() > MAX_RECTS {
            let mut best = (0usize, 1usize, usize::MAX);
            for i in 0..self.rects.len() {
                for j in (i + 1)..self.rects.len() {
                    let u = self.rects[i].union(self.rects[j]);
                    let waste = u
                        .area()
                        .saturating_sub(self.rects[i].area() + self.rects[j].area());
                    if waste < best.2 {
                        best = (i, j, waste);
                    }
                }
            }
            let (i, j, _) = best;
            let b = self.rects.swap_remove(j);
            self.rects[i] = self.rects[i].union(b);
        }
    }

    /// Take the final set of rects to flush. If the overall bounding box has
    /// negligible waste (or covers >= 75% of the screen), collapses into one rect.
    pub fn take_rects(&mut self) -> Vec<Rect> {
        if self.rects.len() <= 1 {
            return std::mem::take(&mut self.rects);
        }
        let mut bbox = self.rects[0];
        let mut sum_area = 0usize;
        for &r in &self.rects {
            bbox = bbox.union(r);
            sum_area += r.area();
        }
        let screen_area = SCREEN_W * SCREEN_H;
        if bbox.area() <= sum_area.saturating_mul(5) / 4 || sum_area >= screen_area * 3 / 4 {
            self.rects.clear();
            return vec![bbox];
        }
        std::mem::take(&mut self.rects)
    }

    /// Send partial updates to `display`. Returns the list of flushed rects.
    pub fn flush_display(&mut self, display: &Display, clean: bool) -> Vec<Rect> {
        let rects = self.take_rects();
        if rects.is_empty() {
            return rects;
        }
        for &r in &rects {
            if clean {
                display.update_clean(r.x as i32, r.y as i32, r.w as i32, r.h as i32);
            } else {
                display.update_fast(r.x as i32, r.y as i32, r.w as i32, r.h as i32);
            }
        }
        display.flush_events();
        rects
    }

    pub fn clear(&mut self) {
        self.rects.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distant_top_edit_and_bottom_statusbar_stay_disjoint() {
        let mut dirty = DirtyRegion::default();
        // Edit near top of screen (row 2).
        dirty.add(160, 64, 64, 32);
        // Vim statusline / ruler near bottom (row 52).
        dirty.add(1400, 1664, 160, 32);

        let rects = dirty.take_rects();
        assert_eq!(rects.len(), 2);
        let total_area: usize = rects.iter().map(|r| r.area()).sum();
        assert!(total_area < 10_000, "expected tiny area, got {total_area}");
    }

    #[test]
    fn adjacent_typing_and_consecutive_lines_merge() {
        let mut dirty = DirtyRegion::default();
        // Adjacent characters on the same line.
        dirty.add(100, 32, 16, 32);
        dirty.add(116, 32, 16, 32);
        dirty.add(132, 32, 16, 32);
        // Next line directly below.
        dirty.add(100, 64, 48, 32);

        let rects = dirty.take_rects();
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0], Rect { x: 100, y: 32, w: 48, h: 64 });
    }

    #[test]
    fn cursor_jump_across_screen_stays_two_tiny_rects() {
        let mut dirty = DirtyRegion::default();
        dirty.add(32, 32, 16, 32);
        dirty.add(800, 1500, 16, 32);

        let rects = dirty.take_rects();
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].area(), 512);
        assert_eq!(rects[1].area(), 512);
    }
}