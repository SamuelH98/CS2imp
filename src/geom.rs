//! Brush geometry: planes -> convex polyhedron.

use std::ops::{Add, Div, Mul, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct V3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

pub const fn v3(x: f64, y: f64, z: f64) -> V3 {
    V3 { x, y, z }
}

impl Add for V3 {
    type Output = V3;
    fn add(self, o: V3) -> V3 { v3(self.x + o.x, self.y + o.y, self.z + o.z) }
}
impl Sub for V3 {
    type Output = V3;
    fn sub(self, o: V3) -> V3 { v3(self.x - o.x, self.y - o.y, self.z - o.z) }
}
impl Mul<f64> for V3 {
    type Output = V3;
    fn mul(self, k: f64) -> V3 { v3(self.x * k, self.y * k, self.z * k) }
}
impl Div<f64> for V3 {
    type Output = V3;
    fn div(self, k: f64) -> V3 { v3(self.x / k, self.y / k, self.z / k) }
}

impl V3 {
    pub fn dot(self, o: V3) -> f64 { self.x * o.x + self.y * o.y + self.z * o.z }
    pub fn cross(self, o: V3) -> V3 {
        v3(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    pub fn len(self) -> f64 { self.dot(self).sqrt() }
    pub fn norm(self) -> V3 {
        let l = self.len();
        if l < 1e-12 { self } else { self / l }
    }
    pub fn min(self, o: V3) -> V3 { v3(self.x.min(o.x), self.y.min(o.y), self.z.min(o.z)) }
    pub fn max(self, o: V3) -> V3 { v3(self.x.max(o.x), self.y.max(o.y), self.z.max(o.z)) }
}

/// Outward-facing plane: points inside the brush satisfy `dist(p) <= 0`.
#[derive(Clone, Copy, Debug)]
pub struct Plane {
    pub n: V3,
    pub d: f64,
}

impl Plane {
    /// VMF plane points are clockwise when viewed from outside the brush.
    pub fn from_points(a: V3, b: V3, c: V3) -> Option<Plane> {
        let n = (c - a).cross(b - a);
        let l = n.len();
        if l < 1e-9 {
            return None;
        }
        let n = n / l;
        Some(Plane { n, d: n.dot(a) })
    }
    pub fn dist(&self, p: V3) -> f64 { self.n.dot(p) - self.d }
}

/// Parse `"(x y z) (x y z) (x y z)"`.
pub fn parse_plane(s: &str) -> Option<[V3; 3]> {
    let cleaned: String = s.chars().map(|c| if c == '(' || c == ')' { ' ' } else { c }).collect();
    let nums: Vec<f64> = cleaned.split_whitespace().filter_map(|t| t.parse().ok()).collect();
    if nums.len() != 9 {
        return None;
    }
    Some([
        v3(nums[0], nums[1], nums[2]),
        v3(nums[3], nums[4], nums[5]),
        v3(nums[6], nums[7], nums[8]),
    ])
}

const EPS: f64 = 1e-4;

fn base_polygon(pl: &Plane) -> Vec<V3> {
    let up = if pl.n.z.abs() < 0.9 { v3(0.0, 0.0, 1.0) } else { v3(1.0, 0.0, 0.0) };
    let u = pl.n.cross(up).norm();
    let v = pl.n.cross(u);
    let c = pl.n * pl.d;
    let big = 1.0e6;
    vec![
        c - u * big - v * big,
        c + u * big - v * big,
        c + u * big + v * big,
        c - u * big + v * big,
    ]
}

fn clip(poly: &[V3], pl: &Plane) -> Vec<V3> {
    let mut out = Vec::with_capacity(poly.len() + 2);
    for k in 0..poly.len() {
        let a = poly[k];
        let b = poly[(k + 1) % poly.len()];
        let da = pl.dist(a) - EPS;
        let db = pl.dist(b) - EPS;
        let ina = da <= 0.0;
        let inb = db <= 0.0;
        if ina {
            out.push(a);
        }
        if ina != inb {
            let t = da / (da - db);
            out.push(a + (b - a) * t);
        }
    }
    out
}

pub fn area(poly: &[V3]) -> f64 {
    let mut s = v3(0.0, 0.0, 0.0);
    for k in 1..poly.len().saturating_sub(1) {
        s = s + (poly[k] - poly[0]).cross(poly[k + 1] - poly[0]);
    }
    0.5 * s.len()
}

#[derive(Clone, Debug, Default)]
pub struct BrushGeo {
    pub polys: Vec<Vec<V3>>,
    pub verts: Vec<V3>,
    pub min: V3,
    pub max: V3,
    pub centroid: V3,
    pub volume: f64,
    pub max_face_area: f64,
    pub faces: usize,
}

pub fn build_geo(planes: &[Plane]) -> BrushGeo {
    let mut polys: Vec<Vec<V3>> = Vec::with_capacity(planes.len());
    for (i, pi) in planes.iter().enumerate() {
        let mut poly = base_polygon(pi);
        for (j, pj) in planes.iter().enumerate() {
            if i == j {
                continue;
            }
            // skip later duplicates of an identical plane so faces aren't counted twice
            if j < i && pi.n.dot(pj.n) > 0.9999 && (pi.d - pj.d).abs() < 1e-6 {
                poly.clear();
                break;
            }
            poly = clip(&poly, pj);
            if poly.len() < 3 {
                poly.clear();
                break;
            }
        }
        if !poly.is_empty() && area(&poly) < 1e-3 {
            poly.clear();
        }
        polys.push(poly);
    }

    let verts: Vec<V3> = polys.iter().flatten().copied().collect();
    if verts.is_empty() {
        return BrushGeo { polys, ..Default::default() };
    }
    let mut mn = verts[0];
    let mut mx = verts[0];
    let mut sum = v3(0.0, 0.0, 0.0);
    for v in &verts {
        mn = mn.min(*v);
        mx = mx.max(*v);
        sum = sum + *v;
    }
    let c = sum / verts.len() as f64;
    let mut vol = 0.0;
    let mut max_a: f64 = 0.0;
    let mut faces = 0;
    for (pl, poly) in planes.iter().zip(&polys) {
        if poly.is_empty() {
            continue;
        }
        faces += 1;
        let a = area(poly);
        max_a = max_a.max(a);
        let h = pl.d - pl.n.dot(c);
        vol += h * a / 3.0;
    }
    BrushGeo { polys, verts, min: mn, max: mx, centroid: c, volume: vol.abs(), max_face_area: max_a, faces }
}

pub fn contains(planes: &[Plane], p: V3, tol: f64) -> bool {
    planes.iter().all(|pl| pl.dist(p) <= tol)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube_planes(lo: f64, hi: f64) -> Vec<Plane> {
        // same winding Hammer uses; normals must come out outward
        let f = |a: [f64; 3], b: [f64; 3], c: [f64; 3]| {
            Plane::from_points(v3(a[0], a[1], a[2]), v3(b[0], b[1], b[2]), v3(c[0], c[1], c[2])).unwrap()
        };
        vec![
            f([lo, hi, hi], [hi, hi, hi], [hi, lo, hi]),
            f([lo, lo, lo], [hi, lo, lo], [hi, hi, lo]),
            f([lo, hi, hi], [lo, lo, hi], [lo, lo, lo]),
            f([hi, hi, lo], [hi, lo, lo], [hi, lo, hi]),
            f([hi, lo, lo], [lo, lo, lo], [lo, lo, hi]),
            f([hi, hi, hi], [lo, hi, hi], [lo, hi, lo]),
        ]
    }

    #[test]
    fn cube_volume_and_faces() {
        let g = build_geo(&cube_planes(0.0, 64.0));
        assert_eq!(g.faces, 6);
        assert!((g.volume - 64.0f64.powi(3)).abs() < 64.0);
        assert!(contains(&cube_planes(0.0, 64.0), v3(32.0, 32.0, 32.0), 0.0));
        assert!(!contains(&cube_planes(0.0, 64.0), v3(100.0, 32.0, 32.0), 0.0));
    }

    #[test]
    fn duplicate_planes_not_double_counted() {
        let mut p = cube_planes(0.0, 10.0);
        p.push(p[0]);
        let g = build_geo(&p);
        assert!((g.volume - 1000.0).abs() < 5.0);
    }
}
