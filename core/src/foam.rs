//! Espuma, rocío y burbujas (partículas secundarias), al estilo de Ihmsen et al. 2012
//! "Unified spray, foam and bubbles for particle-based fluids".
//!
//! Nacen donde el agua atrapa aire (choca consigo misma, se revuelve) y en las crestas
//! que avanzan; solo si el agua va rápido. Después, según cuánta agua tienen alrededor:
//! - rocío (casi sin agua): vuela libre con la gravedad
//! - espuma (en la superficie): la arrastra el agua y se va deshaciendo
//! - burbujas (dentro del agua): suben y el agua las arrastra

use crate::fields::Fields;
use crate::mesh::{Rng, Sdf, Surface};
use crate::sim::{weights, Particle};
use glam::{Vec3, Vec4};
use rayon::prelude::*;

#[derive(Clone, Copy, Debug)]
pub struct FoamParams {
    pub enabled: bool,
    /// partículas por segundo que suelta cada partícula de agua a potencial máximo
    pub rate: f32,
    /// por debajo de esta velocidad (m/s) el agua no hace espuma; a `max_speed`, toda
    pub min_speed: f32,
    pub max_speed: f32,
    /// peso del aire atrapado (agua que choca y se revuelve)
    pub trapped: f32,
    /// peso de las crestas de las olas
    pub crest: f32,
    /// vida media de la espuma en la superficie (s)
    pub lifetime: f32,
    /// empuje hacia arriba de las burbujas (veces la gravedad)
    pub buoyancy: f32,
    /// qué tanto arrastra el agua a las burbujas (0..1 por paso)
    pub drag: f32,
    /// tope de partículas vivas
    pub max_particles: usize,
}

impl Default for FoamParams {
    fn default() -> Self {
        FoamParams { enabled: false, rate: 30.0, min_speed: 0.6, max_speed: 2.5, trapped: 1.0, crest: 1.0,
                     lifetime: 2.5, buoyancy: 2.0, drag: 0.7, max_particles: 2_000_000 }
    }
}

pub const SPRAY: u8 = 0;
pub const FOAM: u8 = 1;
pub const BUBBLE: u8 = 2;

#[derive(Clone, Copy)]
pub struct FoamParticle {
    pub x: Vec3,
    pub v: Vec3,
    /// vida que le queda (s) y la que tenía al nacer
    pub life: f32,
    pub life0: f32,
    pub kind: u8,
}

/// Lo que la espuma necesita ver de la simulación.
pub struct Env<'a> {
    pub grid: &'a [Vec4],
    pub aux: &'a [Vec4],
    pub sdf: &'a Sdf,
    pub dyn_sdf: Option<&'a Sdf>,
    pub origin: Vec3,
    pub dx: f32,
    pub dims: [usize; 3],
    pub lim: [usize; 3],
    pub margin: usize,
    pub gravity: Vec3,
    pub stat: &'a Surface,
    pub dynsurf: &'a Surface,
}

