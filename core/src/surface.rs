//! Superficie "líquida" a partir de partículas.
//!
//! No es un SDF de esferas: cada partícula aporta un núcleo elipsoidal que se aplana
//! según cómo están repartidas sus vecinas (Yu & Turk 2013, "Reconstructing Surfaces of
//! Particle-Based Fluids Using Anisotropic Kernels"). En el interior el núcleo es una
//! esfera; en la superficie y en láminas o chorros finos se vuelve una lenteja alineada
//! con ellos, así que la malla sale lisa en vez de con bultos de partícula y las capas
//! delgadas no engordan. Los centros se suavizan hacia la media de sus vecinas.
//!
//! El campo se evalúa en bloques dispersos de 8³ celdas (solo donde hay partículas), se
//! extrae con surface nets (un vértice por celda, mallas de cuadros limpias) y se pule con
//! suavizado de Taubin, que no encoge la forma. El umbral se calibra solo con una losa de
//! partículas de prueba para que la superficie quede donde termina el volumen real del
//! fluido (media separación por fuera de la última capa), así no engorda ni adelgaza.

use glam::{Mat3, Vec3};
use rayon::prelude::*;
use std::collections::HashMap;

const B: i32 = 8; // celdas por bloque

#[derive(Clone, Copy, Debug)]
pub struct SurfParams {
    /// separación entre partículas (m)
    pub spacing: f32,
    /// radio del núcleo, en separaciones
    pub radius: f32,
    /// tamaño de vóxel, en separaciones
    pub voxel: f32,
    /// 0 = esferas, 1 = anisotropía completa
    pub aniso: f32,
    /// alargamiento máximo de un núcleo (relación entre el eje mayor y el menor)
    pub max_stretch: f32,
    /// 0..1: cuánto se acercan los centros a la media de sus vecinas
    pub smooth_pos: f32,
    /// desplaza la superficie, en separaciones (+ engorda, − adelgaza)
    pub thickness: f32,
    /// iteraciones de Taubin
    pub smooth_iters: u32,
}

impl Default for SurfParams {
    fn default() -> Self {
        SurfParams { spacing: 0.01, radius: 2.5, voxel: 0.5, aniso: 1.0, max_stretch: 4.0,
                     smooth_pos: 0.9, thickness: 0.0, smooth_iters: 8 }
    }
}

#[derive(Default)]
pub struct SurfMesh {
    pub verts: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    pub vel: Vec<Vec3>,
    pub col: Vec<[u8; 3]>,
    /// gotas finas (fuera de la malla): posición, radio, velocidad, color
    pub drops: Vec<Drop>,
}

#[derive(Clone, Copy, Debug)]
pub struct Drop {
    pub x: Vec3,
    pub r: f32,
    pub v: Vec3,
    pub c: [u8; 3],
}

/// Gotas finas: grupos sueltos de pocas partículas (unidas a menos de 1.6 separaciones)
/// que no se mallan. Devuelve `true` en las partículas de esos grupos. Un chorro delgado
/// pero largo es un grupo grande y se sigue mallando.
pub fn spray_mask(pos: &[Vec3], d: f32, cut: usize) -> Vec<bool> {
    let n = pos.len();
    if cut == 0 || n == 0 {
        return vec![false; n];
    }
    let link = 1.6 * d;
    let hash = Hash::new(pos, link);
    let l2 = link * link;
    let mut parent: Vec<u32> = (0..n as u32).collect();
    fn find(p: &mut [u32], mut x: u32) -> u32 {
        while p[x as usize] != x {
            p[x as usize] = p[p[x as usize] as usize];
            x = p[x as usize];
        }
        x
    }
    for i in 0..n {
        let xi = pos[i];
        let mut nb = Vec::with_capacity(32);
        hash.each(xi, |j| {
            if (j as usize) > i && (pos[j as usize] - xi).length_squared() < l2 {
                nb.push(j);
            }
        });
        for j in nb {
            let (a, b) = (find(&mut parent, i as u32), find(&mut parent, j));
            if a != b {
                parent[a as usize] = b;
            }
        }
    }
    let mut size = vec![0u32; n];
    let roots: Vec<u32> = (0..n as u32).map(|i| find(&mut parent, i)).collect();
    for &r in &roots {
        size[r as usize] += 1;
    }
    roots.iter().map(|&r| (size[r as usize] as usize) <= cut).collect()
}

