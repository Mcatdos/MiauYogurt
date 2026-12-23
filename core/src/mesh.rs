//! Utilidades de malla:
//! - `Surface`: triángulos con topología (aristas y vértices compartidos), normales
//!   por cara / arista / vértice y un BVH para consultas exactas de punto más cercano.
//!   Es lo que usan las partículas para chocar: caras y bordes tal como son, sin
//!   depender del tamaño de la celda.
//! - `Sdf`: campo de distancia en banda estrecha sobre los nodos de la rejilla. Solo
//!   sirve de filtro rápido (¿hay algo cerca?) y de red de seguridad dentro de los sólidos.
//! - muestreo del interior de mallas cerradas (para las fuentes).

use glam::{DVec3, Vec3};
use rayon::prelude::*;
use std::collections::HashMap;

pub type Tri = [Vec3; 3];

pub fn tris_from_f32(data: &[f32]) -> Vec<Tri> {
    data.chunks_exact(9)
        .map(|c| {
            [
                Vec3::new(c[0], c[1], c[2]),
                Vec3::new(c[3], c[4], c[5]),
                Vec3::new(c[6], c[7], c[8]),
            ]
        })
        .collect()
}

/// Parte del triángulo donde cae el punto más cercano:
/// 0 = cara, 1..=3 = vértice a/b/c, 4..=6 = arista ab/bc/ca.
pub const FEAT_FACE: u8 = 0;

/// Punto más cercano de un triángulo y en qué parte cae
/// (Ericson, Real-Time Collision Detection 5.1.5).
#[inline]
pub fn closest_on_tri(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> (Vec3, u8) {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, 1);
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return (b, 2);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return (a + ab * (d1 / (d1 - d3)), 4);
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return (c, 3);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return (a + ac * (d2 / (d2 - d6)), 6);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return (b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6))), 5);
    }
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    (a + ab * v + ac * w, FEAT_FACE)
}

/// Coordenadas baricéntricas de q (que está sobre el triángulo).
fn bary(q: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let v0 = b - a;
    let v1 = c - a;
    let v2 = q - a;
    let d00 = v0.dot(v0);
    let d01 = v0.dot(v1);
    let d11 = v1.dot(v1);
    let d20 = v2.dot(v0);
    let d21 = v2.dot(v1);
    let den = d00 * d11 - d01 * d01;
    if den.abs() < 1e-30 {
        return Vec3::new(1.0, 0.0, 0.0);
    }
    let v = (d11 * d20 - d01 * d21) / den;
    let w = (d00 * d21 - d01 * d20) / den;
    Vec3::new(1.0 - v - w, v, w)
}

// --------------------------------------------------------------------------
// BVH
// --------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct BNode {
    lo: Vec3,
    hi: Vec3,
    /// hoja: primer índice en `order`; interno: índice del hijo izquierdo (el derecho es +1)
    a: u32,
    /// > 0: hoja con ese número de triángulos
    n: u32,
}

#[derive(Default)]
struct Bvh {
    nodes: Vec<BNode>,
    order: Vec<u32>,
}

const LEAF: usize = 4;

impl Bvh {
    fn build(tris: &[Tri], ok: &[bool]) -> Bvh {
        let mut order: Vec<u32> = (0..tris.len() as u32).filter(|&i| ok[i as usize]).collect();
        let cen: Vec<Vec3> = tris.iter().map(|t| (t[0] + t[1] + t[2]) / 3.0).collect();
        let mut nodes: Vec<BNode> = Vec::with_capacity(order.len() / 2 + 2);
        if order.is_empty() {
            return Bvh { nodes, order };
        }
        nodes.push(BNode { lo: Vec3::ZERO, hi: Vec3::ZERO, a: 0, n: order.len() as u32 });
        let mut stack = vec![0usize];
        while let Some(ni) = stack.pop() {
            let (a, n) = (nodes[ni].a as usize, nodes[ni].n as usize);
            let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            let (mut clo, mut chi) = (lo, hi);
            for &t in &order[a..a + n] {
                let tr = &tris[t as usize];
                lo = lo.min(tr[0]).min(tr[1]).min(tr[2]);
                hi = hi.max(tr[0]).max(tr[1]).max(tr[2]);
                clo = clo.min(cen[t as usize]);
                chi = chi.max(cen[t as usize]);
            }
            nodes[ni].lo = lo;
            nodes[ni].hi = hi;
            if n <= LEAF {
                continue;
            }
            let ext = chi - clo;
            let ax = if ext.x >= ext.y && ext.x >= ext.z { 0 } else if ext.y >= ext.z { 1 } else { 2 };
            let mid = n / 2;
            order[a..a + n].select_nth_unstable_by(mid, |&p, &q| {
                cen[p as usize][ax].partial_cmp(&cen[q as usize][ax]).unwrap_or(std::cmp::Ordering::Equal)
            });
            let l = nodes.len();
            nodes.push(BNode { lo, hi, a: a as u32, n: mid as u32 });
            nodes.push(BNode { lo, hi, a: (a + mid) as u32, n: (n - mid) as u32 });
            nodes[ni].a = l as u32;
            nodes[ni].n = 0;
            stack.push(l);
            stack.push(l + 1);
        }
        Bvh { nodes, order }
    }

