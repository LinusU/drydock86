//! gdi32: regions.
//!
//! A region is kept as Windows keeps it: y-x banded rectangles that do not overlap,
//! sorted top to bottom and left to right within a band, with vertically adjacent
//! bands of identical spans merged. Every operation produces that form, so
//! GetRegionData reports the same rectangles a Windows program expects and
//! EqualRgn can compare the lists.

use super::gdi32::{GdiObj, fill_rect_hdc};
use crate::api::*;
use crate::dll::user32::Rect;
use crate::export;
use crate::session::Session;
use serde::{Deserialize, Serialize};

pub const ERROR: u32 = 0;
pub const NULLREGION: u32 = 1;
pub const SIMPLEREGION: u32 = 2;
pub const COMPLEXREGION: u32 = 3;

pub const RGN_AND: u32 = 1;
pub const RGN_OR: u32 = 2;
pub const RGN_XOR: u32 = 3;
pub const RGN_DIFF: u32 = 4;
pub const RGN_COPY: u32 = 5;

const ALTERNATE: u32 = 1;
const WINDING: u32 = 2;
const RDH_RECTANGLES: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    pub rects: Vec<Rect>,
}

/// Disjoint, sorted x-intervals covering one band.
type Spans = Vec<(i32, i32)>;

fn spans_in_band(rects: &[Rect], y0: i32, y1: i32) -> Spans {
    let mut v: Spans = rects
        .iter()
        .filter(|r| r.top <= y0 && r.bottom >= y1)
        .map(|r| (r.left, r.right))
        .collect();
    v.sort();
    v
}

