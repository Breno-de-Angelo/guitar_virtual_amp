//! Filled music glyphs (flags and rests) for the notation and tab rhythm,
//! drawn from outlines in staff spaces. egui only fills convex shapes, so
//! each outline is triangulated once (ear clipping) and painted as a mesh
//! with a thin stroke around it for anti-aliasing.
//!
//! The proportions follow Bravura's SMuFL metadata: an eighth flag is about
//! 1.05 × 3.2 spaces, a quarter rest 1.1 × 3, an eighth rest 1 × 1.7.

use std::sync::OnceLock;

use eframe::egui::{self, Color32, Pos2, Shape, Stroke, pos2, vec2};
use eframe::epaint::Mesh;

/// Flag of a stem-up note, from the stem's end (x = 0 is the stem's right
/// edge) towards the notehead. Mirrored vertically for stem-down notes.
const FLAG: &str = "M -0.1 0 C 0.08 0.4 0.48 0.75 0.76 1.2 C 1.1 1.7 1.16 2.45 0.82 3.25 \
     L 0.74 3.2 C 0.96 2.6 0.86 2.0 0.5 1.62 C 0.3 1.42 0.08 1.3 -0.1 1.25 Z";

/// Quarter rest, centred on the middle line.
const QUARTER_REST: &str = "M -0.15 -1.5 C 0.1 -1.25 0.45 -0.95 0.62 -0.72 \
     C 0.4 -0.4 0.14 -0.22 0.08 0.02 C 0.15 0.2 0.4 0.38 0.62 0.55 L 0.56 0.6 \
     C 0.25 0.45 -0.05 0.5 -0.05 0.78 C -0.05 1.0 0.08 1.25 0.2 1.5 L 0.12 1.52 \
     C -0.2 1.25 -0.45 1.0 -0.42 0.68 C -0.4 0.42 -0.15 0.3 0.12 0.33 L -0.44 -0.12 \
     C -0.16 -0.42 0.12 -0.66 0.3 -0.9 C 0.1 -1.15 -0.05 -1.3 -0.15 -1.5 Z";

/// One hook of an eighth (sixteenth...) rest: the dot and the arm that
/// joins the rest's stem at (0, 0).
const REST_HOOK: &str = "M 0.04 -0.08 L 0.08 0.08 C -0.18 0.38 -0.46 0.5 -0.7 0.5 \
     C -0.88 0.5 -1.0 0.37 -1.0 0.2 C -1.0 0.03 -0.87 -0.1 -0.7 -0.1 \
     C -0.54 -0.1 -0.42 0.0 -0.42 0.16 C -0.26 0.2 -0.1 0.1 0.04 -0.08 Z";

/// An outline flattened to points, with triangles indexing into them.
struct Outline {
    points: Vec<[f32; 2]>,
    triangles: Vec<[u32; 3]>,
}

/// Parses the `M`, `L`, `C` and `Z` commands of an SVG path (absolute
/// coordinates only) into a polygon.
fn flatten(path: &str) -> Vec<[f32; 2]> {
    let mut tokens = path.split_whitespace();
    let point = |tokens: &mut std::str::SplitWhitespace| {
        let mut num = || tokens.next().and_then(|t| t.parse::<f32>().ok()).unwrap_or(0.0);
        [num(), num()]
    };
    let mut points: Vec<[f32; 2]> = Vec::new();
    while let Some(cmd) = tokens.next() {
        match cmd {
            "M" | "L" => {
                let p = point(&mut tokens);
                points.push(p);
            }
            "C" => {
                let p0 = points.last().copied().unwrap_or([0.0, 0.0]);
                let (c1, c2, p3) = (point(&mut tokens), point(&mut tokens), point(&mut tokens));
                const STEPS: usize = 10;
                for k in 1..=STEPS {
                    let t = k as f32 / STEPS as f32;
                    let u = 1.0 - t;
                    let w = [u * u * u, 3.0 * t * u * u, 3.0 * t * t * u, t * t * t];
                    points.push([
                        w[0] * p0[0] + w[1] * c1[0] + w[2] * c2[0] + w[3] * p3[0],
                        w[0] * p0[1] + w[1] * c1[1] + w[2] * c2[1] + w[3] * p3[1],
                    ]);
                }
            }
            _ => {}
        }
    }
    // Drop repeated points (the closing point, joins between segments).
    points.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4);
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    points
}