    /// Recalcula las cajas con los triángulos movidos (misma topología).
    fn refit(&mut self, tris: &[Tri]) {
        for ni in (0..self.nodes.len()).rev() {
            let nd = self.nodes[ni];
            let (lo, hi) = if nd.n > 0 {
                let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
                for &t in &self.order[nd.a as usize..(nd.a + nd.n) as usize] {
                    let tr = &tris[t as usize];
                    lo = lo.min(tr[0]).min(tr[1]).min(tr[2]);
                    hi = hi.max(tr[0]).max(tr[1]).max(tr[2]);
                }
                (lo, hi)
            } else {
                // los hijos tienen índice mayor: ya están al día
                let (l, r) = (self.nodes[nd.a as usize], self.nodes[nd.a as usize + 1]);
                (l.lo.min(r.lo), l.hi.max(r.hi))
            };
            self.nodes[ni].lo = lo;
            self.nodes[ni].hi = hi;
        }
    }
}

#[inline]
fn box_d2(p: Vec3, lo: Vec3, hi: Vec3) -> f32 {
    let d = (lo - p).max(p - hi).max(Vec3::ZERO);
    d.length_squared()
}

/// Resultado de una consulta de punto más cercano.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub tri: u32,
    pub q: Vec3,
    pub feat: u8,
    pub d2: f32,
}

// --------------------------------------------------------------------------
// Superficie de colisión
// --------------------------------------------------------------------------

/// Conjunto de mallas de colisión. Cada malla añadida (`add`) lleva su número de
/// colisionador. La topología (qué triángulos comparten arista o vértice) se saca
/// una vez soldando vértices por posición; las normales se recalculan al mover.
#[derive(Default)]
pub struct Surface {
    pub tris: Vec<Tri>,
    /// velocidad por vértice (vacío si la superficie es fija)
    pub vels: Vec<[Vec3; 3]>,
    pub cid: Vec<u16>,
    vid: Vec<[u32; 3]>,
    eid: Vec<[u32; 3]>,
    fnrm: Vec<Vec3>,
    en: Vec<Vec3>,
    vn: Vec<Vec3>,
    ok: Vec<bool>,
    bvh: Bvh,
}

