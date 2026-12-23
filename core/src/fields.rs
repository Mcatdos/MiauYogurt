//! Campos de control: puntos con fuerza, velocidad guía y radio que llegan de Blender
//! (normalmente generados con Geometry Nodes) y se aplican sobre la rejilla.
//! Con ellos se hace que el líquido siga un camino, gire, hierva, lo empuje el viento…

use glam::{Vec3, Vec4};
use std::collections::BTreeMap;

/// Un punto de control.
#[derive(Clone, Copy, Debug, Default)]
pub struct FieldPoint {
    pub pos: Vec3,
    /// radio de influencia (m)
    pub radius: f32,
    /// aceleración que aplica (m/s²)
    pub force: Vec3,
    /// velocidad hacia la que lleva al líquido (m/s)
    pub vel: Vec3,
    /// con qué rapidez impone esa velocidad (1/s); 0 = no guía
    pub strength: f32,
    /// burbujas por segundo que nacen aquí (necesita la espuma activada)
    pub bubbles: f32,
}

#[derive(Default)]
pub struct Fields {
    frames: BTreeMap<i32, Vec<FieldPoint>>,
    /// xyz = aceleración, w = peso acumulado
    acc: Vec<Vec4>,
    /// xyz = velocidad guía, w = tasa (1/s)
    guide: Vec<Vec4>,
    touched: Vec<u32>,
    on: bool,
    /// puntos del cuadro en curso
    pub cur: Vec<FieldPoint>,
}

impl Fields {
    /// ¿Se cargó algún campo?
    pub fn any(&self) -> bool {
        !self.frames.is_empty()
    }

    /// ¿Hay algo que aplicar en el cuadro en curso?
    #[inline]
    pub fn active(&self) -> bool {
        self.on
    }

    pub fn ensure(&mut self, n: usize) {
        if self.acc.len() != n {
            self.acc = vec![Vec4::ZERO; n];
            self.guide = vec![Vec4::ZERO; n];
            self.touched.clear();
        }
    }

    /// Añade los puntos de un cuadro (se suman a los que ya tuviera ese cuadro).
    pub fn add_frame(&mut self, frame: i32, pts: Vec<FieldPoint>) {
        self.frames.entry(frame).or_default().extend(pts);
    }

    pub fn memory_bytes(&self) -> usize {
        (self.acc.len() + self.guide.len()) * 16
            + self.frames.values().map(|v| v.len() * std::mem::size_of::<FieldPoint>()).sum::<usize>()
    }

    /// Vuelca en los nodos los puntos del cuadro. Donde se solapan varios puntos se
    /// promedian (no se suman), así la fuerza no depende de cuántos puntos haya.
    pub fn raster(&mut self, frame: i32, origin: Vec3, dx: f32, dims: [usize; 3]) {
        for &i in &self.touched {
            self.acc[i as usize] = Vec4::ZERO;
            self.guide[i as usize] = Vec4::ZERO;
        }
        self.touched.clear();
        self.on = false;
        // el cuadro pedido o el anterior más cercano; los ya pasados se sueltan
        let key = self.frames.range(..=frame).next_back().map(|(k, _)| *k);
        let Some(key) = key else {
            self.cur.clear();
            return;
        };
        self.frames.retain(|k, _| *k >= key);
        self.cur = self.frames.get(&key).cloned().unwrap_or_default();
        if self.cur.is_empty() || self.acc.is_empty() {
            return;
        }
        let inv = 1.0 / dx;
        let [nx, ny, nz] = dims;
        for p in &self.cur {
            if !(p.pos.is_finite() && p.radius.is_finite()) {
                continue;
            }
            let r = p.radius.max(1.01 * dx);
            let g = (p.pos - origin) * inv;
            let rc = r * inv;
            let lo = (g - Vec3::splat(rc)).floor();
            let hi = (g + Vec3::splat(rc)).ceil();
            if hi.x < 0.0 || hi.y < 0.0 || hi.z < 0.0 || lo.x >= nx as f32 || lo.y >= ny as f32 || lo.z >= nz as f32 {
                continue;
            }
            let (i0, j0, k0) = (lo.x.max(0.0) as usize, lo.y.max(0.0) as usize, lo.z.max(0.0) as usize);
            let (i1, j1, k1) = ((hi.x as usize).min(nx - 1), (hi.y as usize).min(ny - 1), (hi.z as usize).min(nz - 1));
            let s = p.strength.max(0.0);
            for i in i0..=i1 {
                for j in j0..=j1 {
                    for k in k0..=k1 {
                        let d2 = (Vec3::new(i as f32, j as f32, k as f32) - g).length_squared() / (rc * rc);
                        if d2 >= 1.0 {
                            continue;
                        }
                        let w = (1.0 - d2) * (1.0 - d2);
                        let id = (i * ny + j) * nz + k;
                        if self.acc[id].w == 0.0 {
                            self.touched.push(id as u32);
                        }
                        self.acc[id] += (p.force * w).extend(w);
                        self.guide[id] += (p.vel * (w * s)).extend(w * s);
                    }
                }
            }
        }
        for &i in &self.touched {
            let i = i as usize;
            let wsum = self.acc[i].w.max(1.0);
            let a = self.acc[i].truncate() / wsum;
            let gq = self.guide[i];
            self.guide[i] = if gq.w > 1e-9 { (gq.truncate() / gq.w).extend(gq.w / wsum) } else { Vec4::ZERO };
            // el peso se queda > 0 como marca de "tocado"
            self.acc[i] = a.extend(wsum);
        }
        self.on = !self.touched.is_empty();
    }

    /// Velocidad de un nodo después de aplicarle el campo durante `dt`.
    #[inline]
    pub fn apply(&self, id: usize, mut v: Vec3, dt: f32) -> Vec3 {
        let a = self.acc[id];
        if a.w == 0.0 {
            return v;
        }
        v += a.truncate() * dt;
        let g = self.guide[id];
        if g.w > 0.0 {
            v += (g.truncate() - v) * (1.0 - (-g.w * dt).exp());
        }
        v
    }
}