fn cross(o: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Ear-clipping triangulation of a simple polygon.
fn triangulate(points: &[[f32; 2]]) -> Vec<[u32; 3]> {
    let n = points.len();
    let area: f32 = (0..n).map(|i| cross([0.0, 0.0], points[i], points[(i + 1) % n])).sum();
    let orientation = area.signum();
    let mut ring: Vec<usize> = (0..n).collect();
    let mut triangles = Vec::with_capacity(n.saturating_sub(2));
    while ring.len() > 3 {
        let m = ring.len();
        let ear = (0..m).find(|&i| {
            let (a, b, c) = (ring[(i + m - 1) % m], ring[i], ring[(i + 1) % m]);
            let (pa, pb, pc) = (points[a], points[b], points[c]);
            if cross(pa, pb, pc) * orientation <= 0.0 {
                return false;
            }
            !ring.iter().any(|&k| {
                k != a && k != b && k != c && {
                    let p = points[k];
                    let (d1, d2, d3) = (cross(pa, pb, p), cross(pb, pc, p), cross(pc, pa, p));
                    d1 * orientation >= 0.0 && d2 * orientation >= 0.0 && d3 * orientation >= 0.0
                }
            })
        });
        // No ear left means the rest is degenerate (collinear points):
        // drop the flattest vertex and carry on.
        let i = ear.unwrap_or_else(|| {
            (0..m)
                .min_by(|&x, &y| {
                    let f = |i: usize| cross(points[ring[(i + m - 1) % m]], points[ring[i]], points[ring[(i + 1) % m]]).abs();
                    f(x).total_cmp(&f(y))
                })
                .unwrap_or(0)
        });
        if ear.is_some() {
            triangles.push([ring[(i + m - 1) % m] as u32, ring[i] as u32, ring[(i + 1) % m] as u32]);
        }
        ring.remove(i);
    }
    if ring.len() == 3 {
        triangles.push([ring[0] as u32, ring[1] as u32, ring[2] as u32]);
    }
    triangles
}

fn outline(path: &str) -> Outline {
    let points = flatten(path);
    let triangles = triangulate(&points);
    Outline { points, triangles }
}

fn flag_outline() -> &'static Outline {
    static CELL: OnceLock<Outline> = OnceLock::new();
    CELL.get_or_init(|| outline(FLAG))
}

fn quarter_rest_outline() -> &'static Outline {
    static CELL: OnceLock<Outline> = OnceLock::new();
    CELL.get_or_init(|| outline(QUARTER_REST))
}

fn rest_hook_outline() -> &'static Outline {
    static CELL: OnceLock<Outline> = OnceLock::new();
    CELL.get_or_init(|| outline(REST_HOOK))
}

/// Paints `outline` with its origin at `origin`, one staff space = `space`
/// pixels, mirrored vertically when `flip`.
fn paint_outline(painter: &egui::Painter, outline: &Outline, origin: Pos2, space: f32, flip: bool, color: Color32) {
    let sy = if flip { -space } else { space };
    let points: Vec<Pos2> = outline.points.iter().map(|p| origin + vec2(p[0] * space, p[1] * sy)).collect();
    let mut mesh = Mesh::default();
    for &p in &points {
        mesh.colored_vertex(p, color);
    }
    for t in &outline.triangles {
        mesh.add_triangle(t[0], t[1], t[2]);
    }
    painter.add(Shape::mesh(mesh));
    // The mesh has hard edges; a hairline around it smooths them.
    painter.add(Shape::closed_line(points, Stroke::new(0.6_f32, color)));
}