impl Surface {
    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Surface::default();
    }

    /// Añade una malla. Devuelve el rango de triángulos que ocupa.
    pub fn add(&mut self, tris: &[Tri], cid: u16) -> std::ops::Range<usize> {
        let t0 = self.tris.len();
        let mut vmap: HashMap<[u32; 3], u32> = HashMap::with_capacity(tris.len());
        let mut emap: HashMap<(u32, u32), u32> = HashMap::with_capacity(tris.len() * 2);
        let key = |v: Vec3| [(v.x + 0.0).to_bits(), (v.y + 0.0).to_bits(), (v.z + 0.0).to_bits()];
        let (mut nv, mut ne) = (self.vn.len() as u32, self.en.len() as u32);
        for t in tris {
            let mut v = [0u32; 3];
            for k in 0..3 {
                v[k] = *vmap.entry(key(t[k])).or_insert_with(|| {
                    nv += 1;
                    nv - 1
                });
            }
            let mut e = [0u32; 3];
            for k in 0..3 {
                let (a, b) = (v[k], v[(k + 1) % 3]);
                e[k] = *emap.entry((a.min(b), a.max(b))).or_insert_with(|| {
                    ne += 1;
                    ne - 1
                });
            }
            self.tris.push(*t);
            self.cid.push(cid);
            self.vid.push(v);
            self.eid.push(e);
        }
        self.vn.resize(nv as usize, Vec3::ZERO);
        self.en.resize(ne as usize, Vec3::ZERO);
        self.fnrm.resize(self.tris.len(), Vec3::ZERO);
        self.ok.resize(self.tris.len(), false);
        t0..self.tris.len()
    }

    /// Normales de cara, de arista (suma de las caras vecinas) y de vértice
    /// (ponderadas por ángulo). Con ellas el signo dentro/fuera es correcto también
    /// cuando el punto más cercano cae en una arista o en un vértice.
    pub fn update_normals(&mut self) {
        self.en.iter_mut().for_each(|n| *n = Vec3::ZERO);
        self.vn.iter_mut().for_each(|n| *n = Vec3::ZERO);
        for (ti, t) in self.tris.iter().enumerate() {
            let raw = (t[1] - t[0]).cross(t[2] - t[0]);
            let good = raw.length_squared() >= 1e-24 && t.iter().all(|v| v.is_finite());
            self.ok[ti] = good;
            if !good {
                self.fnrm[ti] = Vec3::ZERO;
                continue;
            }
            let n = raw.normalize();
            self.fnrm[ti] = n;
            for k in 0..3 {
                self.en[self.eid[ti][k] as usize] += n;
                let (e1, e2) = ((t[(k + 1) % 3] - t[k]).normalize_or_zero(), (t[(k + 2) % 3] - t[k]).normalize_or_zero());
                let ang = e1.dot(e2).clamp(-1.0, 1.0).acos();
                self.vn[self.vid[ti][k] as usize] += n * ang;
            }
        }
    }

    pub fn build_bvh(&mut self) {
        self.bvh = Bvh::build(&self.tris, &self.ok);
    }

    pub fn refit_bvh(&mut self) {
        self.bvh.refit(&self.tris);
    }

    #[inline]
    pub fn face_normal(&self, tri: u32) -> Vec3 {
        self.fnrm[tri as usize]
    }

    /// Normal que decide el lado (dentro/fuera) según dónde cayó el punto más cercano.
    #[inline]
    pub fn pseudo_normal(&self, tri: u32, feat: u8) -> Vec3 {
        let t = tri as usize;
        let n = match feat {
            1..=3 => self.vn[self.vid[t][feat as usize - 1] as usize],
            4..=6 => self.en[self.eid[t][feat as usize - 4] as usize],
            _ => self.fnrm[t],
        };
        // aristas dobladas sobre sí mismas (suma nula): la cara
        if n.length_squared() < 1e-12 { self.fnrm[t] } else { n }
    }

    /// Velocidad de la superficie en el punto `q` del triángulo.
    #[inline]
    pub fn velocity_at(&self, tri: u32, q: Vec3) -> Vec3 {
        if self.vels.is_empty() {
            return Vec3::ZERO;
        }
        let t = &self.tris[tri as usize];
        let b = bary(q, t[0], t[1], t[2]);
        let v = &self.vels[tri as usize];
        v[0] * b.x + v[1] * b.y + v[2] * b.z
    }

    /// Punto de la superficie más cercano a `p`, si hay alguno a menos de `max_d`.
    #[inline]
    pub fn closest(&self, p: Vec3, max_d: f32) -> Option<Hit> {
        self.closest_where(p, max_d, u32::MAX, |_| true, |_, _, _| true)
    }

    /// Si el punto más cercano del triángulo `tri` cae en el interior de su cara (no en
    /// un borde) y a menos de `max_d`, lo devuelve sin mirar ningún otro triángulo.
    #[inline]
    pub fn on_face(&self, p: Vec3, max_d: f32, tri: u32) -> Option<Hit> {
        if (tri as usize) >= self.tris.len() || !self.ok[tri as usize] {
            return None;
        }
        let tr = &self.tris[tri as usize];
        let (q, feat) = closest_on_tri(p, tr[0], tr[1], tr[2]);
        let d2 = (p - q).length_squared();
        if feat == FEAT_FACE && d2 < max_d * max_d { Some(Hit { tri, q, feat, d2 }) } else { None }
    }

    /// Como `closest`, empezando por el triángulo `seed` (el de la vez anterior): si
    /// sigue cerca, casi todo el árbol se descarta de entrada.
    #[inline]
    pub fn closest_from(&self, p: Vec3, max_d: f32, seed: u32) -> Option<Hit> {
        self.closest_where(p, max_d, seed, |_| true, |_, _, _| true)
    }

    /// Como `closest`, pero solo cuentan los triángulos que aceptan `pre` (antes de
    /// medir nada) y `keep` (recibe el triángulo, su punto más cercano y en qué parte cae).
    /// `seed`: triángulo por el que empezar (u32::MAX = ninguno).
    pub fn closest_where(&self, p: Vec3, max_d: f32, seed: u32, pre: impl Fn(u32) -> bool, keep: impl Fn(u32, Vec3, u8) -> bool) -> Option<Hit> {
        let nodes = &self.bvh.nodes;
        if nodes.is_empty() {
            return None;
        }
        let mut best = max_d * max_d;
        let mut hit: Option<Hit> = None;
        if (seed as usize) < self.tris.len() && self.ok[seed as usize] && pre(seed) {
            let tr = &self.tris[seed as usize];
            let (q, feat) = closest_on_tri(p, tr[0], tr[1], tr[2]);
            let d2 = (p - q).length_squared();
            if d2 < best && keep(seed, q, feat) {
                // un pelo más, para que el árbol vuelva a encontrar este mismo (o uno igual de cerca)
                best = d2 * 1.0001 + 1e-30;
                hit = Some(Hit { tri: seed, q, feat, d2 });
            }
        }
        let mut stack = [0u32; 64];
        let mut sp = 1;
        while sp > 0 {
            sp -= 1;
            let nd = &nodes[stack[sp] as usize];
            if box_d2(p, nd.lo, nd.hi) >= best {
                continue;
            }
            if nd.n > 0 {
                for &t in &self.bvh.order[nd.a as usize..(nd.a + nd.n) as usize] {
                    if !pre(t) {
                        continue;
                    }
                    let tr = &self.tris[t as usize];
                    let (q, feat) = closest_on_tri(p, tr[0], tr[1], tr[2]);
                    let d2 = (p - q).length_squared();
                    if d2 < best && (hit.is_none_or(|h| h.tri != t)) && keep(t, q, feat) {
                        best = d2;
                        hit = Some(Hit { tri: t, q, feat, d2 });
                    }
                }
            } else {
                let (l, r) = (nd.a, nd.a + 1);
                let dl = box_d2(p, nodes[l as usize].lo, nodes[l as usize].hi);
                let dr = box_d2(p, nodes[r as usize].lo, nodes[r as usize].hi);
                // el más cercano se visita primero (queda arriba en la pila)
                let (first, second, d1, d2) = if dl <= dr { (l, r, dl, dr) } else { (r, l, dr, dl) };
                if d2 < best && sp < 63 {
                    stack[sp] = second;
                    sp += 1;
                }
                if d1 < best && sp < 63 {
                    stack[sp] = first;
                    sp += 1;
                }
            }
        }
        hit
    }
}