/// Merge possibly overlapping or touching intervals.
fn normalize_spans(mut v: Spans) -> Spans {
    v.retain(|(a, b)| a < b);
    v.sort();
    let mut out: Spans = Vec::with_capacity(v.len());
    for (a, b) in v {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Combine two span lists with a boolean operation on coverage.
fn combine_spans(a: &Spans, b: &Spans, op: impl Fn(bool, bool) -> bool) -> Spans {
    let mut xs: Vec<i32> = a.iter().chain(b).flat_map(|&(l, r)| [l, r]).collect();
    xs.sort();
    xs.dedup();
    let covers = |s: &Spans, x: i32| s.iter().any(|&(l, r)| l <= x && x < r);
    let mut out: Spans = Vec::new();
    for w in xs.windows(2) {
        if op(covers(a, w[0]), covers(b, w[0])) {
            match out.last_mut() {
                Some(last) if last.1 == w[0] => last.1 = w[1],
                _ => out.push((w[0], w[1])),
            }
        }
    }
    out
}

impl Region {
    pub fn empty() -> Region {
        Region::default()
    }

    /// The region of a rectangle given by two corners in any order.
    pub fn rect(r: Rect) -> Region {
        let r = Rect::new(
            r.left.min(r.right),
            r.top.min(r.bottom),
            r.left.max(r.right),
            r.top.max(r.bottom),
        );
        if r.is_empty() {
            Region::empty()
        } else {
            Region { rects: vec![r] }
        }
    }

    /// Build the canonical form from bands of spans, given top to bottom.
    fn from_bands(bands: Vec<(i32, i32, Spans)>) -> Region {
        let mut merged: Vec<(i32, i32, Spans)> = Vec::new();
        for (y0, y1, sp) in bands {
            if sp.is_empty() || y0 >= y1 {
                continue;
            }
            match merged.last_mut() {
                Some(last) if last.1 == y0 && last.2 == sp => last.1 = y1,
                _ => merged.push((y0, y1, sp)),
            }
        }
        Region {
            rects: merged
                .into_iter()
                .flat_map(|(y0, y1, sp)| sp.into_iter().map(move |(l, r)| Rect::new(l, y0, r, y1)))
                .collect(),
        }
    }

    /// The union of arbitrary (possibly overlapping) rectangles.
    pub fn from_rects(rects: &[Rect]) -> Region {
        let rects: Vec<Rect> = rects.iter().map(|&r| Region::rect(r)).flat_map(|r| r.rects).collect();
        let mut ys: Vec<i32> = rects.iter().flat_map(|r| [r.top, r.bottom]).collect();
        ys.sort();
        ys.dedup();
        Region::from_bands(
            ys.windows(2)
                .map(|w| (w[0], w[1], normalize_spans(spans_in_band(&rects, w[0], w[1]))))
                .collect(),
        )
    }

    pub fn combine(a: &Region, b: &Region, op: u32) -> Region {
        let f: fn(bool, bool) -> bool = match op {
            RGN_AND => |x, y| x && y,
            RGN_OR => |x, y| x || y,
            RGN_XOR => |x, y| x != y,
            RGN_DIFF => |x, y| x && !y,
            _ => return a.clone(),
        };
        let mut ys: Vec<i32> = a.rects.iter().chain(&b.rects).flat_map(|r| [r.top, r.bottom]).collect();
        ys.sort();
        ys.dedup();
        Region::from_bands(
            ys.windows(2)
                .map(|w| {
                    let sa = spans_in_band(&a.rects, w[0], w[1]);
                    let sb = spans_in_band(&b.rects, w[0], w[1]);
                    (w[0], w[1], combine_spans(&sa, &sb, f))
                })
                .collect(),
        )
    }

    /// Scan-convert a polygon: a pixel belongs to the region when its centre lies
    /// inside under the fill mode (as for CreatePolygonRgn).
    pub fn polygon(pts: &[(i32, i32)], mode: u32) -> Region {
        if pts.len() < 3 {
            return Region::empty();
        }
        let ymin = pts.iter().map(|p| p.1).min().unwrap();
        let ymax = pts.iter().map(|p| p.1).max().unwrap();
        let mut bands = Vec::new();
        for y in ymin..ymax {
            let cy = y as f64 + 0.5;
            // (x of the crossing, +1 for a downward edge, -1 for upward)
            let mut xs: Vec<(f64, i32)> = Vec::new();
            for i in 0..pts.len() {
                let (x0, y0) = pts[i];
                let (x1, y1) = pts[(i + 1) % pts.len()];
                if y0 == y1 {
                    continue;
                }
                let (lo, hi) = (y0.min(y1) as f64, y0.max(y1) as f64);
                if cy < lo || cy >= hi {
                    continue;
                }
                let x = x0 as f64 + (cy - y0 as f64) * (x1 - x0) as f64 / (y1 - y0) as f64;
                xs.push((x, if y1 > y0 { 1 } else { -1 }));
            }
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            // Inside runs: between crossing pairs (alternate), or where the winding
            // number is non-zero (winding).
            let px = |x: f64| (x - 0.5).ceil() as i32;
            let mut spans = Vec::new();
            if mode == WINDING {
                let (mut wind, mut start) = (0, 0.0);
                for &(x, d) in &xs {
                    if wind == 0 {
                        start = x;
                    }
                    wind += d;
                    if wind == 0 {
                        spans.push((px(start), px(x)));
                    }
                }
            } else {
                for pair in xs.as_chunks::<2>().0 {
                    spans.push((px(pair[0].0), px(pair[1].0)));
                }
            }
            bands.push((y, y + 1, normalize_spans(spans)));
        }
        Region::from_bands(bands)
    }

    pub fn bounds(&self) -> Rect {
        if self.rects.is_empty() {
            return Rect::default();
        }
        let mut b = self.rects[0];
        for r in &self.rects[1..] {
            b.left = b.left.min(r.left);
            b.top = b.top.min(r.top);
            b.right = b.right.max(r.right);
            b.bottom = b.bottom.max(r.bottom);
        }
        b
    }

    pub fn complexity(&self) -> u32 {
        match self.rects.len() {
            0 => NULLREGION,
            1 => SIMPLEREGION,
            _ => COMPLEXREGION,
        }
    }

    pub fn offset(&mut self, dx: i32, dy: i32) {
        for r in &mut self.rects {
            *r = Rect::new(r.left + dx, r.top + dy, r.right + dx, r.bottom + dy);
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.rects
            .iter()
            .any(|r| r.left <= x && x < r.right && r.top <= y && y < r.bottom)
    }

    pub fn intersects(&self, rc: &Rect) -> bool {
        self.rects.iter().any(|r| !r.intersect(rc).is_empty())
    }
}

pub fn region(s: &Session, h: u32) -> Option<&Region> {
    match s.gdi.objs.get(&h) {
        Some(GdiObj::Region(r)) => Some(r),
        _ => None,
    }
}

fn set_region(s: &mut Session, h: u32, r: Region) -> bool {
    match s.gdi.objs.get_mut(&h) {
        Some(GdiObj::Region(old)) => {
            *old = r;
            true
        }
        _ => false,
    }
}

fn create_rect_rgn(s: &mut Session) -> ApiResult {
    let [l, t, r, b] = s.args::<4>()?;
    let rgn = Region::rect(Rect::new(l as i32, t as i32, r as i32, b as i32));
    Ok(ApiRet::Ret(s.gdi.add(GdiObj::Region(rgn))))
}

fn create_rect_rgn_indirect(s: &mut Session) -> ApiResult {
    let [p] = s.args::<1>()?;
    let rgn = Region::rect(s.read_rect(p)?);
    Ok(ApiRet::Ret(s.gdi.add(GdiObj::Region(rgn))))
}

fn create_polygon_rgn(s: &mut Session) -> ApiResult {
    let [p, n, mode] = s.args::<3>()?;
    if n < 2 || !matches!(mode, ALTERNATE | WINDING) {
        s.set_last_error(87);
        return Ok(ApiRet::Ret(0));
    }
    let raw = s.mem.read_vec(p, n * 8)?;
    let pts: Vec<(i32, i32)> = raw
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| {
            (
                i32::from_le_bytes(c[0..4].try_into().unwrap()),
                i32::from_le_bytes(c[4..8].try_into().unwrap()),
            )
        })
        .collect();
    let rgn = Region::polygon(&pts, mode);
    Ok(ApiRet::Ret(s.gdi.add(GdiObj::Region(rgn))))
}

fn set_rect_rgn(s: &mut Session) -> ApiResult {
    let [h, l, t, r, b] = s.args::<5>()?;
    let rgn = Region::rect(Rect::new(l as i32, t as i32, r as i32, b as i32));
    Ok(ApiRet::Ret(set_region(s, h, rgn) as u32))
}

fn combine_rgn(s: &mut Session) -> ApiResult {
    let [dst, src1, src2, mode] = s.args::<4>()?;
    if !(RGN_AND..=RGN_COPY).contains(&mode) || region(s, dst).is_none() {
        return Ok(ApiRet::Ret(ERROR));
    }
    let Some(a) = region(s, src1).cloned() else {
        return Ok(ApiRet::Ret(ERROR));
    };
    let r = if mode == RGN_COPY {
        a
    } else {
        let Some(b) = region(s, src2) else {
            return Ok(ApiRet::Ret(ERROR));
        };
        Region::combine(&a, b, mode)
    };
    let c = r.complexity();
    set_region(s, dst, r);
    Ok(ApiRet::Ret(c))
}

fn equal_rgn(s: &mut Session) -> ApiResult {
    let [a, b] = s.args::<2>()?;
    match (region(s, a), region(s, b)) {
        (Some(a), Some(b)) => Ok(ApiRet::Ret((a == b) as u32)),
        // ERROR: a handle is not a region.
        _ => Ok(ApiRet::Ret(ERROR)),
    }
}

fn offset_rgn(s: &mut Session) -> ApiResult {
    let [h, dx, dy] = s.args::<3>()?;
    match s.gdi.objs.get_mut(&h) {
        Some(GdiObj::Region(r)) => {
            r.offset(dx as i32, dy as i32);
            Ok(ApiRet::Ret(r.complexity()))
        }
        _ => Ok(ApiRet::Ret(ERROR)),
    }
}

fn get_rgn_box(s: &mut Session) -> ApiResult {
    let [h, p] = s.args::<2>()?;
    let Some(r) = region(s, h) else {
        return Ok(ApiRet::Ret(ERROR));
    };
    let (b, c) = (r.bounds(), r.complexity());
    s.mem.write(p, &b.bytes())?;
    Ok(ApiRet::Ret(c))
}

fn pt_in_region(s: &mut Session) -> ApiResult {
    let [h, x, y] = s.args::<3>()?;
    Ok(ApiRet::Ret(
        region(s, h).is_some_and(|r| r.contains(x as i32, y as i32)) as u32,
    ))
}

fn rect_in_region(s: &mut Session) -> ApiResult {
    let [h, p] = s.args::<2>()?;
    let rc = s.read_rect(p)?;
    Ok(ApiRet::Ret(region(s, h).is_some_and(|r| r.intersects(&rc)) as u32))
}

fn get_region_data(s: &mut Session) -> ApiResult {
    let [h, size, p] = s.args::<3>()?;
    let Some(r) = region(s, h).cloned() else {
        return Ok(ApiRet::Ret(0));
    };
    let need = 32 + 16 * r.rects.len() as u32;
    if p == 0 {
        return Ok(ApiRet::Ret(need));
    }
    if size < need {
        return Ok(ApiRet::Ret(0));
    }
    let mut b = Vec::with_capacity(need as usize);
    b.extend(32u32.to_le_bytes());
    b.extend(RDH_RECTANGLES.to_le_bytes());
    b.extend((r.rects.len() as u32).to_le_bytes());
    b.extend((16 * r.rects.len() as u32).to_le_bytes());
    b.extend(r.bounds().bytes());
    for rc in &r.rects {
        b.extend(rc.bytes());
    }
    s.mem.write(p, &b)?;
    Ok(ApiRet::Ret(size))
}

fn ext_create_region(s: &mut Session) -> ApiResult {
    let [xform, size, p] = s.args::<3>()?;
    if p == 0 || size < 32 {
        s.set_last_error(87);
        return Ok(ApiRet::Ret(0));
    }
    let hdr = s.mem.read_vec(p, 32)?;
    let u = |o: usize| u32::from_le_bytes(hdr[o..o + 4].try_into().unwrap());
    let (hsize, kind, count) = (u(0), u(4), u(8));
    if hsize != 32 || kind != RDH_RECTANGLES || 32 + 16 * count as u64 > size as u64 {
        s.set_last_error(87);
        return Ok(ApiRet::Ret(0));
    }
    let data = s.mem.read_vec(p + 32, count * 16)?;
    let mut rects: Vec<Rect> = data.as_chunks::<16>().0.iter().map(|c| Rect::from_bytes(c)).collect();
    if xform != 0 {
        // XFORM: eM11, eM12, eM21, eM22, eDx, eDy.
        let x = s.mem.read_vec(xform, 24)?;
        let f = |o: usize| f32::from_le_bytes(x[o..o + 4].try_into().unwrap());
        let (m11, m12, m21, m22, dx, dy) = (f(0), f(4), f(8), f(12), f(16), f(20));
        if m12 != 0.0 || m21 != 0.0 {
            s.missing("ExtCreateRegion", "rotating or shearing transforms".to_string());
            return Ok(ApiRet::Ret(0));
        }
        let tx = |v: i32, m: f32, d: f32| (v as f32 * m + d).round() as i32;
        for r in &mut rects {
            *r = Rect::new(
                tx(r.left, m11, dx),
                tx(r.top, m22, dy),
                tx(r.right, m11, dx),
                tx(r.bottom, m22, dy),
            );
        }
    }
    let rgn = Region::from_rects(&rects);
    Ok(ApiRet::Ret(s.gdi.add(GdiObj::Region(rgn))))
}

pub fn fill_region(s: &mut Session, hdc: u32, rgn: &Region, brush: u32) -> Result<(), ApiError> {
    for r in &rgn.rects {
        fill_rect_hdc(s, hdc, r, brush)?;
    }
    Ok(())
}

fn fill_rgn(s: &mut Session) -> ApiResult {
    let [hdc, h, brush] = s.args::<3>()?;
    let Some(r) = region(s, h).cloned() else {
        return Ok(ApiRet::Ret(0));
    };
    if s.gdi.dc(hdc).is_none() {
        return Ok(ApiRet::Ret(0));
    }
    fill_region(s, hdc, &r, brush)?;
    Ok(ApiRet::Ret(1))
}

fn paint_rgn(s: &mut Session) -> ApiResult {
    let [hdc, h] = s.args::<2>()?;
    let Some(r) = region(s, h).cloned() else {
        return Ok(ApiRet::Ret(0));
    };
    let Some(brush) = s.gdi.dc(hdc).map(|d| d.brush) else {
        return Ok(ApiRet::Ret(0));
    };
    fill_region(s, hdc, &r, brush)?;
    Ok(ApiRet::Ret(1))
}

pub static GDI32_REGION_EXPORTS: &[ExportDef] = &[
    export!("CombineRgn", 4, combine_rgn),
    export!("CreatePolygonRgn", 3, create_polygon_rgn),
    export!("CreateRectRgn", 4, create_rect_rgn),
    export!("CreateRectRgnIndirect", 1, create_rect_rgn_indirect),
    export!("EqualRgn", 2, equal_rgn),
    export!("ExtCreateRegion", 3, ext_create_region),
    export!("FillRgn", 3, fill_rgn),
    export!("GetRegionData", 3, get_region_data),
    export!("GetRgnBox", 2, get_rgn_box),
    export!("OffsetRgn", 3, offset_rgn),
    export!("PaintRgn", 2, paint_rgn),
    export!("PtInRegion", 3, pt_in_region),
    export!("RectInRegion", 2, rect_in_region),
    export!("SetRectRgn", 5, set_rect_rgn),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> Rect {
        Rect::new(l, t, rr, b)
    }

    #[test]
    fn union_is_banded() {
        // Two overlapping squares: three bands, the middle one a single span.
        let a = Region::rect(r(0, 0, 10, 10));
        let b = Region::rect(r(5, 5, 15, 15));
        let u = Region::combine(&a, &b, RGN_OR);
        assert_eq!(u.rects, vec![r(0, 0, 10, 5), r(0, 5, 15, 10), r(5, 10, 15, 15)]);
        assert_eq!(u.complexity(), COMPLEXREGION);
        assert_eq!(u.bounds(), r(0, 0, 15, 15));
    }

    #[test]
    fn boolean_operations() {
        let a = Region::rect(r(0, 0, 10, 10));
        let b = Region::rect(r(5, 0, 15, 10));
        assert_eq!(Region::combine(&a, &b, RGN_AND).rects, vec![r(5, 0, 10, 10)]);
        assert_eq!(Region::combine(&a, &b, RGN_DIFF).rects, vec![r(0, 0, 5, 10)]);
        assert_eq!(
            Region::combine(&a, &b, RGN_XOR).rects,
            vec![r(0, 0, 5, 10), r(10, 0, 15, 10)]
        );
        // Adjacent rectangles merge into one.
        assert_eq!(
            Region::combine(&Region::rect(r(0, 0, 5, 10)), &Region::rect(r(5, 0, 9, 10)), RGN_OR).rects,
            vec![r(0, 0, 9, 10)]
        );
        // A hole: four rectangles around it.
        let hole = Region::combine(&Region::rect(r(0, 0, 9, 9)), &Region::rect(r(3, 3, 6, 6)), RGN_DIFF);
        assert_eq!(
            hole.rects,
            vec![r(0, 0, 9, 3), r(0, 3, 3, 6), r(6, 3, 9, 6), r(0, 6, 9, 9)]
        );
        assert!(
            Region::combine(&a, &Region::rect(r(20, 20, 30, 30)), RGN_AND)
                .rects
                .is_empty()
        );
    }

    #[test]
    fn normalised_rect() {
        assert_eq!(Region::rect(r(10, 10, 0, 0)).rects, vec![r(0, 0, 10, 10)]);
        assert_eq!(Region::rect(r(-1, -1, 0, 0)).rects, vec![r(-1, -1, 0, 0)]);
        assert!(Region::rect(r(3, 3, 3, 9)).rects.is_empty());
    }

    #[test]
    fn polygons() {
        // A polygon along a rectangle covers the same pixels as the rectangle.
        let sq = Region::polygon(&[(0, 0), (10, 0), (10, 10), (0, 10)], ALTERNATE);
        assert_eq!(sq.rects, vec![r(0, 0, 10, 10)]);
        // A right triangle: pixel centres strictly left of the hypotenuse, so row y
        // covers x < 9 - y and the last row is empty.
        let tri = Region::polygon(&[(0, 0), (10, 0), (0, 10)], ALTERNATE);
        assert_eq!(tri.rects[0], r(0, 0, 9, 1));
        assert_eq!(tri.rects.len(), 9);
        assert!(tri.contains(0, 8) && !tri.contains(1, 8));
        // Winding fills a self-overlapping star's centre; alternate leaves it out.
        let star = [(5, 0), (8, 10), (0, 3), (10, 3), (2, 10)];
        assert!(Region::polygon(&star, WINDING).contains(5, 5));
        assert!(!Region::polygon(&star, ALTERNATE).contains(5, 5));
    }

    #[test]
    fn from_overlapping_rects() {
        let rg = Region::from_rects(&[r(0, 0, 4, 4), r(2, 2, 6, 6), r(0, 0, 4, 4)]);
        assert_eq!(
            rg,
            Region::combine(&Region::rect(r(0, 0, 4, 4)), &Region::rect(r(2, 2, 6, 6)), RGN_OR)
        );
    }
}