impl Env<'_> {
    /// Velocidad del agua y cuánta hay (1 = llena) en un punto. None fuera de la rejilla.
    #[inline]
    fn sample(&self, x: Vec3) -> Option<(Vec3, f32)> {
        let inv = 1.0 / self.dx;
        let gx = (x - self.origin) * inv;
        let base = (gx - Vec3::splat(0.5)).floor();
        if base.x < 0.0 || base.y < 0.0 || base.z < 0.0 {
            return None;
        }
        let (bi, bj, bk) = (base.x as usize, base.y as usize, base.z as usize);
        if bi + 2 >= self.dims[0] || bj + 2 >= self.dims[1] || bk + 2 >= self.dims[2] {
            return None;
        }
        let w = weights(gx - base);
        let (mut v, mut wm, mut occ) = (Vec3::ZERO, 0.0f32, 0.0f32);
        for a in 0..3 {
            for b in 0..3 {
                let row = ((bi + a) * self.dims[1] + (bj + b)) * self.dims[2] + bk;
                for c in 0..3 {
                    let wt = w[a].x * w[b].y * w[c].z;
                    let g = self.grid[row + c];
                    if g.w > 0.0 {
                        v += g.truncate() * wt;
                        wm += wt;
                    }
                    occ += self.aux[row + c].w * wt;
                }
            }
        }
        Some((if wm > 1e-6 { v / wm } else { Vec3::ZERO }, occ * 0.125))
    }

    #[inline]
    fn inside(&self, x: Vec3) -> bool {
        let g = (x - self.origin) / self.dx;
        let m = self.margin as f32;
        g.x >= m && g.y >= m && g.z >= m
            && g.x <= (self.lim[0] - 1 - self.margin) as f32
            && g.y <= (self.lim[1] - 1 - self.margin) as f32
            && g.z <= (self.lim[2] - 1 - self.margin) as f32
    }

    /// Distancia (con signo) y normal del colisionador más cercano, por nodos.
    #[inline]
    fn wall(&self, x: Vec3) -> Option<(f32, Vec3, Vec3)> {
        let g = ((x - self.origin) / self.dx).round();
        let i = (g.x.max(0.0) as usize).min(self.dims[0] - 1);
        let j = (g.y.max(0.0) as usize).min(self.dims[1] - 1);
        let k = (g.z.max(0.0) as usize).min(self.dims[2] - 1);
        let id = (i * self.dims[1] + j) * self.dims[2] + k;
        let s = self.sdf.dist[id];
        let d = self.dyn_sdf.map_or(f32::INFINITY, |d| d.dist[id]);
        if !s.min(d).is_finite() {
            return None;
        }
        // cerca de algo: consulta exacta a la malla
        let r = 2.0 * self.dx;
        let hs = if s.is_finite() { self.stat.closest(x, r).map(|h| (h, self.stat, false)) } else { None };
        let hd = if d.is_finite() { self.dynsurf.closest(x, r).map(|h| (h, self.dynsurf, true)) } else { None };
        let (h, surf, _) = match (hs, hd) {
            (Some(a), Some(b)) => if b.0.d2 < a.0.d2 { b } else { a },
            (a, b) => a.or(b)?,
        };
        let dv = x - h.q;
        let dist = h.d2.sqrt();
        let n = if dist > 1e-6 * self.dx { dv / dist } else { surf.face_normal(h.tri) };
        Some((dist, n, surf.velocity_at(h.tri, h.q)))
    }
}

#[derive(Default)]
pub struct Foam {
    pub p: FoamParams,
    pub parts: Vec<FoamParticle>,
    seed: u64,
}

impl Default for FoamParticle {
    fn default() -> Self {
        FoamParticle { x: Vec3::ZERO, v: Vec3::ZERO, life: 0.0, life0: 1.0, kind: SPRAY }
    }
}

#[inline]
fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// Tipo según cuánta agua hay alrededor (1 = llena).
#[inline]
fn classify(occ: f32) -> u8 {
    if occ < 0.12 { SPRAY } else if occ < 0.8 { FOAM } else { BUBBLE }
}

impl Foam {
    pub fn memory_bytes(&self) -> usize {
        self.parts.capacity() * std::mem::size_of::<FoamParticle>()
    }