// --------------------------------------------------------------------------
// Campo de distancia sobre los nodos
// --------------------------------------------------------------------------

/// Campo de distancia sobre los nodos (banda estrecha). Fuera de la banda vale +INF.
/// `dist` es la distancia sin signo a la superficie más cercana; `phi` lleva signo
/// en los sólidos (negativo dentro) y descuenta el margen del colisionador.
pub struct Sdf {
    pub phi: Vec<f32>,
    pub normal: Vec<Vec3>,
    pub dist: Vec<f32>,
    pub vel: Vec<Vec3>,
    /// nodos cerca de un colisionador marcado como "abertura estrecha"
    pub narrow: Vec<bool>,
    /// distancia a la cara más cercana de *otra* orientación (rincones y aristas);
    /// +INF si no hay ninguna en la banda
    pub dist2: Vec<f32>,
    touched: Vec<u32>,
    mark: Vec<bool>,
    dynamic: bool,
}

/// Cómo se rasteriza un colisionador en los nodos.
#[derive(Clone, Copy)]
pub struct RasterOpts {
    pub origin: Vec3,
    pub dx: f32,
    pub dims: [usize; 3],
    pub band: f32,
    pub margin: f32,
    /// superficie de dos lados (sin interior)
    pub thin: bool,
    pub narrow: bool,
}

impl Sdf {
    pub fn empty(n: usize) -> Self {
        Sdf { phi: vec![f32::INFINITY; n], normal: vec![Vec3::ZERO; n], dist: vec![f32::INFINITY; n],
              vel: Vec::new(), narrow: vec![false; n], dist2: vec![f32::INFINITY; n], touched: Vec::new(), mark: Vec::new(), dynamic: false }
    }

