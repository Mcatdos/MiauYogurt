//! Solver alterno: SPH con salva3d (Dimforge, Apache-2.0).
//!
//! salva resuelve la presión e incompresibilidad con DFSPH (divergence-free SPH) y la
//! interacción con las paredes con partículas de frontera (Akinci). Este módulo pone lo
//! demás para que funcione como el solver normal en una escena de Blender:
//! - partículas de frontera muestreadas sobre los colisionadores fijos (una vez), los
//!   animados (cada subpaso, con su velocidad) y las caras del dominio cerca del fluido;
//! - viscosidad Herschel-Bulkley por partícula (umbral + ley de potencia), implícita, porque
//!   las viscosidades de salva son newtonianas;
//! - después de cada paso, las colisiones exactas contra las mallas (las del MPM): ninguna
//!   partícula atraviesa una lámina aunque se cuele entre las de frontera;
//! - tensión superficial de Akinci si el material la pide;
//! - fuentes, campos de Geometry Nodes y mezcla de fluidos: los del solver normal;
//! - espuma: al final de cada cuadro las partículas se pasan a la rejilla del MPM (velocidad
//!   y ocupación) y la espuma corre igual que siempre.
//!
//! No hay elasticidad (el slime elástico no rebota) ni conservación de volumen extra (DFSPH
//! ya es incompresible).

use super::*;
use salva3d::math::Vector as SV;
use salva3d::object::{interaction_groups::InteractionGroups, Boundary, BoundaryHandle, Fluid, FluidHandle};
use salva3d::solver::{Akinci2013SurfaceTension, DFSPHSolver, DfsphParameters};
use salva3d::LiquidWorld;

pub(super) struct SalvaState {
    world: LiquidWorld,
    fluids: Vec<FluidHandle>,
    /// frontera de los colisionadores fijos (se queda para todo el horneado)
    _stat_bnd: Option<BoundaryHandle>,
    dyn_bnd: Option<BoundaryHandle>,
    /// partícula de MiauYogurt de cada partícula de salva, por fluido
    members: Vec<Vec<u32>>,
    nb_idx: Vec<u32>,
    nb_off: Vec<u32>,
}

#[inline]
fn sv(v: Vec3) -> SV<f32> {
    SV::new(v.x, v.y, v.z)
}
#[inline]
fn gv(v: &SV<f32>) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

/// Puntos cada `s` sobre un triángulo, solo los que caen dentro de [lo, hi].
fn sample_tri(t: &crate::mesh::Tri, s: f32, lo: Vec3, hi: Vec3, out: &mut Vec<(Vec3, [f32; 3])>) {
    let (a, b, c) = (t[0], t[1], t[2]);
    let tlo = a.min(b).min(c);
    let thi = a.max(b).max(c);
    if tlo.cmpgt(hi).any() || thi.cmplt(lo).any() {
        return;
    }
    let l = (b - a).length().max((c - a).length()).max((c - b).length());
    let n = ((l / s).ceil() as usize).clamp(1, 4000);
    let inv = 1.0 / n as f32;
    for i in 0..=n {
        for j in 0..=(n - i) {
            let u = i as f32 * inv;
            let v = j as f32 * inv;
            let p = a + (b - a) * u + (c - a) * v;
            if p.cmpge(lo).all() && p.cmple(hi).all() {
                out.push((p, [1.0 - u - v, u, v]));
            }
        }
    }
}

/// Vecinas dentro de `h` (incluida la propia), en listas planas.
fn neighbors(x: &[Vec3], h: f32, idx: &mut Vec<u32>, off: &mut Vec<u32>) {
    let inv = 1.0 / h;
    let key = |p: Vec3| ((p.x * inv).floor() as i32, (p.y * inv).floor() as i32, (p.z * inv).floor() as i32);
    let mut map: std::collections::HashMap<(i32, i32, i32), Vec<u32>> = std::collections::HashMap::with_capacity(x.len() / 4 + 1);
    for (i, p) in x.iter().enumerate() {
        map.entry(key(*p)).or_default().push(i as u32);
    }
    let h2 = h * h;
    let lists: Vec<Vec<u32>> = x
        .par_iter()
        .map(|&p| {
            let (cx, cy, cz) = key(p);
            let mut l = Vec::with_capacity(48);
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dxx in -1..=1 {
                        if let Some(v) = map.get(&(cx + dxx, cy + dy, cz + dz)) {
                            for &j in v {
                                if (x[j as usize] - p).length_squared() < h2 {
                                    l.push(j);
                                }
                            }
                        }
                    }
                }
            }
            l
        })
        .collect();
    idx.clear();
    off.clear();
    off.push(0);
    for l in lists {
        idx.extend_from_slice(&l);
        off.push(idx.len() as u32);
    }
}

