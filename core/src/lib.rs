pub mod fields;
pub mod foam;
pub mod mesh;
pub mod sim;
pub mod surface;
#[cfg(feature = "splashsurf")]
pub mod splash;

#[cfg(feature = "python")]
mod py {
    use crate::fields::FieldPoint;
    use crate::foam::FoamParams;
    use crate::mesh::tris_from_f32;
    use crate::sim::{ColProps, Material, Params, Sim, CANCEL, PROGRESS};
    use std::sync::atomic::Ordering;
    use glam::{Mat4, Vec3};
    use pyo3::exceptions::PyValueError;
    use pyo3::prelude::*;
    use pyo3::types::PyBytes;

    fn f32s(b: &[u8]) -> Vec<f32> {
        b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
    }

    fn to_bytes(v: &[f32]) -> Vec<u8> {
        let mut o = Vec::with_capacity(v.len() * 4);
        for x in v {
            o.extend_from_slice(&x.to_le_bytes());
        }
        o
    }

    fn mat(m: &[f32]) -> PyResult<Mat4> {
        if m.len() != 16 {
            return Err(PyValueError::new_err("la matriz debe tener 16 valores"));
        }
        let mut a = [0f32; 16];
        a.copy_from_slice(m);
        Ok(Mat4::from_cols_array(&a))
    }

    #[pyclass]
    struct Solver {
        sim: Sim,
        /// hilos propios si se pidió un número (el grupo global de rayon solo se puede fijar una vez)
        pool: Option<rayon::ThreadPool>,
    }