    pub fn empty_dynamic(n: usize) -> Self {
        let mut s = Sdf::empty(n);
        s.vel = vec![Vec3::ZERO; n];
        s.mark = vec![false; n];
        s.dynamic = true;
        s
    }

    /// Borra solo los nodos escritos desde la última vez.
    pub fn clear(&mut self) {
        for &i in &self.touched {
            let i = i as usize;
            self.phi[i] = f32::INFINITY;
            self.dist[i] = f32::INFINITY;
            self.vel[i] = Vec3::ZERO;
            self.narrow[i] = false;
            self.dist2[i] = f32::INFINITY;
            self.mark[i] = false;
        }
        self.touched.clear();
    }

    /// Rasteriza en la banda los triángulos `range` de la superficie.
    /// En paralelo: cada tarea es dueña de una franja de nodos en X.
    pub fn raster(&mut self, surf: &Surface, range: std::ops::Range<usize>, o: RasterOpts) {
        const W: usize = 4;
        let [nx, ny, nz] = o.dims;
        let (origin, dx) = (o.origin, o.dx);
        let inv = 1.0 / dx;
        let reach = o.band + o.margin.max(0.0);
        let nslab = nx.div_ceil(W);
        let tris = &surf.tris[range.clone()];
        // caja de nodos de cada triángulo y reparto por franjas
        let mut boxes: Vec<[usize; 6]> = Vec::with_capacity(tris.len());
        let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); nslab];
        for (ti, t) in tris.iter().enumerate() {
            let mut bx = [1usize, 0, 0, 0, 0, 0]; // vacío
            if surf.ok[range.start + ti] {
                let lo = t[0].min(t[1]).min(t[2]) - Vec3::splat(reach);
                let hi = t[0].max(t[1]).max(t[2]) + Vec3::splat(reach);
                let l = ((lo - origin) * inv).floor();
                let h = ((hi - origin) * inv).ceil();
                if h.x >= 0.0 && h.y >= 0.0 && h.z >= 0.0
                    && l.x < nx as f32 && l.y < ny as f32 && l.z < nz as f32 {
                    let i0 = l.x.max(0.0) as usize;
                    let j0 = l.y.max(0.0) as usize;
                    let k0 = l.z.max(0.0) as usize;
                    let i1 = (h.x as usize).min(nx - 1);
                    let j1 = (h.y as usize).min(ny - 1);
                    let k1 = (h.z as usize).min(nz - 1);
                    if i0 <= i1 && j0 <= j1 && k0 <= k1 {
                        bx = [i0, i1, j0, j1, k0, k1];
                        for s in i0 / W..=i1 / W {
                            buckets[s].push(ti as u32);
                        }
                    }
                }
            }
            boxes.push(bx);
        }
        let dynamic = self.dynamic;
        let ptr = SdfPtr {
            phi: self.phi.as_mut_ptr(), normal: self.normal.as_mut_ptr(), dist: self.dist.as_mut_ptr(),
            vel: self.vel.as_mut_ptr(), narrow: self.narrow.as_mut_ptr(), mark: self.mark.as_mut_ptr(),
            dist2: self.dist2.as_mut_ptr(),
        };
        let t_off = range.start;
        let touched: Vec<Vec<u32>> = buckets.par_iter().enumerate().map(|(s, list)| {
            let ptr = &ptr;
            let mut touched = Vec::new();
            let (s0, s1) = (s * W, (s * W + W - 1).min(nx - 1));
            for &ti in list {
                let t = &tris[ti as usize];
                let gt = (t_off + ti as usize) as u32;
                let [i0, i1, j0, j1, k0, k1] = boxes[ti as usize];
                for i in i0.max(s0)..=i1.min(s1) {
                    for j in j0..=j1 {
                        for k in k0..=k1 {
                            let p = origin + Vec3::new(i as f32, j as f32, k as f32) * dx;
                            let (q, feat) = closest_on_tri(p, t[0], t[1], t[2]);
                            let d = p - q;
                            let dist = d.length();
                            if dist > reach {
                                continue;
                            }
                            let idx = (i * ny + j) * nz + k;
                            // SAFETY: cada tarea solo escribe nodos de su franja en X
                            unsafe {
                                if dynamic && !*ptr.mark.add(idx) {
                                    *ptr.mark.add(idx) = true;
                                    touched.push(idx as u32);
                                }
                                if o.narrow && dist <= 2.0 * dx {
                                    *ptr.narrow.add(idx) = true;
                                }
                                // manda el triángulo más cercano (el signo solo vale para ese)
                                let cur = &mut *ptr.dist.add(idx);
                                // cara de otra orientación que la más cercana: rincón. Se apunta a
                                // qué distancia queda la más lejana de las dos
                                if cur.is_finite() && surf.fnrm[gt as usize].dot(*ptr.normal.add(idx)).abs() < 0.7 {
                                    let far = dist.max(*cur);
                                    let d2 = &mut *ptr.dist2.add(idx);
                                    if far < *d2 {
                                        *d2 = far;
                                    }
                                }
                                if dist < *cur {
                                    *cur = dist;
                                    let (phi, nrm) = if o.thin {
                                        (dist - o.margin, if dist > 1e-4 * dx { d / dist } else { surf.fnrm[gt as usize] })
                                    } else {
                                        let pn = surf.pseudo_normal(gt, feat);
                                        let sg = if d.dot(pn) < 0.0 { -1.0 } else { 1.0 };
                                        (sg * dist - o.margin, if dist > 1e-4 * dx { d / dist * sg } else { pn.normalize_or_zero() })
                                    };
                                    *ptr.phi.add(idx) = phi;
                                    *ptr.normal.add(idx) = nrm;
                                    if dynamic {
                                        *ptr.vel.add(idx) = surf.velocity_at(gt, q);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            touched
        }).collect();
        for t in touched {
            self.touched.extend(t);
        }
    }
}

struct SdfPtr {
    phi: *mut f32,
    normal: *mut Vec3,
    dist: *mut f32,
    vel: *mut Vec3,
    narrow: *mut bool,
    mark: *mut bool,
    dist2: *mut f32,
}
unsafe impl Send for SdfPtr {}
unsafe impl Sync for SdfPtr {}

/// Volumen con signo (positivo si las normales apuntan hacia fuera).
pub fn signed_volume(tris: &[Tri]) -> f32 {
    tris.iter().map(|t| t[0].dot(t[1].cross(t[2]))).sum::<f32>() / 6.0
}

pub fn flip_all(tris: &mut [Tri]) {
    for t in tris.iter_mut() {
        t.swap(1, 2);
    }
}

/// Muestrea puntos dentro de una malla cerrada, en una red de separación `h`
/// con jitter. Prueba de paridad con un rayo en +X (en f64).
pub fn sample_inside(tris: &[Tri], h: f32, seed: u64) -> Vec<Vec3> {
    sample_lattice(tris, h, seed).0
}

/// Red de muestreo de una fuente: origen, paso y celdas por eje.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lattice {
    pub lo: Vec3,
    pub h: f32,
    pub n: [usize; 3],
}

impl Lattice {
    /// Celda de la red que contiene `q` (en el espacio de muestreo).
    #[inline]
    pub fn cell(&self, q: Vec3) -> Option<usize> {
        let g = (q - self.lo) / self.h;
        if g.x < 0.0 || g.y < 0.0 || g.z < 0.0 {
            return None;
        }
        let (i, j, k) = (g.x as usize, g.y as usize, g.z as usize);
        if i >= self.n[0] || j >= self.n[1] || k >= self.n[2] {
            return None;
        }
        Some((i * self.n[1] + j) * self.n[2] + k)
    }
}

/// Como `sample_inside`, pero devuelve además la celda de cada punto y la red.
pub fn sample_lattice(tris: &[Tri], h: f32, seed: u64) -> (Vec<Vec3>, Vec<u32>, Lattice) {
    sample_lattice_j(tris, h, seed, 0.5)
}

/// Igual, con el desorden elegido (fracción de la separación; 0 = red exacta).
pub fn sample_lattice_j(tris: &[Tri], h: f32, seed: u64, jitter: f32) -> (Vec<Vec3>, Vec<u32>, Lattice) {
    if tris.is_empty() {
        return (vec![], vec![], Lattice::default());
    }
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for t in tris {
        for v in t {
            lo = lo.min(*v);
            hi = hi.max(*v);
        }
    }
    let ny = (((hi.y - lo.y) / h).ceil() as usize).max(1);
    let nz = (((hi.z - lo.z) / h).ceil() as usize).max(1);
    let nxp = (((hi.x - lo.x) / h).ceil() as usize).max(1);
    // cubetas YZ con los triángulos que cubren cada celda
    let mut buckets: Vec<Vec<u32>> = vec![vec![]; ny * nz];
    for (ti, t) in tris.iter().enumerate() {
        let tlo = t[0].min(t[1]).min(t[2]);
        let thi = t[0].max(t[1]).max(t[2]);
        let j0 = (((tlo.y - lo.y) / h).floor().max(0.0) as usize).min(ny - 1);
        let j1 = (((thi.y - lo.y) / h).floor().max(0.0) as usize).min(ny - 1);
        let k0 = (((tlo.z - lo.z) / h).floor().max(0.0) as usize).min(nz - 1);
        let k1 = (((thi.z - lo.z) / h).floor().max(0.0) as usize).min(nz - 1);
        for j in j0..=j1 {
            for k in k0..=k1 {
                buckets[j * nz + k].push(ti as u32);
            }
        }
    }
    let mut rng = Rng(seed | 1);
    let mut out = Vec::new();
    let mut cells = Vec::new();
    let lat = Lattice { lo, h, n: [nxp, ny, nz] };
    let mut hits: Vec<f64> = Vec::new();
    for j in 0..ny {
        for k in 0..nz {
            let b = &buckets[j * nz + k];
            if b.is_empty() {
                continue;
            }
            for i in 0..nxp {
                let jit = (Vec3::new(rng.f(), rng.f(), rng.f()) - Vec3::splat(0.5)) * jitter;
                let p = lo + (Vec3::new(i as f32, j as f32, k as f32) + Vec3::splat(0.5) + jit) * h;
                // el rayo va un pelo corrido: en una red exacta pasaría justo por las aristas que
                // comparten dos triángulos y contaría el cruce dos veces
                let pd = p.as_dvec3() + DVec3::new(0.0, 1.37e-4, 2.71e-4) * h as f64;
                hits.clear();
                for &ti in b {
                    let t = &tris[ti as usize];
                    if let Some(x) = ray_x(pd, t[0].as_dvec3(), t[1].as_dvec3(), t[2].as_dvec3()) {
                        if x > pd.x {
                            hits.push(x);
                        }
                    }
                }
                if hits.len() % 2 == 1 {
                    out.push(p);
                    cells.push(((i * ny + j) * nz + k) as u32);
                }
            }
        }
    }
    (out, cells, lat)
}

/// Intersección del rayo paralelo a X que pasa por (p.y, p.z) con el triángulo;
/// devuelve la coordenada X del cruce.
fn ray_x(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> Option<f64> {
    let (py, pz) = (p.y, p.z);
    let d = (b.y - a.y) * (c.z - a.z) - (c.y - a.y) * (b.z - a.z);
    if d.abs() < 1e-18 {
        return None;
    }
    let u = ((py - a.y) * (c.z - a.z) - (c.y - a.y) * (pz - a.z)) / d;
    let v = ((b.y - a.y) * (pz - a.z) - (py - a.y) * (b.z - a.z)) / d;
    if u < 0.0 || v < 0.0 || u + v > 1.0 {
        return None;
    }
    Some(a.x + u * (b.x - a.x) + v * (c.x - a.x))
}

pub struct Rng(pub u64);
impl Rng {
    pub fn f(&mut self) -> f32 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let r = self.0.wrapping_mul(0x2545F4914F6CDD1D);
        (r >> 40) as f32 / (1u64 << 24) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(lo: Vec3, hi: Vec3) -> Vec<Tri> {
        let p = |x: f32, y: f32, z: f32| Vec3::new(if x > 0.5 { hi.x } else { lo.x }, if y > 0.5 { hi.y } else { lo.y }, if z > 0.5 { hi.z } else { lo.z });
        let q = |a: Vec3, b: Vec3, c: Vec3, d: Vec3| vec![[a, b, c], [a, c, d]];
        let mut t = vec![];
        t.extend(q(p(0., 0., 0.), p(0., 1., 0.), p(1., 1., 0.), p(1., 0., 0.)));
        t.extend(q(p(0., 0., 1.), p(1., 0., 1.), p(1., 1., 1.), p(0., 1., 1.)));
        t.extend(q(p(0., 0., 0.), p(1., 0., 0.), p(1., 0., 1.), p(0., 0., 1.)));
        t.extend(q(p(0., 1., 0.), p(0., 1., 1.), p(1., 1., 1.), p(1., 1., 0.)));
        t.extend(q(p(0., 0., 0.), p(0., 0., 1.), p(0., 1., 1.), p(0., 1., 0.)));
        t.extend(q(p(1., 0., 0.), p(1., 1., 0.), p(1., 1., 1.), p(1., 0., 1.)));
        t
    }

    /// Distancia con signo exacta a una caja, para comparar.
    fn box_sd(p: Vec3, lo: Vec3, hi: Vec3) -> f32 {
        let c = (lo + hi) * 0.5;
        let h = (hi - lo) * 0.5;
        let q = (p - c).abs() - h;
        q.max(Vec3::ZERO).length() + q.max_element().min(0.0)
    }

    #[test]
    fn signo_y_distancia_en_caras_aristas_y_vertices() {
        // caja muy aplastada (cuña): justo donde el signo por cara falla en los bordes
        let (lo, hi) = (Vec3::new(-0.3, -0.2, -0.01), Vec3::new(0.3, 0.2, 0.01));
        let mut s = Surface::default();
        s.add(&cube(lo, hi), 0);
        s.update_normals();
        s.build_bvh();
        let mut rng = Rng(12345);
        let mut n = 0;
        for _ in 0..20000 {
            let p = Vec3::new(rng.f() - 0.5, rng.f() - 0.5, (rng.f() - 0.5) * 0.2);
            let want = box_sd(p, lo, hi);
            let h = s.closest(p, 10.0).unwrap();
            let d = h.d2.sqrt();
            let sg = if (p - h.q).dot(s.pseudo_normal(h.tri, h.feat)) < 0.0 { -1.0 } else { 1.0 };
            assert!((sg * d - want).abs() < 1e-4, "p={p:?} got {} want {want}", sg * d);
            n += 1;
        }
        assert_eq!(n, 20000);
    }

    #[test]
    fn bvh_igual_que_fuerza_bruta() {
        // esfera fina de muchos triángulos
        let mut tris = vec![];
        let (nu, nv) = (40, 20);
        let pt = |i: usize, j: usize| {
            let th = std::f32::consts::PI * i as f32 / nv as f32;
            let ph = std::f32::consts::TAU * j as f32 / nu as f32;
            Vec3::new(th.sin() * ph.cos(), th.sin() * ph.sin(), th.cos()) * 0.3
        };
        for i in 0..nv {
            for j in 0..nu {
                let (a, b, c, d) = (pt(i, j), pt(i + 1, j), pt(i + 1, j + 1), pt(i, j + 1));
                if i > 0 { tris.push([a, b, d]); }
                if i < nv - 1 { tris.push([b, c, d]); }
            }
        }
        let mut s = Surface::default();
        s.add(&tris, 0);
        s.update_normals();
        s.build_bvh();
        let mut rng = Rng(777);
        for _ in 0..5000 {
            let p = Vec3::new(rng.f() - 0.5, rng.f() - 0.5, rng.f() - 0.5);
            let brute = tris.iter().map(|t| (p - closest_on_tri(p, t[0], t[1], t[2]).0).length_squared()).fold(f32::INFINITY, f32::min);
            let h = s.closest(p, 10.0).unwrap();
            assert!((h.d2 - brute).abs() < 1e-6, "{} vs {brute}", h.d2);
            // con radio corto: o no hay nada, o es el mismo
            match s.closest(p, 0.05) {
                Some(h2) => assert!((h2.d2 - brute).abs() < 1e-6),
                None => assert!(brute >= 0.05 * 0.05 - 1e-6),
            }
            // signo: dentro de la esfera es negativo
            let sg = (p - h.q).dot(s.pseudo_normal(h.tri, h.feat));
            if p.length() < 0.29 { assert!(sg < 0.0) }
            if p.length() > 0.301 { assert!(sg > 0.0) }
        }
        // tras mover todo, el reajuste de cajas sigue dando lo mismo
        for t in s.tris.iter_mut() { for v in t.iter_mut() { *v += Vec3::new(0.1, 0.0, 0.05); } }
        s.update_normals();
        s.refit_bvh();
        let p = Vec3::new(0.4, 0.1, 0.2);
        let brute = s.tris.iter().map(|t| (p - closest_on_tri(p, t[0], t[1], t[2]).0).length_squared()).fold(f32::INFINITY, f32::min);
        assert!((s.closest(p, 10.0).unwrap().d2 - brute).abs() < 1e-6);
    }
}