/// Derivada del núcleo spiky en 3D (soporte h): dW/dr, negativa.
#[inline]
fn spiky_grad(r: f32, h: f32) -> f32 {
    if r >= h || r <= 0.0 {
        return 0.0;
    }
    let t = h - r;
    -45.0 / (std::f32::consts::PI * h.powi(6)) * t * t
}

impl Sim {
    fn domain_box(&self) -> (Vec3, Vec3) {
        let m = MARGIN as f32;
        let lo = self.origin + Vec3::splat(m * self.dx);
        let hi = self.origin + Vec3::new(
            (self.lim[0] - 1 - MARGIN) as f32, (self.lim[1] - 1 - MARGIN) as f32, (self.lim[2] - 1 - MARGIN) as f32) * self.dx;
        (lo, hi)
    }

    fn salva_init(&mut self) {
        let d = 0.5 * self.dx;
        let r = 0.5 * d; // salva: separación = 2 radios, núcleo de 4 radios
        let mut solver: DFSPHSolver = DFSPHSolver::new();
        solver.set_parameters(DfsphParameters {
            max_density_error: 0.01,
            max_pressure_iter: 100,
            max_divergence_error: 0.05,
            max_divergence_iter: 100,
            ..DfsphParameters::default()
        });
        let mut world = LiquidWorld::new(solver, r, 2.0, 1.0);
        let mut fluids = Vec::new();
        for m in &self.mats {
            let mut f = Fluid::new(Vec::new(), r, m.density, InteractionGroups::default());
            if self.p.surface_tension > 0.0 {
                // coeficiente de Akinci relativo al agua (0.0728 N/m ≈ 1)
                let coef = (self.p.surface_tension / 0.0728).min(5.0);
                f.nonpressure_forces.push(Box::new(Akinci2013SurfaceTension::new(coef, coef * m.adhesion.clamp(0.0, 1.0))));
            }
            fluids.push(world.add_fluid(f));
        }
        // frontera fija: los colisionadores fijos dentro del dominio, muestreados una vez
        let (lo, hi) = self.domain_box();
        let pad = Vec3::splat(2.0 * d);
        let mut pts = Vec::new();
        // paredes cada r (más ralas dejan huecos). salva necesita el fluido a una separación d
        // de la capa de frontera: en los sólidos la capa va media separación detrás de la cara,
        // y el fluido sigue tocando la superficie (a d/2, como en el MPM)
        let mut tmp = Vec::new();
        for (ti, t) in self.stat.tris.iter().enumerate() {
            tmp.clear();
            sample_tri(t, r, lo - pad, hi + pad, &mut tmp);
            let thin = self.statics[self.stat.cid[ti] as usize].thin;
            let back = if thin { Vec3::ZERO } else { -self.stat.face_normal(ti as u32) * (0.5 * d) };
            pts.extend(tmp.iter().map(|(p, b)| (*p + back, *b)));
        }
        let stat_bnd = if pts.is_empty() {
            None
        } else {
            Some(world.add_boundary(Boundary::new(pts.iter().map(|p| sv(p.0)).collect(), InteractionGroups::default())))
        };
        self.salva = Some(SalvaState { world, fluids, _stat_bnd: stat_bnd, dyn_bnd: None, members: Vec::new(),
                                       nb_idx: Vec::new(), nb_off: Vec::new() });
    }