    #[pymethods]
    impl Solver {
        #[new]
        #[pyo3(signature = (origin, size, res, density=1050.0, shear_modulus=1000.0, sound_speed=6.0,
            yield_stress=35.0, consistency=12.0, flow_index=0.45, friction=0.6, stickiness=0.85,
            adhesion=0.5, cohesion=0.5, gravity=(0.0,0.0,-9.81), cfl=0.4, threads=0, impact_damping=0.8,
            surface_tension=0.0, relax_time=0.3, ref_cell=0.0, adaptive_sound=true,
            flip=0.0, color=(0.86,0.84,0.79), volume_time=0.0, diffusion=0.0, skin=0.5, backend="MPM", noise=0.0, vorticity=0.0))]
        #[allow(clippy::too_many_arguments)]
        fn new(
            origin: (f32, f32, f32), size: (f32, f32, f32), res: usize,
            density: f32, shear_modulus: f32, sound_speed: f32, yield_stress: f32,
            consistency: f32, flow_index: f32, friction: f32, stickiness: f32,
            adhesion: f32, cohesion: f32, gravity: (f32, f32, f32), cfl: f32, threads: usize, impact_damping: f32,
            surface_tension: f32, relax_time: f32, ref_cell: f32, adaptive_sound: bool,
            flip: f32, color: (f32, f32, f32), volume_time: f32, diffusion: f32, skin: f32, backend: &str,
            noise: f32, vorticity: f32,
        ) -> PyResult<Self> {
            let backend = match backend {
                "MPM" => 0u8,
                "SALVA" if cfg!(feature = "salva") => 1,
                "SALVA" => return Err(PyValueError::new_err("este módulo se compiló sin salva (solver SPH)")),
                _ => return Err(PyValueError::new_err("solver desconocido (MPM o SALVA)")),
            };
            let pool = if threads > 0 {
                Some(rayon::ThreadPoolBuilder::new().num_threads(threads.min(256)).build()
                    .map_err(|e| PyValueError::new_err(format!("no se pudieron crear los hilos: {e}")))?)
            } else {
                None
            };
            if ![origin.0, origin.1, origin.2, size.0, size.1, size.2].iter().all(|v| v.is_finite()) {
                return Err(PyValueError::new_err("el dominio tiene medidas que no son números"));
            }
            let p = Params {
                density: density.max(1.0), shear_modulus: shear_modulus.max(1.0), sound_speed, yield_stress: yield_stress.max(0.0),
                consistency: consistency.max(1e-6), flow_index: flow_index.clamp(0.1, 2.0),
                friction, stickiness, adhesion, cohesion,
                gravity: Vec3::new(gravity.0, gravity.1, gravity.2), cfl: cfl.clamp(0.05, 1.0),
                bulk_damping: impact_damping.clamp(0.0, 2.0), surface_tension: surface_tension.max(0.0),
                relax_time: relax_time.max(0.0), ref_dx: ref_cell.max(0.0), adaptive_sound,
                flip: flip.clamp(0.0, 0.95), color: [color.0, color.1, color.2],
                volume_time: volume_time.max(0.0), diffusion: diffusion.max(0.0), skin: skin.clamp(0.1, 2.0),
                noise: noise.clamp(0.0, 2.0), vorticity: vorticity.clamp(0.0, 5.0),
            };
            let o = Vec3::new(origin.0, origin.1, origin.2);
            let s = Vec3::new(size.0, size.1, size.2).max(Vec3::splat(1e-4));
            let res = res.clamp(8, 1024);
            CANCEL.store(false, Ordering::Relaxed);
            let mut sim = Sim::new(o, s, res, p);
            sim.backend = backend;
            Ok(Solver { sim, pool })
        }

        /// Registra otro fluido y devuelve su número (el principal es el 0). Caben 4.
        #[pyo3(signature = (density=1050.0, shear_modulus=1000.0, yield_stress=35.0, consistency=12.0, flow_index=0.45,
            relax_time=0.3, cohesion=0.5, friction=0.6, stickiness=0.85, adhesion=0.5, flip=0.0, color=(0.86,0.84,0.79)))]
        #[allow(clippy::too_many_arguments)]
        fn add_material(&mut self, density: f32, shear_modulus: f32, yield_stress: f32, consistency: f32, flow_index: f32,
                        relax_time: f32, cohesion: f32, friction: f32, stickiness: f32, adhesion: f32, flip: f32,
                        color: (f32, f32, f32)) -> PyResult<usize> {
            let m = Material {
                density: density.max(1.0), shear_modulus: shear_modulus.max(1.0), yield_stress: yield_stress.max(0.0),
                consistency: consistency.max(1e-6), flow_index: flow_index.clamp(0.1, 2.0), relax_time: relax_time.max(0.0),
                cohesion, friction, stickiness, adhesion, flip: flip.clamp(0.0, 0.95), color: [color.0, color.1, color.2],
            };
            self.sim.add_material(m).map_err(PyValueError::new_err)
        }

        /// Colisionador fijo. Triángulos en espacio mundo, float32, 9 por triángulo.
        /// `closed`: malla con volumen (tiene dentro); si no, lámina de dos lados.
        /// friction/stickiness/adhesion < 0 = usar los del fluido.
        #[pyo3(signature = (tris, closed=false, margin=0.0, friction=-1.0, stickiness=-1.0, adhesion=-1.0, narrow=false))]
        #[allow(clippy::too_many_arguments)]
        fn add_collider(&mut self, tris: &Bound<'_, PyBytes>, closed: bool, margin: f32, friction: f32,
                        stickiness: f32, adhesion: f32, narrow: bool) -> usize {
            let t = tris_from_f32(&f32s(tris.as_bytes()));
            self.sim.add_collider(&t, closed, ColProps { margin, friction, stickiness, adhesion, narrow })
        }

        /// Fuente. Con `matrix` (16 floats, columnas) sigue al objeto y `direction` es local.
        /// Devuelve (id, puntos).
        /// `fluid`: número de fluido (de `add_material`); -1 = el principal, con
        /// `viscosity` y `yield_scale` multiplicando su consistencia y su umbral.
        #[pyo3(signature = (tris, velocity=(0.0,0.0,0.0), start=1, end=1, inflow=false, matrix=None,
            direction=(0.0,0.0,0.0), speed=0.0, spread=0.0, inherit=0.0, viscosity=1.0, yield_scale=1.0, fluid=-1))]
        #[allow(clippy::too_many_arguments)]
        fn add_source(&mut self, tris: &Bound<'_, PyBytes>, velocity: (f32, f32, f32), start: i32, end: i32,
                      inflow: bool, matrix: Option<Vec<f32>>, direction: (f32, f32, f32), speed: f32,
                      spread: f32, inherit: f32, viscosity: f32, yield_scale: f32, fluid: i32) -> PyResult<(usize, usize)> {
            let t = tris_from_f32(&f32s(tris.as_bytes()));
            let pose = match matrix {
                Some(m) => Some(mat(&m)?),
                None => None,
            };
            let id = self.sim.add_source(&t, Vec3::new(velocity.0, velocity.1, velocity.2), start, end, inflow,
                pose, Vec3::new(direction.0, direction.1, direction.2), speed, spread.to_radians(), inherit);
            if fluid >= 0 {
                if fluid as usize >= self.sim.mats.len() {
                    return Err(PyValueError::new_err("ese fluido no existe"));
                }
                self.sim.set_source_fluid(id, fluid as usize);
            } else {
                self.sim.set_source_material(id, viscosity, yield_scale);
            }
            Ok((id, self.sim.sources[id].points.len()))
        }

        fn set_source_pose(&mut self, id: usize, frame: i32, matrix: Vec<f32>) -> PyResult<()> {
            self.sim.set_source_pose(id, frame, mat(&matrix)?);
            Ok(())
        }

        /// Colisionador animado; `thin` = lámina de dos lados (malla abierta).
        /// Con `local_tris` (triángulos en espacio local) es rígido: basta una matriz
        /// por cuadro con `set_collider_matrix`, en lugar de toda la malla.
        #[pyo3(signature = (thin=false, margin=0.0, friction=-1.0, stickiness=-1.0, adhesion=-1.0, narrow=false, local_tris=None))]
        #[allow(clippy::too_many_arguments)]
        fn add_moving_collider(&mut self, thin: bool, margin: f32, friction: f32, stickiness: f32,
                               adhesion: f32, narrow: bool, local_tris: Option<&Bound<'_, PyBytes>>) -> usize {
            let props = ColProps { margin, friction, stickiness, adhesion, narrow };
            match local_tris {
                Some(t) => self.sim.add_rigid_mover(tris_from_f32(&f32s(t.as_bytes())), thin, props),
                None => self.sim.add_mover(thin, props),
            }
        }

        /// Matriz mundo (16 floats por columnas) de un colisionador rígido en ese cuadro.
        fn set_collider_matrix(&mut self, id: usize, frame: i32, matrix: Vec<f32>) -> PyResult<()> {
            self.sim.set_mover_matrix(id, frame, mat(&matrix)?);
            Ok(())
        }

        /// Triángulos en espacio mundo del colisionador animado en ese cuadro.
        fn set_collider_pose(&mut self, id: usize, frame: i32, tris: &Bound<'_, PyBytes>) {
            let t = tris_from_f32(&f32s(tris.as_bytes()));
            self.sim.set_mover_pose(id, frame, t);
        }

        /// Espuma, rocío y burbujas.
        #[pyo3(signature = (enabled=true, rate=30.0, min_speed=0.6, max_speed=2.5, trapped=1.0, crest=1.0,
            lifetime=2.5, buoyancy=2.0, drag=0.7, max_particles=2000000))]
        #[allow(clippy::too_many_arguments)]
        fn set_foam(&mut self, enabled: bool, rate: f32, min_speed: f32, max_speed: f32, trapped: f32, crest: f32,
                    lifetime: f32, buoyancy: f32, drag: f32, max_particles: usize) {
            self.sim.set_foam(FoamParams {
                enabled, rate: rate.max(0.0), min_speed: min_speed.max(0.0), max_speed: max_speed.max(min_speed + 1e-3),
                trapped: trapped.max(0.0), crest: crest.max(0.0), lifetime: lifetime.max(0.05),
                buoyancy: buoyancy.max(0.0), drag: drag.clamp(0.0, 1.0), max_particles,
            });
        }

        /// Puntos de control de un cuadro (hechos con Geometry Nodes): 12 float32 por
        /// punto: posición (3), radio, fuerza m/s² (3), velocidad guía m/s (3),
        /// intensidad de la guía 1/s, burbujas por segundo.
        fn add_field_frame(&mut self, frame: i32, data: &Bound<'_, PyBytes>) -> usize {
            let v = f32s(data.as_bytes());
            let pts: Vec<FieldPoint> = v.chunks_exact(12).map(|c| FieldPoint {
                pos: Vec3::new(c[0], c[1], c[2]), radius: c[3], force: Vec3::new(c[4], c[5], c[6]),
                vel: Vec3::new(c[7], c[8], c[9]), strength: c[10], bubbles: c[11],
            }).filter(|p| p.pos.is_finite() && p.force.is_finite() && p.vel.is_finite()
                && p.radius.is_finite() && p.strength.is_finite() && p.bubbles.is_finite()).collect();
            let n = pts.len();
            self.sim.fields.add_frame(frame, pts);
            n
        }

        /// Simula un cuadro sin bloquear el GIL de Blender.
        fn step_frame(&mut self, py: Python<'_>, frame: i32, frame_dt: f32) -> u32 {
            let (sim, pool) = (&mut self.sim, &self.pool);
            py.allow_threads(|| match pool {
                Some(p) => p.install(|| sim.step_frame(frame, frame_dt)),
                None => sim.step_frame(frame, frame_dt),
            })
        }

        fn positions<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
            PyBytes::new(py, &to_bytes(&self.sim.positions()))
        }

        fn velocities<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
            PyBytes::new(py, &to_bytes(&self.sim.velocities()))
        }

        /// Color de cada partícula, RGB en bytes: el de su fluido o la mezcla.
        fn colors<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
            PyBytes::new(py, &self.sim.colors())
        }

        /// Fracción de cada uno de los 4 fluidos por partícula, en bytes (0-255).
        fn mixes<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
            PyBytes::new(py, &self.sim.mixes())
        }

        /// Identificador estable de cada partícula (uint32).
        fn ids<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
            let v = self.sim.ids();
            let mut o = Vec::with_capacity(v.len() * 4);
            for x in v {
                o.extend_from_slice(&x.to_le_bytes());
            }
            PyBytes::new(py, &o)
        }

        fn count(&self) -> usize {
            self.sim.parts.len()
        }

        /// Número de fluidos distintos registrados.
        fn fluids(&self) -> usize {
            self.sim.mats.len()
        }

        fn foam_count(&self) -> usize {
            self.sim.foam.parts.len()
        }

        fn foam_positions<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
            PyBytes::new(py, &to_bytes(&self.sim.foam.positions()))
        }

        fn foam_velocities<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
            PyBytes::new(py, &to_bytes(&self.sim.foam.velocities()))
        }

        /// Por partícula de espuma, 2 bytes: tipo (0 rocío, 1 espuma, 2 burbuja) y vida restante (0-255).
        fn foam_kinds<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
            PyBytes::new(py, &self.sim.foam.kinds_lives())
        }

        fn spacing(&self) -> f32 {
            self.sim.dx * 0.5
        }

        fn cell_size(&self) -> f32 {
            self.sim.dx
        }

        /// Velocidad del sonido numérica en uso (m/s).
        fn sound_speed(&self) -> f32 {
            self.sim.sound_speed()
        }

        /// Memoria aproximada de la simulación, en MB.
        fn memory_mb(&self) -> f32 {
            self.sim.memory_bytes() as f32 / 1048576.0
        }

        /// Segundos acumulados: (orden, P2G, rejilla, G2P, colisionadores, emisión, mezcla, espuma).
        fn profile(&self) -> Vec<f64> {
            self.sim.prof.to_vec()
        }
    }

    /// Pide detener (o reanudar) la simulación en curso; se atiende en el siguiente subpaso.
    #[pyfunction]
    #[pyo3(signature = (stop=true))]
    fn request_cancel(stop: bool) {
        CANCEL.store(stop, Ordering::Relaxed);
    }

    /// Avance del cuadro en curso, de 0 a 1.
    #[pyfunction]
    fn progress() -> f32 {
        PROGRESS.load(Ordering::Relaxed) as f32 / 1000.0
    }

    /// Memoria fija (rejilla y campos de colisión) que pedirá un dominio, en MB.
    /// `extra`: rejillas opcionales en uso (tensión, agua/espuma, mezcla; los campos cuentan 2).
    #[pyfunction]
    #[pyo3(signature = (size, res, moving=false, tension=false, extra=0))]
    fn estimate_memory_mb(size: (f32, f32, f32), res: usize, moving: bool, tension: bool, extra: usize) -> f32 {
        let dx = size.0.max(size.1).max(size.2) / res.max(1) as f32;
        let n: f64 = [size.0, size.1, size.2].iter().map(|s| (s / dx).ceil() as f64 + 10.0).product();
        (n * (41.0 + if moving { 38.0 } else { 0.0 } + if tension { 16.0 } else { 0.0 } + 16.0 * extra as f64) / 1048576.0) as f32
    }

    #[pyfunction]
    #[pyo3(signature = (pos, vel, col, spacing, radius=2.5, voxel=0.5, aniso=1.0, max_stretch=4.0,
        smooth_pos=0.9, thickness=0.0, smooth_iters=8, spray_cut=0, spray_split=4))]
    #[allow(clippy::too_many_arguments)]
    /// Malla líquida: devuelve (vértices f32, triángulos u32, velocidad f32, color u8), todo en bytes.
    fn surface<'py>(py: Python<'py>, pos: &Bound<'py, PyBytes>, vel: Option<&Bound<'py, PyBytes>>,
                    col: Option<&Bound<'py, PyBytes>>, spacing: f32, radius: f32, voxel: f32, aniso: f32,
                    max_stretch: f32, smooth_pos: f32, thickness: f32, smooth_iters: u32, spray_cut: usize, spray_split: u32)
                    -> PyResult<MeshBytes<'py>> {
        let v3 = |b: &[u8]| -> Vec<Vec3> { f32s(b).chunks_exact(3).map(|c| Vec3::new(c[0], c[1], c[2])).collect() };
        let p = v3(pos.as_bytes());
        let v = vel.map(|b| v3(b.as_bytes())).unwrap_or_default();
        let c: Vec<[u8; 3]> = col.map(|b| b.as_bytes().chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()).unwrap_or_default();
        if (!v.is_empty() && v.len() != p.len()) || (!c.is_empty() && c.len() != p.len()) {
            return Err(PyValueError::new_err("velocidades o colores de distinto tamaño que las posiciones"));
        }
        let prm = crate::surface::SurfParams {
            spacing, radius: radius.clamp(1.0, 4.0), voxel: voxel.clamp(0.15, 2.0), aniso: aniso.clamp(0.0, 1.0),
            max_stretch: max_stretch.clamp(1.0, 8.0), smooth_pos: smooth_pos.clamp(0.0, 1.0),
            thickness: thickness.clamp(-1.0, 1.0), smooth_iters: smooth_iters.min(100),
        };
        let m = py.allow_threads(|| crate::surface::surface_with_drops(&p, &v, &c, &prm, spray_cut, spray_split));
        Ok(mesh_bytes(py, &m))
    }

    type MeshBytes<'py> = (Bound<'py, PyBytes>, Bound<'py, PyBytes>, Bound<'py, PyBytes>, Bound<'py, PyBytes>, Bound<'py, PyBytes>);

    /// (vértices f32, triángulos u32, velocidad f32, color u8, gotas f32×10: x y z r vx vy vz cr cg cb)
    fn mesh_bytes<'py>(py: Python<'py>, m: &crate::surface::SurfMesh) -> MeshBytes<'py> {
        let vb: Vec<f32> = m.verts.iter().flat_map(|x| [x.x, x.y, x.z]).collect();
        let mut tb = Vec::with_capacity(m.tris.len() * 12);
        for t in &m.tris {
            for k in t {
                tb.extend_from_slice(&k.to_le_bytes());
            }
        }
        let velb: Vec<f32> = m.vel.iter().flat_map(|x| [x.x, x.y, x.z]).collect();
        let colb: Vec<u8> = m.col.iter().flat_map(|c| *c).collect();
        let db: Vec<f32> = m.drops.iter().flat_map(|d| [d.x.x, d.x.y, d.x.z, d.r, d.v.x, d.v.y, d.v.z,
                                                          d.c[0] as f32, d.c[1] as f32, d.c[2] as f32]).collect();
        (PyBytes::new(py, &to_bytes(&vb)), PyBytes::new(py, &tb), PyBytes::new(py, &to_bytes(&velb)), PyBytes::new(py, &colb),
         PyBytes::new(py, &to_bytes(&db)))
    }

    #[cfg(feature = "splashsurf")]
    #[pyfunction]
    #[pyo3(signature = (pos, vel, col, spacing, smoothing_length=2.0, cube_size=0.75, iso=0.5, smooth_iters=25,
        weights=true, weights_norm=13.0, cleanup=true, remove_voids=true, spray_cut=0, spray_split=4))]
    #[allow(clippy::too_many_arguments)]
    /// Malla con splashsurf: devuelve (vértices f32, triángulos u32, velocidad f32, color u8), en bytes.
    fn splash_surface<'py>(py: Python<'py>, pos: &Bound<'py, PyBytes>, vel: Option<&Bound<'py, PyBytes>>,
                           col: Option<&Bound<'py, PyBytes>>, spacing: f32, smoothing_length: f32, cube_size: f32,
                           iso: f32, smooth_iters: u32, weights: bool, weights_norm: f32, cleanup: bool, remove_voids: bool,
                           spray_cut: usize, spray_split: u32) -> PyResult<MeshBytes<'py>> {
        let v3 = |b: &[u8]| -> Vec<Vec3> { f32s(b).chunks_exact(3).map(|c| Vec3::new(c[0], c[1], c[2])).collect() };
        let p = v3(pos.as_bytes());
        let v = vel.map(|b| v3(b.as_bytes())).unwrap_or_default();
        let c: Vec<[u8; 3]> = col.map(|b| b.as_bytes().chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()).unwrap_or_default();
        if (!v.is_empty() && v.len() != p.len()) || (!c.is_empty() && c.len() != p.len()) {
            return Err(PyValueError::new_err("velocidades o colores de distinto tamaño que las posiciones"));
        }
        let prm = crate::splash::SplashParams {
            spacing, smoothing_length: smoothing_length.clamp(1.0, 4.0), cube_size: cube_size.clamp(0.3, 3.0),
            iso: iso.clamp(0.05, 1.5), smooth_iters: smooth_iters.min(200), weights, weights_norm: weights_norm.max(0.1), cleanup,
            remove_voids,
        };
        let m = py.allow_threads(|| crate::splash::surface_with_drops(&p, &v, &c, &prm, spray_cut, spray_split))
            .map_err(PyValueError::new_err)?;
        Ok(mesh_bytes(py, &m))
    }


    #[pymodule]
    fn miauyogurt_core(m: &Bound<'_, PyModule>) -> PyResult<()> {
        m.add_class::<Solver>()?;
        m.add("__version__", env!("CARGO_PKG_VERSION"))?;
        m.add("API", 10)?;
        m.add("HAS_SPLASH", cfg!(feature = "splashsurf"))?;
        m.add("HAS_SALVA", cfg!(feature = "salva"))?;
        m.add("MAX_FLUIDS", crate::sim::NMAT)?;
        m.add_function(wrap_pyfunction!(request_cancel, m)?)?;
        m.add_function(wrap_pyfunction!(progress, m)?)?;
        m.add_function(wrap_pyfunction!(surface, m)?)?;
        #[cfg(feature = "splashsurf")]
        m.add_function(wrap_pyfunction!(splash_surface, m)?)?;
        m.add_function(wrap_pyfunction!(estimate_memory_mb, m)?)?;
        Ok(())
    }
}