/// `count` flags on a stem ending at `stem_end` (x = the stem's right edge).
/// `up`: the stem points up, so the flags hang down towards the notehead.
pub fn paint_flags(painter: &egui::Painter, stem_end: Pos2, count: usize, up: bool, space: f32, color: Color32) {
    let dir = if up { 1.0 } else { -1.0 };
    let gap = if count > 2 { 0.7 } else { 0.85 };
    for k in 0..count {
        let origin = stem_end + vec2(0.0, dir * k as f32 * gap * space);
        paint_outline(painter, flag_outline(), origin, space, !up, color);
    }
}

/// Number of flags (or beams, or rest hooks) of a note value.
pub fn flag_count(value: u16) -> usize {
    match value {
        8 => 1,
        16 => 2,
        32 => 3,
        v if v >= 64 => 4,
        _ => 0,
    }
}

/// A rest of note `value` (1 = whole, 2 = half, 4 = quarter...). `center`
/// is the middle line of the staff (or of the rhythm lane, for tabs): whole
/// rests hang from the line a space above it, half rests sit on it.
pub fn paint_rest(painter: &egui::Painter, value: u16, center: Pos2, space: f32, color: Color32) {
    let s = space;
    match value {
        0 | 1 => {
            let line_y = center.y - s;
            painter.rect_filled(egui::Rect::from_min_size(pos2(center.x - 0.6 * s, line_y), vec2(1.2 * s, 0.5 * s)), 0.0, color);
        }
        2 => {
            painter.rect_filled(
                egui::Rect::from_min_size(pos2(center.x - 0.6 * s, center.y - 0.5 * s), vec2(1.2 * s, 0.5 * s)),
                0.0,
                color,
            );
        }
        4 => paint_outline(painter, quarter_rest_outline(), center, s, false, color),
        value => {
            let hooks = flag_count(value).max(1);
            // The stem slants down-left; each hook adds a space to it.
            let top = center + vec2(0.45 * s, -0.7 * s - 0.5 * s * (hooks as f32 - 1.0));
            let step = vec2(-0.3 * s, 1.0 * s);
            let bottom = top + step * (hooks as f32 + 0.7);
            painter.line_segment([top + vec2(0.04 * s, -0.08 * s), bottom], Stroke::new((0.16 * s).max(1.1), color));
            for k in 0..hooks {
                paint_outline(painter, rest_hook_outline(), top + step * k as f32, s, false, color);
            }
        }
    }
}

/// Paints whole and half rests' reference line when there is no staff (tab
/// rhythm lane): a short ledger through the rest.
pub fn paint_rest_ledger(painter: &egui::Painter, value: u16, center: Pos2, space: f32, color: Color32) {
    let y = match value {
        0 | 1 => center.y - space,
        2 => center.y,
        _ => return,
    };
    painter.line_segment([pos2(center.x - space, y), pos2(center.x + space, y)], Stroke::new(1.0_f32, color));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(points: &[[f32; 2]], t: &[u32; 3]) -> f32 {
        cross(points[t[0] as usize], points[t[1] as usize], points[t[2] as usize]).abs() / 2.0
    }

    #[test]
    fn outlines_triangulate_without_gaps() {
        for path in [FLAG, QUARTER_REST, REST_HOOK] {
            let o = outline(path);
            let n = o.points.len();
            assert!(n > 10);
            assert_eq!(o.triangles.len(), n - 2, "{path}");
            let polygon: f32 = (0..n).map(|i| cross([0.0, 0.0], o.points[i], o.points[(i + 1) % n])).sum::<f32>().abs() / 2.0;
            let filled: f32 = o.triangles.iter().map(|t| area(&o.points, t)).sum();
            assert!((polygon - filled).abs() < polygon * 0.01, "{polygon} vs {filled}");
        }
    }

    #[test]
    fn a_flag_matches_bravura_proportions() {
        let o = outline(FLAG);
        let width = o.points.iter().map(|p| p[0]).fold(f32::MIN, f32::max);
        let height = o.points.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
        assert!((0.9..1.2).contains(&width), "{width}");
        assert!((3.0..3.4).contains(&height), "{height}");
    }
}