    /// Frontera que cambia: colisionadores animados y caras del dominio cerca del fluido.
    fn salva_dynamic_boundary(&mut self, st: &mut SalvaState) {
        let d = 0.5 * self.dx;
        let h = 2.0 * d;
        if let Some(hd) = st.dyn_bnd.take() {
            st.world.remove_boundary(hd);
        }
        if self.parts.is_empty() {
            return;
        }
        let (mut flo, mut fhi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        for p in &self.parts {
            flo = flo.min(p.x);
            fhi = fhi.max(p.x);
        }
        let (dlo, dhi) = self.domain_box();
        let pad = Vec3::splat(2.0 * h);
        let (alo, ahi) = (flo - pad, fhi + pad);
        let mut pos: Vec<SV<f32>> = Vec::new();
        let mut vel: Vec<SV<f32>> = Vec::new();
        // colisionadores animados (con la velocidad de su superficie)
        if !self.dynsurf.is_empty() {
            let mut tmp = Vec::new();
            for (ti, t) in self.dynsurf.tris.iter().enumerate() {
                tmp.clear();
                sample_tri(t, 0.5 * d, alo, ahi, &mut tmp);
                let vs = self.dynsurf.vels[ti];
                let thin = self.movers[self.dynsurf.cid[ti] as usize].thin;
                let back = if thin { Vec3::ZERO } else { -self.dynsurf.face_normal(ti as u32) * (0.5 * d) };
                for (p, b) in &tmp {
                    pos.push(sv(*p + back));
                    vel.push(sv(vs[0] * b[0] + vs[1] * b[1] + vs[2] * b[2]));
                }
            }
        }
        // caras del dominio que el fluido tiene cerca (una capa, por fuera del fluido)
        for axis in 0..3 {
            let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
            for (side, plane) in [(false, dlo[axis] - d), (true, dhi[axis] + d)] {
                let near = if side { fhi[axis] > dhi[axis] - 2.0 * h } else { flo[axis] < dlo[axis] + 2.0 * h };
                if !near {
                    continue;
                }
                let (u0, u1) = (alo[u].max(dlo[u] - d), ahi[u].min(dhi[u] + d));
                let (w0, w1) = (alo[w].max(dlo[w] - d), ahi[w].min(dhi[w] + d));
                let s = 0.5 * d;
                let nu = (((u1 - u0) / s).ceil() as i64).clamp(0, 40000);
                let nw = (((w1 - w0) / s).ceil() as i64).clamp(0, 40000);
                for i in 0..=nu {
                    for j in 0..=nw {
                        let mut p = Vec3::ZERO;
                        p[axis] = plane;
                        p[u] = u0 + i as f32 * s;
                        p[w] = w0 + j as f32 * s;
                        pos.push(sv(p));
                        vel.push(SV::zeros());
                    }
                }
            }
        }
        if !pos.is_empty() {
            let mut b = Boundary::new(pos, InteractionGroups::default());
            b.velocities = vel;
            st.dyn_bnd = Some(st.world.add_boundary(b));
        }
    }

    pub(super) fn step_frame_salva(&mut self, frame: i32, frame_dt: f32) -> u32 {
        PROGRESS.store(0, Ordering::Relaxed);
        self.build_colliders();
        self.ensure_buffers();
        let t0 = std::time::Instant::now();
        self.prepare_movers(frame, frame_dt);
        let mut vcol = self.build_dynamic(0.0, frame_dt);
        self.fields.raster(frame, self.origin, self.dx, self.dims);
        self.prof[4] += t0.elapsed().as_secs_f64();
        let t0 = std::time::Instant::now();
        let vsrc = self.source_speed(frame);
        self.emit(frame, 0.0, frame_dt, true);
        self.emit_travel = 0.0;
        self.prof[5] += t0.elapsed().as_secs_f64();
        if self.salva.is_none() {
            self.salva_init();
        }
        let d = 0.5 * self.dx;
        let g = self.p.gravity.length().max(1e-3);
        let mix_every = if self.cgrid.is_empty() { f32::INFINITY } else { 0.02 * self.dx * self.dx / self.p.diffusion.max(1e-12) };
        let mut t = 0.0;
        let mut steps = 0u32;
        let mut vmax = self.parts.par_iter().map(|p| p.v.length()).reduce(|| 0.0, f32::max);
        while t < frame_dt - 1e-7 {
            if CANCEL.load(Ordering::Relaxed) {
                break;
            }
            let vref = vmax.max(vcol).max(vsrc);
            // CFL y un tope de 0.1·√(d/g): con pasos más largos las partículas de las esquinas de
            // salva se disparan (medido: cubeta con d = 4 mm estable con 2 ms, explota con 5 ms)
            let mut dt = (self.p.cfl.clamp(0.1, 0.5) * d / (vref + 1e-3)).min(0.1 * (d / g).sqrt()).min(frame_dt - t);
            let left = frame_dt - t;
            if left > dt && left < 2.0 * dt {
                dt = left * 0.5;
            }
            if steps > 0 {
                let alpha = t / frame_dt;
                let t0 = std::time::Instant::now();
                vcol = self.build_dynamic(alpha, frame_dt);
                self.prof[4] += t0.elapsed().as_secs_f64();
                if self.emit_travel >= 0.25 * d {
                    let t0 = std::time::Instant::now();
                    self.emit(frame, alpha, frame_dt, false);
                    self.emit_travel = 0.0;
                    self.prof[5] += t0.elapsed().as_secs_f64();
                }
            }
            vmax = self.salva_substep(dt);
            self.emit_travel += vmax.max(vsrc).max(0.02) * dt;
            self.mix_dt += dt;
            if self.mix_dt >= mix_every {
                let t0 = std::time::Instant::now();
                self.sort_blocks();
                self.mix_pass(self.mix_dt);
                self.mix_dt = 0.0;
                self.prof[6] += t0.elapsed().as_secs_f64();
            }
            t += dt;
            steps += 1;
            PROGRESS.store((t / frame_dt * 1000.0) as u32, Ordering::Relaxed);
            if steps > 20000 {
                break;
            }
        }
        if self.foam.p.enabled && !CANCEL.load(Ordering::Relaxed) {
            let t0 = std::time::Instant::now();
            self.salva_raster_grid();
            self.step_foam(frame, frame_dt);
            self.prof[7] += t0.elapsed().as_secs_f64();
        }
        self.last_substeps = steps;
        steps
    }

    /// Pasa las partículas a la rejilla del MPM (velocidad y ocupación), para la espuma.
    fn salva_raster_grid(&mut self) {
        if self.aux.is_empty() {
            return;
        }
        self.grid.par_iter_mut().for_each(|g| *g = Vec4::ZERO);
        self.aux.par_iter_mut().for_each(|g| *g = Vec4::ZERO);
        let inv = 1.0 / self.dx;
        let dims = self.dims;
        for pt in &self.parts {
            let gx = (pt.x - self.origin) * inv;
            let base = (gx - Vec3::splat(0.5)).floor();
            if base.x < 0.0 || base.y < 0.0 || base.z < 0.0 {
                continue;
            }
            let (bi, bj, bk) = (base.x as usize, base.y as usize, base.z as usize);
            if bi + 2 >= dims[0] || bj + 2 >= dims[1] || bk + 2 >= dims[2] {
                continue;
            }
            let w = weights(gx - base);
            for a in 0..3 {
                for b in 0..3 {
                    let row = ((bi + a) * dims[1] + (bj + b)) * dims[2] + bk;
                    for c in 0..3 {
                        let wt = w[a].x * w[b].y * w[c].z;
                        self.grid[row + c] += (pt.v * wt).extend(wt);
                        self.aux[row + c].w += wt;
                    }
                }
            }
        }
        self.grid.par_iter_mut().for_each(|g| {
            if g.w > 0.0 {
                let v = g.truncate() / g.w;
                *g = v.extend(g.w);
            }
        });
    }

    fn salva_substep(&mut self, dt: f32) -> f32 {
        let n = self.parts.len();
        if n == 0 {
            return 0.0;
        }
        let d = 0.5 * self.dx;
        let h = 2.0 * d;
        let mut st = self.salva.take().expect("estado de salva");
        let t0 = std::time::Instant::now();

        // 1) campos de Geometry Nodes y viscosidad Herschel-Bulkley (implícita)
        let mut v: Vec<Vec3> = self.parts.iter().map(|p| p.v).collect();
        if self.fields.active() {
            let (origin, inv, dims) = (self.origin, 1.0 / self.dx, self.dims);
            let fields = &self.fields;
            v.par_iter_mut().zip(self.parts.par_iter()).for_each(|(vel, p)| {
                let g = ((p.x - origin) * inv).round();
                if g.cmpge(Vec3::ZERO).all() {
                    let (i, j, k) = (g.x as usize, g.y as usize, g.z as usize);
                    if i < dims[0] && j < dims[1] && k < dims[2] {
                        *vel = fields.apply((i * dims[1] + j) * dims[2] + k, *vel, dt);
                    }
                }
            });
        }
        let viscous = self.mats.iter().any(|m| m.consistency > 0.01 || m.yield_stress > 0.0);
        let has_walls = !self.stat.is_empty() || !self.dynsurf.is_empty();
        if viscous {
            let xs: Vec<Vec3> = self.parts.iter().map(|p| p.x).collect();
            neighbors(&xs, h, &mut st.nb_idx, &mut st.nb_off);
            let (idx, off) = (&st.nb_idx, &st.nb_off);
            let mats = &self.mats;
            let parts = &self.parts;
            let vol = d * d * d;
            let mat_of = |p: &Particle| &mats[(p.mat as usize).min(mats.len() - 1)];
            // viscosidad efectiva: τy/γ̇ + K·γ̇^(n−1), con tope
            let mu: Vec<f32> = (0..n)
                .into_par_iter()
                .map(|i| {
                    let pi = &parts[i];
                    let mut gvm = Mat3::ZERO;
                    for &j in &idx[off[i] as usize..off[i + 1] as usize] {
                        let j = j as usize;
                        if j == i {
                            continue;
                        }
                        let r = pi.x - parts[j].x;
                        let len = r.length();
                        if len < 1e-9 {
                            continue;
                        }
                        let gw = r / len * spiky_grad(len, h);
                        let dv = v[j] - v[i];
                        gvm += Mat3::from_cols(gw * dv.x, gw * dv.y, gw * dv.z).transpose() * vol;
                    }
                    let dm = (gvm + gvm.transpose()) * 0.5;
                    let rate = (2.0 * (dm.x_axis.length_squared() + dm.y_axis.length_squared() + dm.z_axis.length_squared())).sqrt().max(1e-4);
                    let m = mat_of(pi);
                    let eff = m.yield_stress / rate + m.consistency * rate.powf(m.flow_index - 1.0);
                    eff.min(1e4 * m.consistency.max(1e-3) + 1e3)
                })
                .collect();
            let eta2 = 0.01 * h * h;
            let v0 = v.clone();
            let mut vn = vec![Vec3::ZERO; n];
            for _ in 0..25 {
                vn.par_iter_mut().enumerate().for_each(|(i, out)| {
                    let pi = &parts[i];
                    let rho_i = mat_of(pi).density;
                    let mut sf = 0.0f32;
                    let mut sv_ = Vec3::ZERO;
                    for &j in &idx[off[i] as usize..off[i + 1] as usize] {
                        let j = j as usize;
                        if j == i {
                            continue;
                        }
                        let len = (pi.x - parts[j].x).length();
                        let rho_j = mat_of(&parts[j]).density;
                        // Morris: m_j (μ_i + μ_j) / (ρ_i ρ_j) · (−r W') / (r² + η²)
                        let f = vol * rho_j * (mu[i] + mu[j]) / (rho_i * rho_j) * (-len * spiky_grad(len, h)) / (len * len + eta2);
                        sf += f;
                        sv_ += v[j] * f;
                    }
                    // pared cercana (del paso anterior): arrastre viscoso hacia su velocidad, con la
                    // adherencia del material (así un fluido con umbral se queda pegado)
                    if has_walls && pi.cd < h {
                        let m = mat_of(pi);
                        let dist = pi.cd.max(0.5 * d);
                        let fw = m.stickiness.clamp(0.0, 1.0) * 2.0 * mu[i] / (rho_i * dist * dist) * (1.0 - pi.cd.max(0.0) / h);
                        sf += fw;
                        sv_ += pi.cv * fw;
                    }
                    *out = (v0[i] + sv_ * dt) / (1.0 + sf * dt);
                });
                std::mem::swap(&mut v, &mut vn);
            }
        }
        self.prof[1] += t0.elapsed().as_secs_f64();

        // 2) volcar a salva (un fluido por material) y avanzar
        let t0 = std::time::Instant::now();
        self.salva_dynamic_boundary(&mut st);
        let nf = st.fluids.len();
        st.members.resize(nf, Vec::new());
        for m in st.members.iter_mut() {
            m.clear();
        }
        for (i, p) in self.parts.iter().enumerate() {
            st.members[(p.mat as usize).min(nf - 1)].push(i as u32);
        }
        for (k, hf) in st.fluids.iter().enumerate() {
            let f = st.world.fluids_mut().get_mut(*hf).expect("fluido");
            // salva da 0.8·(2r)³ por partícula (para que una red de separación 2r no tenga
            // presión) y entonces el fluido se comprime 20 %: aquí cada partícula ocupa d³,
            // igual que en el MPM, y una red de separación d queda justo en reposo
            let vol0 = d * d * d;
            let mem = &st.members[k];
            f.positions.clear();
            f.positions.extend(mem.iter().map(|&i| sv(self.parts[i as usize].x)));
            f.velocities.clear();
            f.velocities.extend(mem.iter().map(|&i| sv(v[i as usize])));
            f.accelerations.clear();
            f.accelerations.resize(mem.len(), SV::zeros());
            f.volumes.clear();
            f.volumes.resize(mem.len(), vol0);
            f.deleted_particles.clear();
            f.deleted_particles.resize(mem.len(), false);
        }
        st.world.step(dt, &sv(self.p.gravity));
        self.prof[2] += t0.elapsed().as_secs_f64();

        // 3) de vuelta, con las colisiones exactas y el dominio
        let t0 = std::time::Instant::now();
        let mut newx = vec![Vec3::ZERO; n];
        let mut newv = vec![Vec3::ZERO; n];
        for (k, hf) in st.fluids.iter().enumerate() {
            let f = st.world.fluids().get(*hf).expect("fluido");
            for (j, &i) in st.members[k].iter().enumerate() {
                newx[i as usize] = gv(&f.positions[j]);
                newv[i as usize] = gv(&f.velocities[j]);
            }
        }
        let (stat, statics, dynsurf, movers, dx) = (&self.stat, &self.statics, &self.dynsurf, &self.movers, self.dx);
        let rc = 0.5 * d;
        let (use_stat, use_dyn) = (!stat.is_empty(), !dynsurf.is_empty());
        let mats = &self.mats;
        let (lo, hi) = self.domain_box();
        let vmax = self
            .parts
            .par_iter_mut()
            .zip(newx.par_iter().zip(newv.par_iter()))
            .map(|(pt, (&x0, &v0))| {
                let (mut x, mut vel) = (x0, v0);
                if !x.is_finite() || !vel.is_finite() {
                    x = pt.x;
                    vel = Vec3::ZERO;
                }
                if use_stat || use_dyn {
                    let (cs, nc) = contacts_at(x, 2.0 * dx, 0.0, pt.ctri, use_stat, use_dyn, false,
                                               stat, statics, dynsurf, movers, dx);
                    let m = &mats[(pt.mat as usize).min(mats.len() - 1)];
                    let (prev_d, prev_n) = (pt.cd, pt.cn);
                    pt.cd = f32::INFINITY;
                    for (ci, c) in cs.iter().take(nc).enumerate() {
                        let mut c = *c;
                        // cruzó una lámina en este paso: de vuelta a su lado
                        if ci == 0 && c.thin && prev_d < 2.0 * dx && c.n.dot(prev_n) < -0.2 && c.d < 2.0 * dx {
                            x = x - c.n * c.d + prev_n * rc;
                            c.d = rc;
                            c.n = prev_n;
                            let vn_ = vel.dot(prev_n);
                            if vn_ < 0.0 {
                                vel -= prev_n * vn_;
                            }
                        }
                        pt.ctri[ci] = c.tri;
                        if ci == 0 {
                            pt.cd = c.d;
                            pt.cn = c.n;
                            pt.cv = c.vc;
                        }
                        // láminas: sin "detrás" para la frontera, el fluido se queda a d de la cara
                        let rc = if c.thin { 2.0 * rc } else { rc };
                        if c.d < rc {
                            x += c.n * (rc - c.d);
                            let mut vr = vel - c.vc;
                            let vn_ = vr.dot(c.n);
                            if vn_ < 0.0 {
                                vr -= c.n * vn_;
                                let vt = vr.length();
                                if vt > 1e-9 {
                                    // Coulomb y arrastre del material
                                    let keep = (1.0 - m.friction * (-vn_) / vt).max(0.0)
                                        * (1.0 - 0.5 * m.stickiness.clamp(0.0, 1.0));
                                    vr *= keep;
                                }
                            }
                            vel = c.vc + vr;
                        }
                    }
                }
                // paredes del dominio
                for a in 0..3 {
                    if x[a] < lo[a] {
                        x[a] = lo[a];
                        vel[a] = vel[a].max(0.0);
                    } else if x[a] > hi[a] {
                        x[a] = hi[a];
                        vel[a] = vel[a].min(0.0);
                    }
                }
                pt.x = x;
                pt.v = vel;
                vel.length()
            })
            .reduce(|| 0.0, f32::max);
        self.prof[3] += t0.elapsed().as_secs_f64();
        self.salva = Some(st);
        vmax
    }
}