    pub fn step(&mut self, env: &Env, fluid: &[Particle], fields: &Fields, frame: i32, dt: f32) {
        if env.aux.is_empty() {
            return;
        }
        let p = self.p;
        let dx = env.dx;
        // 1) mover las que existen, en pasos que no salten más de media celda
        let vmax = self.parts.par_iter().map(|q| q.v.length_squared()).reduce(|| 0.0, f32::max).sqrt()
            .max(fluid.par_iter().map(|q| q.v.length_squared()).reduce(|| 0.0, f32::max).sqrt());
        let nsub = ((vmax * dt / (0.5 * dx)).ceil() as usize).clamp(1, 12);
        let h = dt / nsub as f32;
        let g = env.gravity;
        let skin = 0.2 * dx;
        self.parts.par_iter_mut().with_min_len(2048).for_each(|q| {
            for _ in 0..nsub {
                if q.life <= 0.0 {
                    break;
                }
                let Some((vf, occ)) = env.sample(q.x) else {
                    q.life = 0.0;
                    break;
                };
                q.kind = classify(occ);
                match q.kind {
                    SPRAY => {
                        // vuelo libre, con un poco de freno del aire
                        q.v += g * h;
                        q.v *= 1.0 - (0.4 * h).min(0.5);
                        q.life -= 0.25 * h;
                    }
                    FOAM => {
                        // la lleva el agua; es la única que se deshace con el tiempo
                        q.v = vf;
                        q.life -= h;
                    }
                    _ => {
                        // burbuja: flota y el agua la arrastra
                        q.v += -g * (p.buoyancy * h) + (vf - q.v) * p.drag;
                        q.life -= 0.1 * h;
                    }
                }
                q.x += q.v * h;
                if !env.inside(q.x) {
                    q.life = 0.0;
                    break;
                }
                if let Some((d, n, vc)) = env.wall(q.x) {
                    if d < skin {
                        // toca un objeto: se queda sobre él; el rocío que cae en seco desaparece pronto
                        q.x += n * (skin - d);
                        let vn = (q.v - vc).dot(n);
                        if vn < 0.0 {
                            q.v -= n * vn;
                        }
                        if q.kind == SPRAY {
                            q.life -= 4.0 * h;
                            q.v = vc + (q.v - vc) * 0.5;
                        }
                    }
                }
            }
        });
        self.parts.retain(|q| q.life > 0.0);

        // 2) nacen nuevas donde el agua rompe
        let room = p.max_particles.saturating_sub(self.parts.len());
        self.seed = self.seed.wrapping_add(0x9E3779B97F4A7C15);
        let seed = self.seed ^ (frame as u64).wrapping_mul(0xD1B54A32D192ED03);
        if room > 0 && p.rate > 0.0 {
            let inv = 1.0 / dx;
            let (v0, v1) = (p.min_speed * p.min_speed, (p.max_speed * p.max_speed).max(p.min_speed * p.min_speed + 1e-6));
            let born: Vec<FoamParticle> = fluid.par_iter().with_min_len(2048).flat_map_iter(|pt| {
                let mut out: [FoamParticle; 6] = [FoamParticle::default(); 6];
                let mut n_out = 0usize;
                let sp2 = pt.v.length_squared();
                let ke = clamp01((sp2 - v0) / (v1 - v0));
                if ke > 0.0 {
                    // cuánta agua hay aquí y hacia dónde está el aire
                    let gx = (pt.x - env.origin) * inv;
                    let base = (gx - Vec3::splat(0.5)).floor();
                    let fx = gx - base;
                    let w = weights(fx);
                    let (bi, bj, bk) = (base.x as usize, base.y as usize, base.z as usize);
                    let (mut occ, mut grad) = (0.0f32, Vec3::ZERO);
                    for a in 0..3 {
                        for b in 0..3 {
                            let row = ((bi + a) * env.dims[1] + (bj + b)) * env.dims[2] + bk;
                            for c in 0..3 {
                                let o = env.aux[row + c].w * (w[a].x * w[b].y * w[c].z);
                                occ += o;
                                grad += Vec3::new(a as f32 - fx.x, b as f32 - fx.y, c as f32 - fx.z) * o;
                            }
                        }
                    }
                    let occ = occ * 0.125;
                    let nrm = (-grad).normalize_or_zero();
                    // aire atrapado: diferencia de velocidad a lo largo de una celda (m/s)
                    let cc = pt.c;
                    let shear = (cc.x_axis.length_squared() + cc.y_axis.length_squared() + cc.z_axis.length_squared()).sqrt() * dx;
                    let ta = clamp01((shear - 0.15 * p.min_speed) / (0.6 * p.max_speed));
                    // cresta: poca agua alrededor (convexo) y avanzando hacia el aire
                    let vdir = pt.v / sp2.sqrt().max(1e-6);
                    let wc = if occ < 0.8 && vdir.dot(nrm) > 0.6 { clamp01((0.8 - occ) / 0.45) } else { 0.0 };
                    let want = p.rate * ke * (p.trapped * ta + p.crest * wc) * dt;
                    if want > 0.0 {
                        let mut rng = Rng(seed ^ (pt.id as u64 + 1).wrapping_mul(0x2545F4914F6CDD1D) | 1);
                        rng.f();
                        let mut n = want.floor() as usize;
                        if rng.f() < want - n as f32 {
                            n += 1;
                        }
                        let (e1, e2) = vdir.any_orthonormal_pair();
                        for _ in 0..n.min(6) {
                            // dentro de un cilindro alrededor de la partícula, a lo largo de su avance
                            let r = 0.5 * dx * rng.f().sqrt();
                            let th = std::f32::consts::TAU * rng.f();
                            let off = (e1 * th.cos() + e2 * th.sin()) * r;
                            let x = pt.x + off + pt.v * (rng.f() * dt * 0.5);
                            let v = pt.v + off * (inv * 0.25 * sp2.sqrt());
                            let life = p.lifetime * (0.4 + 1.2 * rng.f());
                            out[n_out] = FoamParticle { x, v, life, life0: life, kind: classify(occ) };
                            n_out += 1;
                        }
                    }
                }
                out.into_iter().take(n_out)
            }).collect();
            let take = born.len().min(room);
            if take < born.len() {
                // sobre el tope: quedarse con una muestra pareja
                let step = born.len() as f32 / take.max(1) as f32;
                self.parts.extend((0..take).map(|i| born[(i as f32 * step) as usize]));
            } else {
                self.parts.extend(born);
            }
        }

        // 3) burbujas que nacen en puntos de control (hervir)
        let mut rng = Rng(seed | 1);
        for fp in &fields.cur {
            if fp.bubbles <= 0.0 || self.parts.len() >= p.max_particles {
                continue;
            }
            let room = p.max_particles - self.parts.len();
            let want = (fp.bubbles * dt).min(room as f32);
            let mut n = want.floor() as usize;
            if rng.f() < want - n as f32 {
                n += 1;
            }
            let r = fp.radius.max(dx);
            for _ in 0..n {
                // punto al azar dentro de la esfera del control; solo donde hay agua
                let d = Vec3::new(rng.f() - 0.5, rng.f() - 0.5, rng.f() - 0.5) * 2.0;
                if d.length_squared() > 1.0 {
                    continue;
                }
                let x = fp.pos + d * r;
                if let Some((vf, occ)) = env.sample(x) {
                    if occ > 0.5 && env.inside(x) {
                        let life = p.lifetime * (0.4 + 1.2 * rng.f());
                        self.parts.push(FoamParticle { x, v: vf, life, life0: life, kind: BUBBLE });
                    }
                }
            }
        }
    }

    pub fn positions(&self) -> Vec<f32> {
        let mut o = Vec::with_capacity(self.parts.len() * 3);
        for q in &self.parts {
            o.extend_from_slice(&[q.x.x, q.x.y, q.x.z]);
        }
        o
    }

    pub fn velocities(&self) -> Vec<f32> {
        let mut o = Vec::with_capacity(self.parts.len() * 3);
        for q in &self.parts {
            o.extend_from_slice(&[q.v.x, q.v.y, q.v.z]);
        }
        o
    }

    /// Por partícula: tipo (0 rocío, 1 espuma, 2 burbuja) y vida restante (0-255).
    pub fn kinds_lives(&self) -> Vec<u8> {
        let mut o = Vec::with_capacity(self.parts.len() * 2);
        for q in &self.parts {
            o.push(q.kind);
            o.push((clamp01(q.life / q.life0.max(1e-6)) * 255.0 + 0.5) as u8);
        }
        o
    }
}