/// Cada partícula de un grupo suelto se parte en `split` gotitas con el mismo volumen total
/// (radio ∝ 1/∛split), puestas en un patrón fijo alineado con su velocidad: así no
/// tiemblan de un cuadro a otro.
pub fn make_drops(pos: &[Vec3], vel: &[Vec3], col: &[[u8; 3]], mask: &[bool], d: f32, split: u32) -> Vec<Drop> {
    let k = split.clamp(1, 16) as usize;
    let r = 0.62 * d / (k as f32).cbrt();
    // patrón: k puntos sobre una espiral dentro de una esfera de 0.45 d
    let pattern: Vec<Vec3> = (0..k)
        .map(|i| {
            if k == 1 {
                return Vec3::ZERO;
            }
            let t = (i as f32 + 0.5) / k as f32;
            let z = 1.0 - 2.0 * t;
            let rr = (1.0 - z * z).max(0.0).sqrt();
            let a = i as f32 * 2.399_963; // ángulo áureo
            Vec3::new(rr * a.cos(), rr * a.sin(), z) * (0.45 * d)
        })
        .collect();
    let mut out = Vec::new();
    for i in 0..pos.len() {
        if !mask[i] {
            continue;
        }
        let v = vel.get(i).copied().unwrap_or(Vec3::ZERO);
        let c = col.get(i).copied().unwrap_or([255, 255, 255]);
        // base alineada con la velocidad (el eje z del patrón va a lo largo del movimiento)
        let w = if v.length_squared() > 1e-8 { v.normalize() } else { Vec3::Z };
        let u = if w.x.abs() < 0.9 { Vec3::X.cross(w).normalize() } else { Vec3::Y.cross(w).normalize() };
        let vv = w.cross(u);
        for q in &pattern {
            out.push(Drop { x: pos[i] + u * q.x + vv * q.y + w * q.z, r, v, c });
        }
    }
    out
}

#[inline]
fn w_poly(q2: f32) -> f32 {
    if q2 >= 1.0 { 0.0 } else { let t = 1.0 - q2; t * t * t }
}

// ------------------------------------------------------------------ rejilla de vecinas

struct Hash {
    inv: f32,
    map: HashMap<(i32, i32, i32), Vec<u32>>,
}

impl Hash {
    fn new(pts: &[Vec3], cell: f32) -> Hash {
        let inv = 1.0 / cell;
        let mut map: HashMap<(i32, i32, i32), Vec<u32>> = HashMap::with_capacity(pts.len() / 4 + 1);
        for (i, p) in pts.iter().enumerate() {
            map.entry(Self::key_of(*p, inv)).or_default().push(i as u32);
        }
        Hash { inv, map }
    }
    #[inline]
    fn key_of(p: Vec3, inv: f32) -> (i32, i32, i32) {
        ((p.x * inv).floor() as i32, (p.y * inv).floor() as i32, (p.z * inv).floor() as i32)
    }
    fn each(&self, p: Vec3, mut f: impl FnMut(u32)) {
        let (x, y, z) = Self::key_of(p, self.inv);
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if let Some(v) = self.map.get(&(x + dx, y + dy, z + dz)) {
                        for &i in v {
                            f(i);
                        }
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------------ eigen 3×3 (Jacobi)

fn eig_sym(m: [[f64; 3]; 3]) -> ([f64; 3], [[f64; 3]; 3]) {
    let mut a = m;
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..12 {
        let off = a[0][1].abs() + a[0][2].abs() + a[1][2].abs();
        if off < 1e-18 {
            break;
        }
        for &(p, q) in &[(0usize, 1usize), (0, 2), (1, 2)] {
            if a[p][q].abs() < 1e-22 {
                continue;
            }
            let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
            let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
            let t = if theta == 0.0 { 1.0 } else { t };
            let c = 1.0 / (t * t + 1.0).sqrt();
            let s = t * c;
            for k in 0..3 {
                let akp = a[k][p];
                let akq = a[k][q];
                a[k][p] = c * akp - s * akq;
                a[k][q] = s * akp + c * akq;
            }
            for k in 0..3 {
                let apk = a[p][k];
                let aqk = a[q][k];
                a[p][k] = c * apk - s * aqk;
                a[q][k] = s * apk + c * aqk;
            }
            for k in 0..3 {
                let vkp = v[k][p];
                let vkq = v[k][q];
                v[k][p] = c * vkp - s * vkq;
                v[k][q] = s * vkp + c * vkq;
            }
        }
    }
    ([a[0][0], a[1][1], a[2][2]], v)
}

// ------------------------------------------------------------------ núcleos por partícula

struct Kern {
    c: Vec3,  // centro suavizado
    g: Mat3,  // lleva el elipsoide a la esfera unidad
    e: Vec3,  // media caja del elipsoide
    /// > 0 en partículas casi solas: factor que lleva su núcleo al umbral justo en el radio
    /// de una gotita con su volumen (asegura gotas del tamaño correcto)
    solo: f32,
}

/// Calcula centro, forma y caja del núcleo de cada partícula. Todo en metros.
fn kernels(pos: &[Vec3], p: &SurfParams) -> Vec<Kern> {
    let d = p.spacing;
    let h = p.radius * d;
    let rn = (3.5 * d).max(h); // radio para medir el reparto de vecinas
    let rm = 3.5 * d; // radio de la media (suavizado de centros)
    let rn = rn.max(rm);
    let sparse_min = 0.35; // lo más que se encoge el núcleo de una partícula suelta
    let hash = Hash::new(pos, rn);
    let kr = p.max_stretch.max(1.0);
    pos.par_iter()
        .map(|&xi| {
            let mut sw = 0.0f64;
            let mut swm = 0.0f64;
            let mut cm = Vec3::ZERO;
            let mut mean = [0.0f64; 3];
            let mut n = 0usize;
            let mut nb: Vec<(Vec3, f64)> = Vec::with_capacity(64);
            hash.each(xi, |j| {
                let xj = pos[j as usize];
                let dist = (xj - xi).length();
                let r = dist / rn;
                if r < 1.0 {
                    let w = (1.0 - r * r * r) as f64;
                    let rr = dist / rm;
                    if rr < 1.0 {
                        let wm = (1.0 - rr * rr * rr) as f64;
                        swm += wm;
                        mean[0] += wm * xj.x as f64;
                        mean[1] += wm * xj.y as f64;
                        mean[2] += wm * xj.z as f64;
                    }
                    sw += w;
                    cm += xj * w as f32;
                    n += 1;
                    nb.push((xj, w));
                }
            });
            let ms = Vec3::new((mean[0] / swm) as f32, (mean[1] / swm) as f32, (mean[2] / swm) as f32);
            let c = xi.lerp(ms, p.smooth_pos.clamp(0.0, 1.0));
            let m = cm / sw as f32; // centro para la covarianza
            let mut stretch = [1.0f32; 3];
            let mut axes = Mat3::IDENTITY;
            if n >= 12 && p.aniso > 0.0 {
                let mut cov = [[0.0f64; 3]; 3];
                for (xj, w) in &nb {
                    let dv = *xj - m;
                    let a = [dv.x as f64, dv.y as f64, dv.z as f64];
                    for r in 0..3 {
                        for s in 0..3 {
                            cov[r][s] += w * a[r] * a[s];
                        }
                    }
                }
                for r in cov.iter_mut() {
                    for x in r.iter_mut() {
                        *x /= sw;
                    }
                }
                let (val, vec) = eig_sym(cov);
                let vmax = val.iter().cloned().fold(0.0f64, f64::max).max(1e-30);
                // varianzas -> semiejes (desviaciones), con el menor limitado
                let mut s = [0.0f64; 3];
                for k in 0..3 {
                    s[k] = val[k].max(vmax / (kr * kr) as f64).sqrt();
                }
                let gm = (s[0] * s[1] * s[2]).cbrt(); // el producto se queda en 1: mismo volumen
                for k in 0..3 {
                    stretch[k] = ((s[k] / gm) as f32).powf(p.aniso.clamp(0.0, 1.0));
                }
                axes = Mat3::from_cols(
                    Vec3::new(vec[0][0] as f32, vec[1][0] as f32, vec[2][0] as f32),
                    Vec3::new(vec[0][1] as f32, vec[1][1] as f32, vec[2][1] as f32),
                    Vec3::new(vec[0][2] as f32, vec[1][2] as f32, vec[2][2] as f32),
                );
            }
            // gotas y grupitos sueltos: núcleo más chico para que no engorden
            // (en el interior hay n0 vecinas; en la superficie, la mitad)
            let n0 = 4.18879 * (rn / d).powi(3);
            let shrink = ((n as f32) / (0.25 * n0)).cbrt().clamp(sparse_min, 1.0);
            let h = h * shrink;
            let inv = Mat3::from_diagonal(Vec3::new(1.0 / (h * stretch[0]), 1.0 / (h * stretch[1]), 1.0 / (h * stretch[2])));
            let g = axes * inv * axes.transpose();
            // media caja del elipsoide: |columnas de axes·diag(r)| por fila
            let r = Vec3::new(h * stretch[0], h * stretch[1], h * stretch[2]);
            let mut e = Vec3::ZERO;
            for j in 0..3 {
                let row = axes.row(j);
                e[j] = ((row.x * r.x).powi(2) + (row.y * r.y).powi(2) + (row.z * r.z).powi(2)).sqrt();
            }
            // en las casi solas se guarda cuánto se encogió su núcleo (ver `surface`)
            let solo = if n <= 5 { shrink } else { 0.0 };
            Kern { c, g, e, solo }
        })
        .collect()
}

/// Densidad de reposo: lo que suma el núcleo esférico dentro de una red de separación 1.
fn rest_density(hd: f32) -> f32 {
    let r = hd.ceil() as i32 + 1;
    let mut tot = 0.0f64;
    let offs = [0.0f32, 0.25, 0.5, 0.75];
    let mut cnt = 0;
    for &ox in &offs {
        for &oy in &offs {
            for &oz in &offs {
                let x = Vec3::new(ox, oy, oz);
                let mut s = 0.0f32;
                for k in -r..=r {
                    for j in -r..=r {
                        for i in -r..=r {
                            let q = (Vec3::new(i as f32, j as f32, k as f32) - x) / hd;
                            s += w_poly(q.length_squared());
                        }
                    }
                }
                tot += s as f64;
                cnt += 1;
            }
        }
    }
    (tot / cnt as f64) as f32
}

fn eval_point(x: Vec3, ks: &[Kern], idx: &Hash, rho0: f32, ksolo: f32) -> f32 {
    let mut s = 0.0f32;
    let mut m = 0.0f32;
    idx.each(x, |i| {
        let k = &ks[i as usize];
        let w = w_poly((k.g * (x - k.c)).length_squared());
        s += w;
        if k.solo > 0.0 {
            m = m.max(w * k.solo * ksolo);
        }
    });
    (s / rho0).max(m)
}

/// Pseudoaleatorio determinista para la losa de calibración.
fn lcg(s: &mut u32) -> f32 {
    *s = s.wrapping_mul(1664525).wrapping_add(1013904223);
    (*s >> 8) as f32 / 16777216.0
}

/// Umbral tal que, sobre una losa plana de partículas, la superficie queda media
/// separación por fuera de la última capa (+ el grosor pedido).
pub fn calibrate(p: &SurfParams) -> f32 {
    let mut q = *p;
    q.spacing = 1.0;
    let (nx, nz) = (18, 9);
    let mut seed = 12345u32;
    let mut pts = Vec::with_capacity(nx * nx * nz);
    for k in 0..nz {
        for j in 0..nx {
            for i in 0..nx {
                let jit = Vec3::new(lcg(&mut seed) - 0.5, lcg(&mut seed) - 0.5, lcg(&mut seed) - 0.5) * 0.5;
                pts.push(Vec3::new(i as f32, j as f32, k as f32) + jit);
            }
        }
    }
    let ks = kernels(&pts, &q);
    let rho0 = rest_density(q.radius);
    let maxe = ks.iter().fold(0.0f32, |a, k| a.max(k.e.max_element()));
    let centres: Vec<Vec3> = ks.iter().map(|k| k.c).collect();
    let idx = Hash::new(&centres, maxe.max(0.5));
    let z = (nz as f32 - 1.0) + 0.5 + q.thickness;
    let mut tot = 0.0;
    let mut n = 0;
    let c = nx as f32 * 0.5;
    for a in 0..8 {
        for b in 0..8 {
            let x = Vec3::new(c - 2.0 + a as f32 * 0.5, c - 2.0 + b as f32 * 0.5, z);
            tot += eval_point(x, &ks, &idx, rho0, 0.0);
            n += 1;
        }
    }
    (tot / n as f32).clamp(0.02, 0.98)
}

// ------------------------------------------------------------------ campo y surface nets

#[inline]
fn pack(x: i32, y: i32, z: i32) -> u64 {
    const O: i64 = 1 << 20;
    (((x as i64 + O) as u64) << 42) | (((y as i64 + O) as u64) << 21) | ((z as i64 + O) as u64)
}

struct BlockOut {
    verts: Vec<(u64, Vec3)>,
    quads: Vec<[u64; 4]>,
}

const CORNERS: [(i32, i32, i32); 8] = [(0, 0, 0), (1, 0, 0), (0, 1, 0), (1, 1, 0), (0, 0, 1), (1, 0, 1), (0, 1, 1), (1, 1, 1)];
const EDGES: [(usize, usize); 12] = [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];

/// Malla la nube de puntos. `vel` y `col` pueden venir vacíos.
pub fn surface(pos: &[Vec3], vel: &[Vec3], col: &[[u8; 3]], p: &SurfParams) -> SurfMesh {
    surface_with_drops(pos, vel, col, p, 0, 1)
}

/// Como `surface`, pero los grupos de hasta `cut` partículas salen como gotas finas.
pub fn surface_with_drops(pos: &[Vec3], vel: &[Vec3], col: &[[u8; 3]], p: &SurfParams, cut: usize, split: u32) -> SurfMesh {
    if pos.is_empty() || p.spacing <= 0.0 {
        return SurfMesh::default();
    }
    if cut > 0 {
        let mask = spray_mask(pos, p.spacing, cut);
        if mask.iter().any(|&m| m) {
            let keep = |a: &[Vec3]| -> Vec<Vec3> { if a.is_empty() { Vec::new() } else { a.iter().zip(&mask).filter(|(_, &m)| !m).map(|(x, _)| *x).collect() } };
            let kp = keep(pos);
            let kv = keep(vel);
            let kc: Vec<[u8; 3]> = if col.is_empty() { Vec::new() } else { col.iter().zip(&mask).filter(|(_, &m)| !m).map(|(c, _)| *c).collect() };
            let mut m = if kp.is_empty() { SurfMesh::default() } else { surface_with_drops(&kp, &kv, &kc, p, 0, 1) };
            m.drops = make_drops(pos, vel, col, &mask, p.spacing, split);
            return m;
        }
    }
    let iso = calibrate(p);
    let mut ks = kernels(pos, p);
    let d = p.spacing;
    let hd = p.radius;
    let rho0 = rest_density(hd);
    // gotita suelta: radio de la esfera con el volumen de una partícula, medido con el
    // núcleo (ya encogido) de cada una
    // (+16 %: surface nets y el pulido achican una esfera tan chica; medido con gotas de prueba)
    let rs = 0.62 * 1.16 / hd;
    for k in ks.iter_mut() {
        if k.solo > 0.0 {
            let q = rs / k.solo;
            k.solo = if q < 0.999 { iso / w_poly(q * q).max(1e-6) } else { 0.0 };
        }
    }
    let v = (p.voxel * d).max(1e-6);

    // origen de la rejilla
    let mut lo = Vec3::splat(f32::MAX);
    for k in &ks {
        lo = lo.min(k.c - k.e);
    }
    let origin = lo - Vec3::splat(2.0 * v);
    let to_g = |x: Vec3| (x - origin) / v;

    // qué bloques toca cada núcleo (rangos de muestras inclusivos: las caras se comparten)
    let mut pairs: Vec<(u64, u32)> = ks
        .par_iter()
        .enumerate()
        .flat_map_iter(|(i, k)| {
            let a = to_g(k.c - k.e);
            let b = to_g(k.c + k.e);
            let slo = [a.x.ceil() as i32, a.y.ceil() as i32, a.z.ceil() as i32];
            let shi = [b.x.floor() as i32, b.y.floor() as i32, b.z.floor() as i32];
            let mut out = Vec::new();
            if slo[0] > shi[0] || slo[1] > shi[1] || slo[2] > shi[2] {
                return out.into_iter();
            }
            let bl = |s: i32| (s - B).div_euclid(B) + if (s - B).rem_euclid(B) == 0 { 0 } else { 1 };
            let bh = |s: i32| s.div_euclid(B);
            for bz in bl(slo[2])..=bh(shi[2]) {
                for by in bl(slo[1])..=bh(shi[1]) {
                    for bx in bl(slo[0])..=bh(shi[0]) {
                        out.push((pack(bx, by, bz), i as u32));
                    }
                }
            }
            out.into_iter()
        })
        .collect();
    pairs.par_sort_unstable();
    let mut blocks: Vec<(u64, usize, usize)> = Vec::new();
    let mut s = 0;
    while s < pairs.len() {
        let key = pairs[s].0;
        let mut e = s;
        while e < pairs.len() && pairs[e].0 == key {
            e += 1;
        }
        blocks.push((key, s, e));
        s = e;
    }
    let unpack = |k: u64| -> (i32, i32, i32) {
        const O: i64 = 1 << 20;
        let m = (1u64 << 21) - 1;
        ((((k >> 42) & m) as i64 - O) as i32, (((k >> 21) & m) as i64 - O) as i32, ((k & m) as i64 - O) as i32)
    };

    let outs: Vec<BlockOut> = blocks
        .par_iter()
        .map(|&(key, a, b)| {
            let (bx, by, bz) = unpack(key);
            let g0 = (bx * B, by * B, bz * B);
            const S: usize = (B + 1) as usize;
            let mut sum = vec![0.0f32; S * S * S];
            let mut mx = vec![0.0f32; S * S * S];
            for &(_, pi) in &pairs[a..b] {
                let k = &ks[pi as usize];
                let ga = to_g(k.c - k.e);
                let gb = to_g(k.c + k.e);
                let r0 = [
                    (ga.x.ceil() as i32 - g0.0).max(0), (ga.y.ceil() as i32 - g0.1).max(0), (ga.z.ceil() as i32 - g0.2).max(0)];
                let r1 = [
                    (gb.x.floor() as i32 - g0.0).min(B), (gb.y.floor() as i32 - g0.1).min(B), (gb.z.floor() as i32 - g0.2).min(B)];
                for z in r0[2]..=r1[2] {
                    for y in r0[1]..=r1[1] {
                        let base = origin + Vec3::new(0.0, (g0.1 + y) as f32 * v, (g0.2 + z) as f32 * v);
                        for x in r0[0]..=r1[0] {
                            let px = base + Vec3::new((g0.0 + x) as f32 * v, 0.0, 0.0);
                            let w = w_poly((k.g * (px - k.c)).length_squared());
                            if w > 0.0 {
                                let id = (z as usize * S + y as usize) * S + x as usize;
                                sum[id] += w;
                                if k.solo > 0.0 {
                                    let m = w * k.solo;
                                    if m > mx[id] {
                                        mx[id] = m;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let inv = 1.0 / rho0;
            let val: Vec<f32> = sum.iter().zip(mx.iter()).map(|(s, m)| (s * inv).max(*m) - iso).collect();
            let at = |x: i32, y: i32, z: i32| val[(z as usize * S + y as usize) * S + x as usize];

            let mut verts = Vec::new();
            for z in 0..B {
                for y in 0..B {
                    for x in 0..B {
                        let mut c = [0.0f32; 8];
                        let mut inside = 0u8;
                        for (i, o) in CORNERS.iter().enumerate() {
                            c[i] = at(x + o.0, y + o.1, z + o.2);
                            if c[i] > 0.0 {
                                inside |= 1 << i;
                            }
                        }
                        if inside == 0 || inside == 255 {
                            continue;
                        }
                        let mut acc = Vec3::ZERO;
                        let mut n = 0.0;
                        for &(i, j) in &EDGES {
                            if (c[i] > 0.0) != (c[j] > 0.0) {
                                let t = c[i] / (c[i] - c[j]);
                                let pi = Vec3::new(CORNERS[i].0 as f32, CORNERS[i].1 as f32, CORNERS[i].2 as f32);
                                let pj = Vec3::new(CORNERS[j].0 as f32, CORNERS[j].1 as f32, CORNERS[j].2 as f32);
                                acc += pi.lerp(pj, t);
                                n += 1.0;
                            }
                        }
                        let local = acc / n;
                        let gx = g0.0 + x;
                        let gy = g0.1 + y;
                        let gz = g0.2 + z;
                        let wp = origin + (Vec3::new(gx as f32, gy as f32, gz as f32) + local) * v;
                        verts.push((pack(gx, gy, gz), wp));
                    }
                }
            }
            // un cuadro por arista con cambio de signo (las aristas que salen de las muestras propias)
            let mut quads = Vec::new();
            for z in 0..B {
                for y in 0..B {
                    for x in 0..B {
                        let v0 = at(x, y, z);
                        for axis in 0..3 {
                            let (nx, ny, nz) = match axis { 0 => (x + 1, y, z), 1 => (x, y + 1, z), _ => (x, y, z + 1) };
                            let v1 = at(nx, ny, nz);
                            let i0 = v0 > 0.0;
                            if i0 == (v1 > 0.0) {
                                continue;
                            }
                            let (gx, gy, gz) = (g0.0 + x, g0.1 + y, g0.2 + z);
                            // ejes u, w que rodean la arista
                            let (du, dw) = match axis {
                                0 => ((0, 1, 0), (0, 0, 1)),
                                1 => ((0, 0, 1), (1, 0, 0)),
                                _ => ((1, 0, 0), (0, 1, 0)),
                            };
                            let c00 = pack(gx - du.0 - dw.0, gy - du.1 - dw.1, gz - du.2 - dw.2);
                            let c10 = pack(gx - dw.0, gy - dw.1, gz - dw.2);
                            let c11 = pack(gx, gy, gz);
                            let c01 = pack(gx - du.0, gy - du.1, gz - du.2);
                            if i0 {
                                quads.push([c00, c10, c11, c01]);
                            } else {
                                quads.push([c00, c01, c11, c10]);
                            }
                        }
                    }
                }
            }
            BlockOut { verts, quads }
        })
        .collect();
    drop(pairs);

    let nv: usize = outs.iter().map(|o| o.verts.len()).sum();
    let mut index: HashMap<u64, u32> = HashMap::with_capacity(nv);
    let mut verts = Vec::with_capacity(nv);
    for o in &outs {
        for &(k, p) in &o.verts {
            index.insert(k, verts.len() as u32);
            verts.push(p);
        }
    }
    let mut tris = Vec::new();
    for o in &outs {
        for q in &o.quads {
            let (Some(&a), Some(&b), Some(&c), Some(&e)) = (index.get(&q[0]), index.get(&q[1]), index.get(&q[2]), index.get(&q[3])) else {
                continue;
            };
            // partir por la diagonal más corta
            if (verts[a as usize] - verts[c as usize]).length_squared() <= (verts[b as usize] - verts[e as usize]).length_squared() {
                tris.push([a, b, c]);
                tris.push([a, c, e]);
            } else {
                tris.push([a, b, e]);
                tris.push([b, c, e]);
            }
        }
    }
    drop(outs);
    drop(index);

    taubin(&mut verts, &tris, p.smooth_iters);

    // velocidad y color: media ponderada de las partículas cercanas
    let mut m = SurfMesh { verts, tris, ..Default::default() };
    if !vel.is_empty() || !col.is_empty() {
        let centres: Vec<Vec3> = ks.iter().map(|k| k.c).collect();
        let rr = 1.5 * hd * d;
        let idx = Hash::new(&centres, rr);
        let res: Vec<(Vec3, [u8; 3])> = m.verts
            .par_iter()
            .map(|&x| {
                let mut sw = 0.0f32;
                let mut sv = Vec3::ZERO;
                let mut sc = Vec3::ZERO;
                let mut best = (f32::MAX, u32::MAX);
                idx.each(x, |i| {
                    let d2 = (centres[i as usize] - x).length_squared();
                    if d2 < best.0 {
                        best = (d2, i);
                    }
                    let w = w_poly(d2 / (rr * rr));
                    if w > 0.0 {
                        sw += w;
                        if !vel.is_empty() {
                            sv += vel[i as usize] * w;
                        }
                        if !col.is_empty() {
                            let c = col[i as usize];
                            sc += Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32) * w;
                        }
                    }
                });
                if sw > 0.0 {
                    sv /= sw;
                    sc /= sw;
                } else if best.1 != u32::MAX {
                    let i = best.1 as usize;
                    if !vel.is_empty() {
                        sv = vel[i];
                    }
                    if !col.is_empty() {
                        let c = col[i];
                        sc = Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32);
                    }
                }
                (sv, [sc.x.round().clamp(0.0, 255.0) as u8, sc.y.round().clamp(0.0, 255.0) as u8, sc.z.round().clamp(0.0, 255.0) as u8])
            })
            .collect();
        if !vel.is_empty() {
            m.vel = res.iter().map(|r| r.0).collect();
        }
        if !col.is_empty() {
            m.col = res.iter().map(|r| r.1).collect();
        }
    }
    m
}

/// Suavizado de Taubin (λ|μ): alisa sin encoger.
fn taubin(verts: &mut [Vec3], tris: &[[u32; 3]], iters: u32) {
    if iters == 0 || verts.is_empty() {
        return;
    }
    let n = verts.len();
    let mut deg = vec![0u32; n + 1];
    for t in tris {
        for k in 0..3 {
            deg[t[k] as usize] += 2;
        }
    }
    let mut start = vec![0usize; n + 1];
    for i in 0..n {
        start[i + 1] = start[i] + deg[i] as usize;
    }
    let mut fill = start.clone();
    let mut adj = vec![0u32; start[n]];
    for t in tris {
        for k in 0..3 {
            let a = t[k] as usize;
            adj[fill[a]] = t[(k + 1) % 3];
            adj[fill[a] + 1] = t[(k + 2) % 3];
            fill[a] += 2;
        }
    }
    // cada vecina aparece dos veces (una por triángulo a cada lado): da igual para la media
    let mut tmp = verts.to_vec();
    for it in 0..iters * 2 {
        let f = if it % 2 == 0 { 0.5f32 } else { -0.53 };
        tmp.par_iter_mut().enumerate().for_each(|(i, out)| {
            let (a, b) = (start[i], start[i + 1]);
            if a == b {
                *out = verts[i];
                return;
            }
            let mut s = Vec3::ZERO;
            for &j in &adj[a..b] {
                s += verts[j as usize];
            }
            let m = s / (b - a) as f32;
            *out = verts[i] + (m - verts[i]) * f;
        });
        verts.copy_from_slice(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ball(r: f32, d: f32) -> Vec<Vec3> {
        let mut v = Vec::new();
        let n = (r / d).ceil() as i32 + 1;
        let mut s = 7u32;
        for k in -n..=n {
            for j in -n..=n {
                for i in -n..=n {
                    let p = Vec3::new(i as f32, j as f32, k as f32) * d
                        + Vec3::new(lcg(&mut s) - 0.5, lcg(&mut s) - 0.5, lcg(&mut s) - 0.5) * 0.4 * d;
                    if p.length() < r {
                        v.push(p);
                    }
                }
            }
        }
        v
    }

    fn volume(m: &SurfMesh) -> f32 {
        m.tris.iter().map(|t| {
            let (a, b, c) = (m.verts[t[0] as usize], m.verts[t[1] as usize], m.verts[t[2] as usize]);
            a.dot(b.cross(c)) / 6.0
        }).sum()
    }

    #[test]
    fn sphere_volume_and_orientation() {
        let d = 0.01;
        let pts = ball(0.15, d);
        let p = SurfParams { spacing: d, ..Default::default() };
        let m = surface(&pts, &[], &[], &p);
        let vol = volume(&m);
        let want = pts.len() as f32 * d * d * d;
        println!("verts {} tris {} vol {} want {} ratio {}", m.verts.len(), m.tris.len(), vol, want, vol / want);
        assert!(vol > 0.0, "orientación al revés");
        assert!((vol / want - 1.0).abs() < 0.12);
        // radio medio y rugosidad
        let rs: Vec<f32> = m.verts.iter().map(|v| v.length()).collect();
        let mean = rs.iter().sum::<f32>() / rs.len() as f32;
        let sd = (rs.iter().map(|r| (r - mean).powi(2)).sum::<f32>() / rs.len() as f32).sqrt();
        println!("radio medio {mean} desv {sd} (= {} separaciones)", sd / d);
        assert!(sd < 0.15 * d);
    }

    #[test]
    fn droplet_survives() {
        let d = 0.01;
        let pts = vec![Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0)];
        let m = surface(&pts, &[], &[], &SurfParams { spacing: d, ..Default::default() });
        assert!(m.tris.len() > 20);
        assert!(volume(&m) > 0.0);
        // una gota de una partícula: el volumen de esa partícula (separación³)
        let one = surface(&[Vec3::ZERO], &[], &[], &SurfParams { spacing: d, ..Default::default() });
        let r = volume(&one) / (d * d * d);
        println!("gota de una partícula: {r:.2} del volumen esperado");
        assert!(r > 0.6 && r < 1.4, "gota de {r}");
        // dos partículas juntas: el doble
        let two = surface(&[Vec3::ZERO, Vec3::new(d, 0.0, 0.0)], &[], &[], &SurfParams { spacing: d, ..Default::default() });
        let r2 = volume(&two) / (2.0 * d * d * d);
        println!("gota de dos partículas: {r2:.2}");
        assert!(r2 > 0.6 && r2 < 1.6, "gota doble de {r2}");
    }

    #[test]
    fn calibration_sane() {
        for a in [0.0, 1.0] {
            let iso = calibrate(&SurfParams { aniso: a, ..Default::default() });
            println!("aniso {a} iso {iso}");
            assert!(iso > 0.05 && iso < 0.9);
        }
    }
}
